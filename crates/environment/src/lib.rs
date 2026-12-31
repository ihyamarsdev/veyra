//! The one environment engine behind every trigger. Requests change desired state in
//! PostgreSQL and queue a job in the same transaction; workers make the cluster match.
pub mod audit;

mod agents;
mod announce;
mod blueprint;
mod keys;
mod reconcile;
mod schedule;
mod status;
mod worker;

pub use announce::{EVENTS, Outside, channel_context};
pub use agents::{blocked, is_online, renewing};
pub use keys::Renewed;
pub use blueprint::{CloneRequest, ImageChoice, Overrides, SizeChoice, VariableChoice};
pub use status::{ACTIVE, transition};
pub use worker::Registry;

use anyhow::Context;
use chrono::{DateTime, Utc};
use veyra_core::{
    Error, Result, config,
    crypto::Cipher,
    naming,
    policy::{Policy, Resolved, Ttl, check_child},
    spec::Spec,
    telemetry,
};
use veyra_database::{Application, Cluster, Deployment, Environment, Organization, Project, audit, fetch};
use veyra_github::GitHub;
use veyra_kubernetes::kube::Client;
use serde_json::json;
use sqlx::{PgConnection, PgPool, types::Json};
use std::collections::BTreeMap;
use uuid::Uuid;

#[derive(Clone)]
pub struct Engine {
    pub db: PgPool,
    pub cipher: Cipher,
    pub github: GitHub,
    pub platform: Uuid,
    /// Age below which an unknown namespace is left alone, as its row may not be visible yet.
    pub orphan_grace: chrono::Duration,
    pub http: reqwest::Client,
    /// For addresses that people type in.
    pub outside: Outside,
    /// Where people open Veyra, for links in notifications.
    pub public_url: Option<String>,
    pub doppler_url: String,
    /// Exact project/config pairs whose tokens may supply previews.
    pub doppler_previews: std::collections::BTreeSet<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Source {
    PullRequest(i64),
    Branch,
    Workflow,
    Manual(String),
    Scheduled,
}

impl Source {
    fn kind(&self) -> &'static str {
        match self {
            Self::PullRequest(_) => "pull_request",
            Self::Branch => "branch",
            Self::Workflow => "workflow",
            Self::Manual(_) => "manual",
            Self::Scheduled => "scheduled",
        }
    }

    /// Stable identity within an application, the same whether a webhook or a workflow asks.
    pub fn reference(&self, branch: &str) -> String {
        match self {
            Self::PullRequest(n) => format!("pr:{n}"),
            Self::Manual(name) => format!("manual:{name}"),
            s => format!("{}:{branch}", s.kind()),
        }
    }

    fn name(&self, branch: &str) -> String {
        naming::environment_name(&match self {
            Self::PullRequest(n) => format!("pr-{n}"),
            Self::Branch => branch.into(),
            Self::Workflow => format!("workflow-{branch}"),
            Self::Manual(name) => name.clone(),
            Self::Scheduled => format!("scheduled-{branch}"),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Trigger {
    Webhook,
    Ci,
    /// A person at a terminal, who names a source like a pipeline does.
    Cli,
    Manual,
    Schedule,
}

impl Trigger {
    fn as_str(self) -> &'static str {
        match self {
            Self::Webhook => "webhook",
            Self::Ci => "ci",
            Self::Cli => "cli",
            Self::Manual => "manual",
            Self::Schedule => "schedule",
        }
    }
}

pub struct DeployRequest {
    pub source: Source,
    pub branch: String,
    /// `None` deploys the head of the branch.
    pub commit: Option<String>,
    pub verify_commit: bool,
    /// Image digest the caller built, instead of whatever the tag points to.
    pub digest: Option<String>,
    pub trigger: Trigger,
    pub ttl: Option<Ttl>,
    /// The caller's own limit, on top of the policy.
    pub max_ttl: Option<Ttl>,
    pub policy: Policy,
    /// By slug. Without it, webhooks and CI use the project's default if it belongs to the application.
    pub blueprint: Option<String>,
    pub overrides: Overrides,
    /// `(value, is secret)` by name.
    pub variables: BTreeMap<String, (String, bool)>,
    pub actor: String,
    /// When the Git provider saw the change.
    pub at: Option<DateTime<Utc>>,
    /// GitHub run id and attempt.
    pub run: Option<(i64, i32)>,
    pub correlation_id: Uuid,
}

/// An application with everything above it.
pub struct Scope {
    pub organization: Organization,
    pub project: Project,
    pub application: Application,
}

impl Scope {
    pub async fn load(db: &mut PgConnection, application: Uuid) -> Result<Self> {
        // The lock orders concurrent requests for one application, so two triggers for the
        // same source cannot both decide to create it.
        let application: Application =
            sqlx::query_as("select * from applications where id = $1 and deleted_at is null for update")
                .bind(application)
                .fetch_optional(&mut *db)
                .await
                .context("loading application")?
                .ok_or(Error::NotFound("application"))?;
        let project = fetch!(&mut *db, Project, "projects", application.project_id)
            .await
            .context("loading project")?
            .filter(|p| p.archived_at.is_none())
            .ok_or(Error::NotFound("project"))?;
        let organization = fetch!(&mut *db, Organization, "organizations", application.organization_id)
            .await
            .context("loading organization")?
            .ok_or(Error::NotFound("organization"))?;
        Ok(Self { organization, project, application })
    }

    pub fn layers(&self) -> [&Policy; 3] {
        [&self.organization.policy, &self.project.policy, &self.application.policy]
    }

    pub fn policy(&self, environment: &Policy) -> Resolved {
        let [o, p, a] = self.layers();
        Resolved::new(&[o, p, a, environment])
    }

    /// Where new environments go. The caller does not get to choose.
    pub async fn cluster(&self, db: &mut PgConnection) -> Result<Cluster> {
        let clusters: Vec<Cluster> = match self.application.cluster_id.or(self.project.cluster_id) {
            Some(id) => sqlx::query_as("select * from clusters where id = $1 and deleted_at is null").bind(id),
            // Shared clusters behind an agent are only ever used by assignment.
            None => sqlx::query_as("select * from clusters where organization_id = $1 and deleted_at is null and mode = 'direct'")
                .bind(self.organization.id),
        }
        .fetch_all(&mut *db)
        .await
        .context("loading cluster")?;
        match <[Cluster; 1]>::try_from(clusters) {
            Ok([c]) if c.mode == "agent" => {
                let assigned: bool = sqlx::query_scalar(
                    "select exists (select 1 from cluster_assignments where cluster_id = $1 and project_id = $2)",
                )
                .bind(c.id)
                .bind(self.project.id)
                .fetch_one(db)
                .await
                .context("checking assignment")?;
                if assigned { Ok(c) } else { Err(Error::forbidden("the project is not assigned to this cluster")) }
            }
            Ok([c]) => Ok(c),
            Err(_) => Err(Error::invalid("assign a cluster to the project or application first")),
        }
    }
}

/// Waits less than the agent does for a heartbeat, as it is also used while one is connected.
pub fn http_client() -> reqwest::Client {
    reqwest::Client::builder().timeout(std::time::Duration::from_secs(10)).build().expect("TLS is available")
}

fn check_request(r: &DeployRequest) -> Result<()> {
    if !naming::is_branch(&r.branch) {
        return Err(Error::invalid("invalid branch name"));
    }
    if r.commit.as_deref().is_some_and(|c| !naming::is_commit_sha(c)) {
        return Err(Error::invalid("commit_sha must be a full lowercase commit hash"));
    }
    Ok(())
}

/// A blueprint's wish is cut to what the policy allows; a person's is refused with the reason.
fn lifetime(policy: &Resolved, asked: Option<Ttl>, spec: Option<&Spec>, limit: Option<Ttl>) -> Result<Ttl> {
    let ttl = match (asked, spec.and_then(|s| s.lifecycle.default_ttl)) {
        (None, Some(wish)) => wish.min(policy.max_ttl),
        (asked, _) => policy.ttl(asked)?,
    };
    Ok(limit.map_or(ttl, |max| ttl.min(max)))
}

fn allowed(policy: &Resolved, r: &DeployRequest) -> Result<()> {
    let deny = |what: &str| Err(Error::forbidden(format!("{what} by policy")));
    if !policy.enabled {
        return deny("environments are disabled");
    }
    let by_branch = matches!(r.source, Source::Branch | Source::Workflow);
    match r.trigger {
        Trigger::Webhook if !by_branch && !policy.pull_request => deny("pull request environments are disabled"),
        Trigger::Ci if !policy.workflow => deny("workflow environments are disabled"),
        Trigger::Manual | Trigger::Cli if !policy.manual => deny("manual environments are disabled"),
        Trigger::Schedule if !policy.scheduled.enabled => deny("scheduled environments are disabled"),
        Trigger::Webhook | Trigger::Ci if by_branch && !policy.allows_branch(&r.branch) => {
            deny(&format!("branch '{}' is excluded", r.branch))
        }
        _ => Ok(()),
    }
}

impl Engine {
    /// Connects to and migrates the database, and reads the rest of the configuration.
    pub async fn from_env(cipher: Cipher) -> anyhow::Result<Self> {
        let db = veyra_database::connect(&config::required("DATABASE_URL")?).await?;
        match config::or("AUTO_MIGRATE", "true").as_str() {
            "true" => veyra_database::migrate(&db).await?,
            "false" => veyra_database::ensure_migrated(&db).await?,
            _ => anyhow::bail!("AUTO_MIGRATE must be true or false"),
        }
        Ok(Self {
            platform: veyra_database::platform_id(&db).await?,
            cipher,
            github: GitHub::new(config::GitHubConfig::from_env()?)?,
            orphan_grace: chrono::Duration::minutes(10),
            http: http_client(),
            outside: Outside::new(config::or("PRIVATE_WEBHOOKS", "false") == "true"),
            public_url: config::optional("PUBLIC_URL").map(|u| u.trim_end_matches('/').to_owned()),
            doppler_url: config::or("DOPPLER_API_URL", "https://api.doppler.com"),
            doppler_previews: config::or("DOPPLER_PREVIEW_CONFIGS", "").split(',')
                .map(str::trim).filter(|v| !v.is_empty()).map(str::to_owned).collect(),
            db,
        })
    }

    /// Client for a registered cluster.
    pub fn cluster_client(&self, c: &Cluster) -> anyhow::Result<Client> {
        let token = self.cipher.open(&format!("cluster:{}", c.id), &c.token_encrypted)?;
        veyra_kubernetes::connect(&c.api_server, &c.ca_certificate, token)
    }

    /// Creates the environment for a source, or updates the one it already has.
    /// Repeated, late and concurrent requests all converge on the same environment.
    pub async fn deploy(&self, application: Uuid, r: DeployRequest) -> Result<Environment> {
        check_request(&r)?;
        if r.digest.as_deref().is_some_and(|d| !d.strip_prefix("sha256:").is_some_and(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit()))) {
            return Err(Error::invalid("image_digest must look like sha256:..."));
        }
        let mut tx = self.db.begin().await.context("begin")?;
        let scope = Scope::load(&mut tx, application).await?;
        check_child(&scope.layers(), &r.policy)?;
        let policy = scope.policy(&r.policy);
        allowed(&policy, &r)?;
        if matches!((r.ttl, r.max_ttl), (Some(t), Some(max)) if t > max) {
            return Err(Error::invalid("ttl exceeds the maximum for this identity"));
        }
        let ttl = lifetime(&policy, r.ttl, None, r.max_ttl)?;
        let reference = r.source.reference(&r.branch);

        // An event older than what is already recorded, even on an environment since deleted, is late.
        let newest: Option<DateTime<Utc>> = sqlx::query_scalar(
            "select max(source_updated_at) from environments where application_id = $1 and source_ref = $2",
        )
        .bind(application)
        .bind(&reference)
        .fetch_one(&mut *tx)
        .await
        .context("reading source time")?;
        let late = matches!((r.at, newest), (Some(at), Some(n)) if at < n);

        // A branch and its pull request share one environment: whichever comes second joins it.
        let existing: Option<Environment> = sqlx::query_as(
            "select * from environments where application_id = $1 and status = any($2)
               and (source_ref = $3 or (source_branch = $4 and (source_type, $5) in
                   (('branch', 'pull_request'), ('pull_request', 'branch'))))
             order by source_ref = $3 desc, created_at limit 1",
        )
        .bind(application)
        .bind(ACTIVE)
        .bind(&reference)
        .bind(&r.branch)
        .bind(r.source.kind())
        .fetch_optional(&mut *tx)
        .await
        .context("finding environment")?;

        if let Some(env) = &existing {
            self.accepting(&mut tx, env.cluster_id).await?;
        }
        let env = match existing {
            Some(_) if r.trigger == Trigger::Manual => {
                return Err(Error::conflict("an environment with this name already exists"));
            }
            Some(env) if late || matches!((r.at, env.source_updated_at), (Some(at), Some(n)) if at < n) => return Ok(env),
            None if late => return Err(Error::conflict("a newer event already closed this source")),
            Some(env) => match self.update(&mut tx, &env, &r, &reference, ttl).await? {
                true => env,
                false => {
                    tx.commit().await.context("commit")?;
                    return Ok(env);
                }
            },
            None => {
                let prepared = self.chosen(&mut tx, &scope, &r).await?;
                let ttl = lifetime(&policy, r.ttl, prepared.as_ref().map(|p| &p.spec), r.max_ttl)?;
                self.create(&mut tx, &scope, &r, &reference, ttl, prepared).await?
            }
        };
        let d = self
            .new_deployment(&mut tx, &env, r.commit.as_deref(), r.verify_commit, r.trigger.as_str(), &r.actor, r.correlation_id)
            .await?;
        sqlx::query("update deployments set requested_digest = $2 where id = $1")
            .bind(d.id)
            .bind(&r.digest)
            .execute(&mut *tx)
            .await
            .context("saving digest")?;
        let env = fetch!(&mut *tx, Environment, "environments", env.id).await.context("reloading")?;
        tx.commit().await.context("commit")?;
        env.ok_or(Error::NotFound("environment"))
    }

    async fn create(
        &self,
        tx: &mut PgConnection,
        s: &Scope,
        r: &DeployRequest,
        reference: &str,
        ttl: Ttl,
        blueprint: Option<blueprint::Prepared>,
    ) -> Result<Environment> {
        let cluster = s.cluster(tx).await?;
        self.accepting(tx, cluster.id).await?;
        let agent = cluster.mode == "agent";
        if blueprint.is_some() && !agent {
            return Err(Error::invalid("blueprints need a cluster connected through an agent"));
        }
        let app = &s.application;
        if let Some(d) = app.preview_domain.as_ref().filter(|_| !agent)
            && d != &cluster.preview_domain
            && !d.ends_with(&format!(".{}", cluster.preview_domain))
        {
            return Err(Error::invalid(format!("preview domain '{d}' is not under '{}'", cluster.preview_domain)));
        }
        let id = Uuid::new_v4();
        let mut name = r.source.name(&r.branch);
        let taken: bool = sqlx::query_scalar(
            "select exists (select 1 from environments where application_id = $1 and name = $2 and status = any($3))",
        )
        .bind(app.id)
        .bind(&name)
        .bind(ACTIVE)
        .fetch_one(&mut *tx)
        .await
        .context("checking name")?;
        if taken {
            name = naming::disambiguate(&name, id);
        }
        // Behind an agent the namespace is leased later, and the host follows from the id alone.
        let namespace = match agent {
            true => String::new(),
            false => naming::namespace(&s.organization.slug, &s.project.slug, &app.slug, &name, id),
        };
        let hostname = match agent {
            true => veyra_agent_protocol::hostname(id, &cluster.preview_domain),
            false => naming::hostname(&name, &app.slug, id, app.preview_domain.as_deref(), &cluster.preview_domain),
        };
        let scheme = match agent {
            true => cluster.preview_scheme.as_str(),
            false if cluster.tls_cluster_issuer.is_some() => "https",
            false => "http",
        };
        let env: Environment = sqlx::query_as(
            "insert into environments (id, organization_id, project_id, application_id, cluster_id, name, source_type,
                 source_ref, source_branch, source_commit_sha, pull_request_number, github_repository, github_run_id,
                 github_run_attempt, source_updated_at, namespace, hostname, preview_url, policy, created_by, expires_at, status)
             values ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19, $20, $21, $22)
             returning *",
        )
        .bind(id)
        .bind(app.organization_id)
        .bind(app.project_id)
        .bind(app.id)
        .bind(cluster.id)
        .bind(&name)
        .bind(r.source.kind())
        .bind(reference)
        .bind(&r.branch)
        .bind(&r.commit)
        .bind(match r.source {
            Source::PullRequest(n) => Some(n),
            _ => None,
        })
        .bind(&app.repository)
        .bind(r.run.map(|x| x.0))
        .bind(r.run.map(|x| x.1))
        .bind(r.at)
        .bind(namespace)
        .bind(&hostname)
        .bind(format!("{scheme}://{hostname}"))
        .bind(Json(&r.policy))
        .bind(&r.actor)
        .bind(Utc::now() + ttl.duration())
        .bind(if blueprint.is_some() { "created" } else { "pending" })
        .fetch_one(&mut *tx)
        .await
        .context("creating environment")?;
        if let Some(b) = blueprint {
            self.equip(tx, s, &cluster, &env, b).await?;
        }
        for (key, (value, secret)) in &r.variables {
            self.set_variable(tx, app.id, Some(id), key, value, *secret).await?;
        }
        status::event(tx, id, "created", &format!("created from {reference}"), r.correlation_id)
            .await
            .context("event")?;
        audit(tx, env.organization_id, &r.actor, "environment.create", ("environment", id), json!({"source": reference}))
            .await
            .context("audit")?;
        Ok(env)
    }

    /// Records the new source state. Returns whether anything needs deploying.
    async fn update(
        &self,
        tx: &mut PgConnection,
        env: &Environment,
        r: &DeployRequest,
        reference: &str,
        ttl: Ttl,
    ) -> Result<bool> {
        let commit = r.commit.as_deref();
        let same = commit.is_some() && env.source_commit_sha.as_deref() == commit;
        if r.trigger == Trigger::Ci && !same {
            // A slow or re-run workflow must not put an old commit back.
            let replaced: bool = sqlx::query_scalar(
                "select exists (select 1 from deployments where environment_id = $1 and commit_sha = $2)",
            )
            .bind(env.id)
            .bind(commit)
            .fetch_one(&mut *tx)
            .await
            .context("checking history")?;
            if replaced || matches!((r.run, env.github_run_id), (Some((run, _)), Some(last)) if run < last) {
                status::event(tx, env.id, "ignored", "a workflow asked for an older commit", r.correlation_id)
                    .await
                    .context("event")?;
                return Ok(false);
            }
        }
        self.same_blueprint(tx, env, r).await?;
        let mut overrides = r.overrides.clone();
        overrides.digest(env.spec.as_deref(), r.digest.as_deref());
        let changed = self.adjust(tx, env, overrides).await?;
        let (kind, reference, number) = match r.source {
            // The pull request takes over; closing it now cleans up.
            Source::PullRequest(n) => ("pull_request", reference, Some(n)),
            _ => (&*env.source_type, &*env.source_ref, env.pull_request_number),
        };
        sqlx::query(
            "update environments set source_type = $2, source_ref = $3, pull_request_number = $4,
                 source_commit_sha = coalesce($5, source_commit_sha), github_run_id = coalesce($6, github_run_id),
                 github_run_attempt = coalesce($7, github_run_attempt),
                 source_updated_at = greatest(source_updated_at, $8), expires_at = greatest(expires_at, $9),
                 updated_at = now()
             where id = $1",
        )
        .bind(env.id)
        .bind(kind)
        .bind(reference)
        .bind(number)
        .bind(commit)
        .bind(r.run.map(|x| x.0))
        .bind(r.run.map(|x| x.1))
        .bind(r.at)
        .bind(Utc::now() + ttl.duration())
        .execute(&mut *tx)
        .await
        .context("updating environment")?;
        if reference != env.source_ref {
            // A pull request that joins an unchanged environment still wants its comment.
            self.enqueue_notify(tx, env.id, r.correlation_id).await?;
        }
        Ok(!same || changed || env.status.ends_with("_failed") || env.status == "stopped" || env.status == "created")
    }

    /// Holds new work back while a cluster behind an agent cannot take it.
    async fn accepting(&self, tx: &mut PgConnection, cluster: Uuid) -> Result<()> {
        let c = fetch!(tx, Cluster, "clusters", cluster).await.context("loading cluster")?.ok_or(Error::NotFound("cluster"))?;
        match blocked(&c) {
            Some(why) => Err(Error::conflict(why)),
            None => Ok(()),
        }
    }

    /// Replaces whatever deployment is in progress and queues this one.
    #[allow(clippy::too_many_arguments)]
    async fn new_deployment(
        &self,
        tx: &mut PgConnection,
        env: &Environment,
        commit: Option<&str>,
        verify: bool,
        trigger: &str,
        actor: &str,
        correlation: Uuid,
    ) -> Result<Deployment> {
        self.supersede(tx, env.id).await?;
        let d: Deployment = sqlx::query_as(
            "insert into deployments (environment_id, number, commit_sha, verify_commit, trigger, created_by, correlation_id)
             values ($1, (select coalesce(max(number), 0) + 1 from deployments where environment_id = $1),
                 $2, $3, $4, $5, $6) returning *",
        )
        .bind(env.id)
        .bind(commit)
        .bind(verify)
        .bind(trigger)
        .bind(actor)
        .bind(correlation)
        .fetch_one(&mut *tx)
        .await
        .context("creating deployment")?;
        // A first deployment leaves the environment pending.
        transition(tx, env.id, "pending", "", correlation).await.context("status")?;
        transition(tx, env.id, "updating", &format!("deployment #{}", d.number), correlation).await.context("status")?;
        audit(tx, env.organization_id, actor, "environment.deploy", ("environment", env.id),
            json!({"deployment": d.number, "commit": commit, "trigger": trigger})).await.context("audit")?;
        self.enqueue(tx, "deploy", env.id, correlation).await?;
        self.enqueue_notify(tx, env.id, correlation).await?;
        Ok(d)
    }

    async fn supersede(&self, tx: &mut PgConnection, env: Uuid) -> Result<()> {
        sqlx::query(
            "update deployments set status = 'superseded', finished_at = now()
             where environment_id = $1 and status in ('pending', 'running')",
        )
        .bind(env)
        .execute(tx)
        .await
        .context("superseding deployments")?;
        Ok(())
    }

    async fn enqueue(&self, tx: &mut PgConnection, kind: &str, env: Uuid, correlation: Uuid) -> Result<()> {
        veyra_queue::enqueue(tx, kind, &env.to_string(), json!({}), correlation, telemetry::inject())
            .await
            .context("enqueue")?;
        Ok(())
    }

    /// Reports to the Git provider, separately so that it never delays or fails a deployment.
    async fn enqueue_notify(&self, tx: &mut PgConnection, env: Uuid, correlation: Uuid) -> Result<()> {
        veyra_queue::enqueue(tx, "notify", &format!("notify:{env}"), json!({"environment": env}), correlation, telemetry::inject())
            .await
            .context("enqueue")?;
        Ok(())
    }

    /// Locks an environment that can still be operated on.
    async fn active(&self, tx: &mut PgConnection, id: Uuid) -> Result<Environment> {
        let env: Option<Environment> = sqlx::query_as("select * from environments where id = $1 for update")
            .bind(id)
            .fetch_optional(tx)
            .await
            .context("loading environment")?;
        let env = env.ok_or(Error::NotFound("environment"))?;
        if !ACTIVE.contains(&&*env.status) {
            return Err(Error::conflict(format!("the environment is {}", env.status)));
        }
        Ok(env)
    }

    /// Deploys again: the given commit, or the current one.
    pub async fn redeploy(&self, id: Uuid, commit: Option<&str>, trigger: &str, actor: &str, correlation: Uuid) -> Result<Deployment> {
        self.redeploy_with(id, commit, Overrides::default(), trigger, actor, correlation).await
    }

    /// The same, with other images or variables from now on.
    pub async fn redeploy_with(&self, id: Uuid, commit: Option<&str>, overrides: Overrides, trigger: &str, actor: &str, correlation: Uuid) -> Result<Deployment> {
        if commit.is_some_and(|c| !naming::is_commit_sha(c)) {
            return Err(Error::invalid("commit_sha must be a full lowercase commit hash"));
        }
        let mut tx = self.db.begin().await.context("begin")?;
        let env = self.active(&mut tx, id).await?;
        self.accepting(&mut tx, env.cluster_id).await?;
        self.adjust(&mut tx, &env, overrides).await?;
        if commit.is_some() {
            sqlx::query("update environments set source_commit_sha = $2 where id = $1")
                .bind(id)
                .bind(commit)
                .execute(&mut *tx)
                .await
                .context("updating commit")?;
        }
        let target = commit.or(env.source_commit_sha.as_deref());
        let d = self.new_deployment(&mut tx, &env, target, commit.is_some(), trigger, actor, correlation).await?;
        tx.commit().await.context("commit")?;
        Ok(d)
    }

    /// Goes on after a deployment that failed or was given up. Jobs it had finished are not run again,
    /// unless their image or definition is another one now.
    pub async fn retry(&self, id: Uuid, overrides: Overrides, actor: &str, correlation: Uuid) -> Result<Deployment> {
        let last: Option<(String, String)> = sqlx::query_as("select status, trigger from deployments where environment_id = $1 order by number desc limit 1")
            .bind(id).fetch_optional(&self.db).await.context("loading deployment")?;
        match last {
            // A start runs other jobs than a deployment does.
            Some((status, trigger)) if status == "failed" || status == "cancelled" => {
                self.redeploy_with(id, None, overrides, if trigger == "start" { "start" } else { "retry" }, actor, correlation).await
            }
            _ => Err(Error::conflict("the last deployment did not fail, so there is nothing to retry")),
        }
    }

    /// Runs one job of a working environment once more, whatever its hooks. Nothing else changes.
    pub async fn run_job(&self, id: Uuid, job: &str, actor: &str, correlation: Uuid) -> Result<()> {
        let mut tx = self.db.begin().await.context("begin")?;
        let env = self.active(&mut tx, id).await?;
        self.accepting(&mut tx, env.cluster_id).await?;
        if !env.spec.as_ref().is_some_and(|s| matches!(s.service(job), Some(veyra_core::spec::Service::Job(_)))) {
            return Err(Error::NotFound("job"));
        }
        if !["ready", "health_check_failed"].contains(&env.status.as_str()) {
            return Err(Error::conflict(format!("the environment is {}, and jobs need it running", env.status)));
        }
        if self.job_underway(&mut tx, id).await.context("looking for jobs")? {
            return Err(Error::conflict("another job is still running"));
        }
        audit(&mut tx, env.organization_id, actor, "environment.job.run", ("environment", id), json!({"name": job})).await.context("audit")?;
        veyra_queue::enqueue(&mut tx, "run_job", &id.to_string(), json!({"job": job, "actor": actor}), correlation, telemetry::inject()).await.context("enqueue")?;
        Ok(tx.commit().await.context("commit")?)
    }

    /// Asked for or running.
    pub(crate) async fn job_underway(&self, db: &mut PgConnection, env: Uuid) -> sqlx::Result<bool> {
        sqlx::query_scalar("select exists (select 1 from jobs where kind = 'run_job' and key = $1::text and status in ('queued', 'running'))").bind(env.to_string()).fetch_one(db).await
    }

    /// Removes the pods and keeps the data, the address and the namespace. Its time runs on.
    pub async fn stop(&self, id: Uuid, actor: &str, correlation: Uuid) -> Result<()> {
        let mut tx = self.db.begin().await.context("begin")?;
        let env = self.active(&mut tx, id).await?;
        if matches!(env.status.as_str(), "stopping" | "stopped") {
            return Ok(());
        }
        self.accepting(&mut tx, env.cluster_id).await?;
        if self.cluster_of(&env).await?.mode != "agent" {
            return Err(Error::invalid("only clusters connected through an agent can stop environments"));
        }
        if !transition(&mut tx, id, "stopping", "", correlation).await.context("status")? {
            return Err(Error::conflict(format!("the environment is {}, try again when it is ready", env.status)));
        }
        audit(&mut tx, env.organization_id, actor, "environment.stop", ("environment", id), json!({})).await.context("audit")?;
        self.enqueue(&mut tx, "stop", id, correlation).await?;
        Ok(tx.commit().await.context("commit")?)
    }

    /// Brings a stopped environment back with what it last ran. One that runs already is left alone.
    pub async fn start(&self, id: Uuid, actor: &str, correlation: Uuid) -> Result<()> {
        let mut tx = self.db.begin().await.context("begin")?;
        let env = self.active(&mut tx, id).await?;
        self.accepting(&mut tx, env.cluster_id).await?;
        match env.status.as_str() {
            "stopped" => {
                self.new_deployment(&mut tx, &env, env.source_commit_sha.as_deref(), false, "start", actor, correlation).await?;
                Ok(tx.commit().await.context("commit")?)
            }
            "stopping" => Err(Error::conflict("the environment is still stopping")),
            _ => Ok(()),
        }
    }

    /// Gives up a deployment that has not ended. What ran before keeps running. A migration that has
    /// begun is left to finish, unless forced, as half of one can ruin a database.
    pub async fn cancel(&self, deployment: Uuid, force: bool, actor: &str, correlation: Uuid) -> Result<()> {
        let mut tx = self.db.begin().await.context("begin")?;
        let id: Option<Uuid> = sqlx::query_scalar("select environment_id from deployments where id = $1").bind(deployment).fetch_optional(&mut *tx).await.context("loading deployment")?;
        let env = self.active(&mut tx, id.ok_or(Error::NotFound("deployment"))?).await?;
        let why = format!("cancelled by {}", actor.trim_start_matches("user:"));
        let done = sqlx::query("update deployments set status = 'cancelled', error = $2, finished_at = now() where id = $1 and status in ('pending', 'running')")
            .bind(deployment)
            .bind(&why)
            .execute(&mut *tx)
            .await
            .context("cancelling")?;
        if done.rows_affected() == 0 {
            return Err(Error::conflict("the deployment has already ended"));
        }
        transition(&mut tx, env.id, "cancelled", &why, correlation).await.context("status")?;
        audit(&mut tx, env.organization_id, actor, "environment.cancel", ("environment", env.id), json!({"force": force})).await.context("audit")?;
        // Same key as the deployment's own job, which sees that it is over and makes way.
        veyra_queue::enqueue(&mut tx, "cancel", &env.id.to_string(), json!({"force": force}), correlation, telemetry::inject()).await.context("enqueue")?;
        self.enqueue_notify(&mut tx, env.id, correlation).await?;
        Ok(tx.commit().await.context("commit")?)
    }

    pub async fn restart(&self, id: Uuid, actor: &str, correlation: Uuid) -> Result<()> {
        let mut tx = self.db.begin().await.context("begin")?;
        let env = self.active(&mut tx, id).await?;
        if !["ready", "health_check_failed"].contains(&env.status.as_str()) {
            return Err(Error::conflict(format!("the environment is {}, deploy it again instead", env.status)));
        }
        status::event(&mut tx, id, "restart", &format!("requested by {actor}"), correlation).await.context("event")?;
        audit(&mut tx, env.organization_id, actor, "environment.restart", ("environment", id), json!({}))
            .await
            .context("audit")?;
        self.enqueue(&mut tx, "restart", id, correlation).await?;
        tx.commit().await.context("commit")?;
        Ok(())
    }

    /// Sets the expiry to `ttl` from now, within the policy and the caller's own limit.
    pub async fn extend(&self, id: Uuid, ttl: Ttl, limit: Option<Ttl>, actor: &str, correlation: Uuid) -> Result<Environment> {
        if limit.is_some_and(|l| ttl > l) {
            return Err(Error::invalid("ttl exceeds the maximum for this identity"));
        }
        let env = fetch!(&self.db, Environment, "environments", id).await.context("loading environment")?;
        let env = env.ok_or(Error::NotFound("environment"))?;
        let scope = Scope::load(&mut *self.db.acquire().await.context("db")?, env.application_id).await?;
        let ttl = scope.policy(&env.policy).ttl(Some(ttl))?;
        let expires_at = Utc::now() + ttl.duration();
        // Outside the transaction: the agent's answer arrives through the same database.
        self.confirm_expiry(&env, expires_at, correlation).await?;
        let mut tx = self.db.begin().await.context("begin")?;
        self.active(&mut tx, id).await?;
        let env: Environment =
            sqlx::query_as("update environments set expires_at = $2, updated_at = now() where id = $1 returning *")
                .bind(id)
                .bind(expires_at)
                .fetch_one(&mut *tx)
                .await
                .context("extending")?;
        status::event(&mut tx, id, "ttl", &format!("expires {}", env.expires_at), correlation).await.context("event")?;
        audit(&mut tx, env.organization_id, actor, "environment.ttl.extend", ("environment", id), json!({"ttl": ttl}))
            .await
            .context("audit")?;
        tx.commit().await.context("commit")?;
        Ok(env)
    }

    /// Starts teardown. Deleting something already going or gone succeeds.
    pub async fn delete(&self, id: Uuid, reason: &str, actor: &str, correlation: Uuid) -> Result<()> {
        let mut tx = self.db.begin().await.context("begin")?;
        if transition(&mut tx, id, "deleting", reason, correlation).await.context("status")? {
            self.supersede(&mut tx, id).await?;
            let org: Uuid = sqlx::query_scalar("select organization_id from environments where id = $1")
                .bind(id)
                .fetch_one(&mut *tx)
                .await
                .context("loading organization")?;
            audit(&mut tx, org, actor, "environment.delete", ("environment", id), json!({"reason": reason}))
                .await
                .context("audit")?;
            self.enqueue(&mut tx, "cleanup", id, correlation).await?;
        }
        tx.commit().await.context("commit")?;
        Ok(())
    }

    /// Live environment of a source, for callers that know the branch or pull request but not the id.
    pub async fn find(&self, application: Uuid, branch: Option<&str>, pull_request: Option<i64>) -> Result<Option<Environment>> {
        Ok(sqlx::query_as(
            "select * from environments where application_id = $1 and deleted_at is null
               and case when $2::bigint is not null then pull_request_number = $2
                   else source_branch = $3 and source_type in ('branch', 'pull_request', 'workflow') end
             order by status = any($4) desc, created_at desc limit 1",
        )
        .bind(application)
        .bind(pull_request)
        .bind(branch)
        .bind(ACTIVE)
        .fetch_optional(&self.db)
        .await
        .context("finding environment")?)
    }

    /// The live environment with a name somebody gave it.
    pub async fn find_named(&self, application: Uuid, name: &str) -> Result<Option<Environment>> {
        Ok(sqlx::query_as(
            "select * from environments where application_id = $1 and deleted_at is null and name = $2
             order by status = any($3) desc, created_at desc limit 1",
        )
        .bind(application)
        .bind(name)
        .bind(ACTIVE)
        .fetch_optional(&self.db)
        .await
        .context("finding environment")?)
    }

    /// For every application of an organization, or of one project in it.
    pub async fn share_variable(&self, db: &mut PgConnection, organization: Uuid, project: Option<Uuid>, key: &str, value: &str, secret: bool) -> Result<()> {
        check_variable(key, value)?;
        sqlx::query(
            "insert into shared_variables (organization_id, project_id, key, value_encrypted, secret) values ($1, $2, $3, $4, $5)
             on conflict (organization_id, project_id, key)
             do update set value_encrypted = excluded.value_encrypted, secret = excluded.secret",
        )
        .bind(organization)
        .bind(project)
        .bind(key)
        .bind(self.cipher.seal(&shared_context(organization, project, key), value)?)
        .bind(secret)
        .execute(db)
        .await
        .context("saving variable")?;
        Ok(())
    }

    pub async fn set_variable(
        &self,
        db: &mut PgConnection,
        application: Uuid,
        environment: Option<Uuid>,
        key: &str,
        value: &str,
        secret: bool,
    ) -> Result<()> {
        check_variable(key, value)?;
        let sealed = self.cipher.seal(&variable_context(application, environment, key), value)?;
        sqlx::query(
            "insert into variables (application_id, environment_id, key, value_encrypted, secret) values ($1, $2, $3, $4, $5)
             on conflict (application_id, environment_id, key)
             do update set value_encrypted = excluded.value_encrypted, secret = excluded.secret",
        )
        .bind(application)
        .bind(environment)
        .bind(key)
        .bind(sealed)
        .bind(secret)
        .execute(db)
        .await
        .context("saving variable")?;
        Ok(())
    }
}

pub fn shared_context(organization: Uuid, project: Option<Uuid>, key: &str) -> String {
    format!("shared-variable:{organization}:{}:{key}", project.unwrap_or_default())
}

fn check_variable(key: &str, value: &str) -> Result<()> {
    let valid = key.len() <= 128
        && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        && !key.starts_with(|c: char| c.is_ascii_digit())
        && !key.is_empty();
    if !valid || value.len() > 32 * 1024 {
        return Err(Error::invalid(format!("invalid variable '{key}'")));
    }
    Ok(())
}

pub fn variable_context(application: Uuid, environment: Option<Uuid>, key: &str) -> String {
    format!("variable:{application}:{}:{key}", environment.unwrap_or_default())
}
