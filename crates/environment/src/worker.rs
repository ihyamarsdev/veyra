//! Job handlers. Each one can be repeated from any point after a crash.
use crate::{DeployRequest, Engine, Scope, Trigger, agents::workload, blocked, is_online, renewing, shared_context, status::event, transition, variable_context};
use anyhow::{Context, Result, anyhow, bail};
use chrono::{DateTime, Utc};
use veyra_agent_protocol::{AFTER_DEPLOY, Action, Outcome, Plan, Slot, Source, Step, StepStatus};
use veyra_core::{
    Error,
    crypto::sha256_hex,
    git::{Change, GitEvent},
    policy::{Cpu, Memory, Policy, Quota},
    spec::{Service, Spec},
};
use veyra_database::{Build, Cluster, Deployment, Environment, fetch};
use veyra_kubernetes::{
    EnvironmentSpec, Rollout, WorkloadSpec,
    build::{self, BuildSpec, BuildStatus},
    docker_config,
    kube::Client,
};
use veyra_queue::Job;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{PgConnection, types::Json};
use std::{
    collections::BTreeMap,
    ops::ControlFlow,
    time::{Duration, Instant},
};
use tracing::{info, warn};
use utoipa::ToSchema;
use uuid::Uuid;

/// Registry credentials as stored, encrypted, on an application.
#[derive(Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Registry {
    /// Host as written in the image name, `docker.io` for Docker Hub.
    pub server: String,
    pub username: String,
    pub password: String,
}

enum Stop {
    /// A newer deployment or a delete took over.
    Superseded,
    /// No pool namespace is free; resumed when one is.
    NoCapacity(&'static str),
    /// Retrying cannot help: `(status, message)`.
    Failed(&'static str, String),
    /// Infrastructure trouble while in the given stage; retried by the queue.
    Retry(&'static str, anyhow::Error),
}

trait Stage<T> {
    fn stage(self, status: &'static str) -> Result<T, Stop>;
}
impl<T, E: Into<anyhow::Error>> Stage<T> for Result<T, E> {
    fn stage(self, status: &'static str) -> Result<T, Stop> {
        self.map_err(|e| Stop::Retry(status, e.into()))
    }
}

struct Work {
    scope: Scope,
    env: Environment,
    cluster: Cluster,
    /// Only for clusters the platform reaches itself.
    client: Option<Client>,
    deployment: Deployment,
}

impl Work {
    fn client(&self) -> &Client {
        self.client.as_ref().expect("direct cluster")
    }
}

impl Engine {
    pub async fn handle(self, job: Job) -> Result<()> {
        match job.kind.as_str() {
            "deploy" => self.run_deploy(&job).await,
            "cleanup" => self.run_cleanup(&job).await,
            "restart" => self.run_restart(&job).await,
            "stop" => self.run_stop(&job).await,
            "cancel" => self.run_cancel(&job).await,
            "run_job" => self.run_one_job(&job).await,
            "notify" => self.run_notify(&job).await,
            "announce" => self.run_announce(&job).await,
            "webhook" => self.run_webhook(&job).await,
            "reconcile" => self.run_reconcile(&job).await,
            "verify_registry" => self.run_verify_registry(&job).await,
            "verify_cluster" => self.run_verify_cluster(&job).await,
            "pool" => self.run_pool(&job).await,
            "clean_slot" => self.run_clean_slot(&job).await,
            other => bail!("unknown job kind {other}"),
        }
    }

    async fn environment(&self, id: Uuid) -> Result<(Environment, Cluster)> {
        let env = fetch!(&self.db, Environment, "environments", id).await?.context("environment is gone")?;
        let cluster = fetch!(&self.db, Cluster, "clusters", env.cluster_id).await?.context("cluster is gone")?;
        Ok((env, cluster))
    }

    async fn run_deploy(&self, job: &Job) -> Result<()> {
        let id: Uuid = job.key.parse()?;
        // Always the newest deployment, whichever request queued this job.
        let deployment: Option<Deployment> = sqlx::query_as(
            "update deployments set status = 'running', started_at = coalesce(started_at, now())
             where environment_id = $1 and status in ('pending', 'running') returning *",
        )
        .bind(id)
        .fetch_optional(&self.db)
        .await?;
        let Some(deployment) = deployment else { return Ok(()) };
        let (env, cluster) = self.environment(id).await?;
        let scope = Scope::load(&mut *self.db.acquire().await?, env.application_id).await?;
        let client = if cluster.mode == "agent" { None } else { Some(self.cluster_client(&cluster)?) };
        let work = Work { scope, env, cluster, client, deployment };

        let (status, message) = match self.deploy_steps(&work).await {
            Ok(()) => return Ok(()),
            Err(Stop::Superseded) => {
                info!("superseded");
                return Ok(());
            }
            Err(Stop::NoCapacity(why)) => {
                let mut tx = self.db.begin().await?;
                sqlx::query("update deployments set status = 'pending' where id = $1 and status = 'running'")
                    .bind(work.deployment.id)
                    .execute(&mut *tx)
                    .await?;
                transition(&mut tx, id, "waiting_capacity", why, work.deployment.correlation_id).await?;
                return Ok(tx.commit().await?);
            }
            Err(Stop::Retry(_, e)) if !job.is_last_attempt() => return Err(e),
            Err(Stop::Retry(status, e)) => (status, format!("{e:#}")),
            Err(Stop::Failed(status, message)) => (status, message),
        };
        warn!(status, "deployment failed: {message}");
        let mut tx = self.db.begin().await?;
        if self.settle(&mut tx, &work.deployment, "failed", Some(&message)).await? {
            transition(&mut tx, id, status, &message, work.deployment.correlation_id).await?;
            self.enqueue_notify(&mut tx, id, work.deployment.correlation_id).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Ends a deployment that is still the current one.
    async fn settle(&self, tx: &mut PgConnection, d: &Deployment, status: &str, error: Option<&str>) -> Result<bool> {
        let done = sqlx::query(
            "update deployments set status = $2, error = $3, finished_at = now() where id = $1 and status = 'running'",
        )
        .bind(d.id)
        .bind(status)
        .bind(error)
        .execute(tx)
        .await?;
        Ok(done.rows_affected() == 1)
    }

    /// Moves the environment on, unless this deployment is no longer the current one.
    async fn advance(&self, w: &Work, to: &'static str) -> Result<(), Stop> {
        self.check(w).await?;
        let mut db = self.db.acquire().await.stage("deploy_failed")?;
        transition(&mut db, w.env.id, to, "", w.deployment.correlation_id).await.stage("deploy_failed")?;
        Ok(())
    }

    async fn check(&self, w: &Work) -> Result<(), Stop> {
        let current: bool = sqlx::query_scalar("select status = 'running' from deployments where id = $1")
            .bind(w.deployment.id)
            .fetch_one(&self.db)
            .await
            .stage("deploy_failed")?;
        if current { Ok(()) } else { Err(Stop::Superseded) }
    }

    async fn deploy_steps(&self, w: &Work) -> Result<(), Stop> {
        if w.cluster.mode == "agent" {
            return self.agent_deploy(w).await;
        }
        self.advance(w, "provisioning").await?;
        let app = &w.scope.application;
        let policy = w.scope.policy(&w.env.policy);
        let spec = EnvironmentSpec {
            platform: self.platform,
            environment: w.env.id,
            namespace: &w.env.namespace,
            policy: &policy,
            port: app.deploy.port,
            ingress_namespace: &w.cluster.ingress_namespace,
        };
        veyra_kubernetes::apply_foundation(w.client(), &spec).await.stage("provision_failed")?;

        let registry = match &app.registry_encrypted {
            None => None,
            Some(sealed) => {
                let json = self.cipher.open(&format!("registry:{}", app.id), sealed).stage("provision_failed")?;
                let r: Registry = serde_json::from_str(&json).stage("provision_failed")?;
                Some((docker_config(&r.server, &r.username, &r.password), r.password))
            }
        };
        let image = self.image(w, registry.as_ref()).await?;

        self.advance(w, "deploying").await?;
        let (variables, secrets) = self.variables(w.env.application_id, w.env.id).await.stage("deploy_failed")?;
        let workload = WorkloadSpec {
            environment: &spec,
            deployment_number: w.deployment.number,
            image: &image,
            replicas: app.deploy.replicas,
            health_path: app.deploy.health_path.as_deref(),
            run_as_user: app.deploy.run_as_user,
            command: &app.deploy.command,
            variables,
            secrets,
            registry_config: registry.map(|r| r.0),
            hostname: &w.env.hostname,
            ingress_class: &w.cluster.ingress_class,
            tls_cluster_issuer: w.cluster.tls_cluster_issuer.as_deref(),
        };
        veyra_kubernetes::apply_workload(w.client(), &workload).await.stage("deploy_failed")?;

        let started = Instant::now();
        loop {
            self.check(w).await?;
            match veyra_kubernetes::rollout(w.client(), &w.env.namespace, veyra_kubernetes::APP).await.stage("deploy_failed")? {
                Rollout::Ready => break,
                Rollout::Failed(m) => return Err(Stop::Failed("health_check_failed", m)),
                Rollout::Missing => return Err(Stop::Retry("deploy_failed", anyhow!("the deployment disappeared"))),
                // The rollout's own five-minute deadline normally ends this first.
                Rollout::Progressing if started.elapsed() > Duration::from_secs(600) => {
                    return Err(Stop::Failed("health_check_failed", "timed out waiting for the application".into()));
                }
                Rollout::Progressing => tokio::time::sleep(Duration::from_secs(2)).await,
            }
        }
        self.finish(w).await.stage("deploy_failed")
    }

    /// Leases a namespace, pins the image and lets the agent do the rest.
    async fn agent_deploy(&self, w: &Work) -> Result<(), Stop> {
        const FAILED: &str = "deploy_failed";
        self.check(w).await?;
        if let Some(op) = self.underway(w.env.id, &["deploy", "apply", "start"], Some(w.deployment.id)).await.stage(FAILED)? {
            return self.follow(w, op).await;
        }
        if let Some(why) = blocked(&w.cluster) {
            return Err(Stop::Retry(FAILED, anyhow!(why)));
        }
        let mut tx = self.db.begin().await.stage(FAILED)?;
        if renewing(&w.cluster) && self.leased(&mut tx, w.env.id).await.stage(FAILED)?.is_none() {
            return Err(Stop::NoCapacity("the cluster's agent changed; new environments wait until it is checked, for which two places must be free"));
        }
        let need = self.demand(w);
        let own = self.leased(&mut tx, w.env.id).await.stage(FAILED)?;
        if let Some(why) = self.too_big(&mut tx, w.cluster.id, &need, own.as_ref().map(|s| &*s.namespace)).await.stage(FAILED)? {
            return Err(Stop::Failed(FAILED, why));
        }
        let slot = self.lease(&mut tx, w.cluster.id, w.env.id, &need).await.stage(FAILED)?.ok_or(Stop::NoCapacity("every pool namespace that is large enough is in use"))?;
        sqlx::query("update environments set namespace = $2 where id = $1")
            .bind(w.env.id)
            .bind(&slot.namespace)
            .execute(&mut *tx)
            .await
            .stage(FAILED)?;
        tx.commit().await.stage(FAILED)?;
        self.advance(w, "provisioning").await?;

        let app = &w.scope.application;
        if w.env.spec.is_none() && matches!(*app.build, Build::Dockerfile { .. }) {
            return Err(Stop::Failed("build_failed", "this cluster runs images built in CI, so set the application to an already built image".into()));
        }
        if let Some(spec) = &w.env.spec {
            return self.agent_apply(w, slot, spec).await;
        }
        let image = self.image(w, None).await?;
        let image = self
            .pin(&w.cluster, &image, w.deployment.requested_digest.as_deref())
            .await
            .map_err(|why| Stop::Failed("build_failed", why))?;
        self.record_image(w, &image).await.stage(FAILED)?;

        self.advance(w, "deploying").await?;
        let expires_at = self.expiry(w).await?;
        let action = Action::Deploy {
            slot,
            application_id: app.id,
            source: Source { kind: w.env.source_type.clone(), reference: format!("refs/heads/{}", w.env.source_branch) },
            workload: workload(image, &app.deploy, &w.scope.policy(&w.env.policy)),
            expires_at,
        };
        self.carried_out(w, &action, 600).await
    }

    /// Read again: an extension may have been confirmed since this job began.
    async fn expiry(&self, w: &Work) -> Result<DateTime<Utc>, Stop> {
        sqlx::query_scalar("select expires_at from environments where id = $1").bind(w.env.id).fetch_one(&self.db).await.stage("deploy_failed")
    }

    /// The services of a blueprint, all at once; the agent keeps their order.
    async fn agent_apply(&self, w: &Work, slot: Slot, spec: &Spec) -> Result<(), Stop> {
        const FAILED: &str = "deploy_failed";
        let (commit, _) = self.commit(w, Self::needs_commit(spec), false).await?;
        let plan = self.plan(&w.cluster, &w.env, spec, commit.as_deref()).await.map_err(|e| match e {
            Ok(why) => Stop::Failed(FAILED, why),
            Err(e) => Stop::Retry(FAILED, e),
        })?;
        let shown = spec.public().next().map(|c| c.name.as_str()).or(plan.images.keys().next().map(String::as_str));
        if let Some(image) = shown.and_then(|s| plan.images.get(s)) {
            self.record_image(w, image).await.stage(FAILED)?;
        }
        self.advance(w, "deploying").await?;
        let expires_at = self.expiry(w).await?;
        let mut done = self.done_once(w.env.id, spec).await.stage(FAILED)?;
        let action = match w.deployment.trigger.as_str() {
            "start" => Action::Start { slot, plan, expires_at },
            "retry" => {
                done.extend(self.done_before(w, &plan).await.stage(FAILED)?);
                Action::Apply { slot, plan, expires_at, done }
            }
            _ => Action::Apply { slot, plan, expires_at, done },
        };
        self.carried_out(w, &action, 1800).await
    }

    /// Jobs to run once that have ended well here, whatever has become of their definition since.
    async fn done_once(&self, env: Uuid, spec: &Spec) -> Result<Vec<(String, String)>> {
        let done: Option<Vec<String>> = sqlx::query_scalar("select jobs_done from namespace_leases where environment_id = $1 and released_at is null")
            .bind(env).fetch_optional(&self.db).await?;
        let done = done.unwrap_or_default();
        Ok(spec.services.iter().filter_map(|s| match s {
            Service::Job(j) if j.once && done.contains(&j.name) => {
                let stage = spec.stages.iter().find(|s| s.services.contains(&j.name)).map_or(AFTER_DEPLOY, |s| &s.name);
                Some((stage.to_owned(), j.name.clone()))
            }
            _ => None,
        }).collect())
    }

    /// Jobs that ended well in the deployment before this one, and would do the same now.
    async fn done_before(&self, w: &Work, plan: &Plan) -> Result<Vec<(String, String)>> {
        let last: Option<(Json<Vec<Step>>, Json<Plan>)> = sqlx::query_as(
            "select o.progress, o.payload -> 'plan' from agent_operations o
             join deployments d on d.environment_id = o.environment_id and d.id::text = o.payload ->> 'deployment'
             where o.environment_id = $1 and o.action = 'apply' and o.progress is not null and d.number = $2 - 1 order by o.generation desc limit 1",
        )
        .bind(w.env.id)
        .bind(w.deployment.number)
        .fetch_optional(&self.db)
        .await?;
        let Some((steps, old)) = last else { return Ok(Vec::new()) };
        let same = |s: &Step| {
            let (then, now) = (old.spec.service(&s.service), plan.spec.service(&s.service));
            matches!(now, Some(Service::Job(_))) && then == now && old.images.get(&s.service) == plan.images.get(&s.service)
        };
        Ok(steps.0.into_iter().filter(|s| s.status == StepStatus::Succeeded && same(s)).map(|s| (s.stage, s.service)).collect())
    }

    /// Hands a deployment to the agent and waits for its end.
    async fn carried_out(&self, w: &Work, action: &Action, seconds: i64) -> Result<(), Stop> {
        const FAILED: &str = "deploy_failed";
        let op = self
            .submit(w.cluster.id, w.env.id, action, json!({"deployment": w.deployment.id}), seconds, w.deployment.correlation_id)
            .await
            .stage(FAILED)?;
        self.follow(w, op).await
    }

    async fn follow(&self, w: &Work, op: Uuid) -> Result<(), Stop> {
        const FAILED: &str = "deploy_failed";
        loop {
            self.check(w).await?;
            match self.answer(op).await.stage(FAILED)? {
                ControlFlow::Continue(()) => tokio::time::sleep(Duration::from_secs(1)).await,
                ControlFlow::Break(Some(Outcome::Done { .. })) => break,
                ControlFlow::Break(Some(Outcome::Failed { reason })) => return Err(Stop::Failed("health_check_failed", reason)),
                ControlFlow::Break(Some(Outcome::Rejected { reason })) => {
                    return Err(Stop::Failed(FAILED, format!("refused by the cluster's agent: {reason}")));
                }
                ControlFlow::Break(Some(Outcome::Retry { reason })) => return Err(Stop::Retry(FAILED, anyhow!(reason))),
                ControlFlow::Break(None) => return Err(Stop::Retry(FAILED, anyhow!("the cluster's agent did not answer in time"))),
            }
        }
        self.finish(w).await.stage(FAILED)
    }

    async fn finish(&self, w: &Work) -> Result<()> {
        let mut tx = self.db.begin().await?;
        if self.settle(&mut tx, &w.deployment, "succeeded", None).await? {
            transition(&mut tx, w.env.id, "ready", "", w.deployment.correlation_id).await?;
            self.enqueue_notify(&mut tx, w.env.id, w.deployment.correlation_id).await?;
        }
        Ok(tx.commit().await?)
    }

    pub(crate) async fn variables(&self, application: Uuid, environment: Uuid) -> Result<(BTreeMap<String, String>, BTreeMap<String, String>)> {
        let shared: Vec<(Uuid, Option<Uuid>, String, String, bool)> = sqlx::query_as(
            "select v.organization_id, v.project_id, v.key, v.value_encrypted, v.secret from shared_variables v
             join applications a on a.organization_id = v.organization_id and (v.project_id is null or v.project_id = a.project_id)
             where a.id = $1 order by v.project_id nulls first",
        )
        .bind(application)
        .fetch_all(&self.db)
        .await?;
        let rows: Vec<(Option<Uuid>, String, String, bool)> = sqlx::query_as(
            "select environment_id, key, value_encrypted, secret from variables
             where application_id = $1 and (environment_id is null or environment_id = $2)
             order by environment_id nulls first",
        )
        .bind(application)
        .bind(environment)
        .fetch_all(&self.db)
        .await?;
        let (mut plain, mut secret) = (BTreeMap::new(), BTreeMap::new());
        let shared = shared.into_iter().map(|(organization, project, key, sealed, secret)| (shared_context(organization, project, &key), key, sealed, secret));
        let own = rows.into_iter().map(|(env, key, sealed, secret)| (variable_context(application, env, &key), key, sealed, secret));
        for (context, key, sealed, is_secret) in shared.chain(own) {
            let value = self.cipher.open(&context, &sealed)?;
            // The narrower one wins, also when only one is secret: organization, project, application, environment.
            plain.remove(&key);
            secret.remove(&key);
            if is_secret { &mut secret } else { &mut plain }.insert(key, value);
        }
        Ok((plain, secret))
    }

    /// Installation token for the repository, if its owner connected the GitHub App to this organization.
    async fn git_token(&self, organization: Uuid, repository: &str, permissions: serde_json::Value) -> Result<Option<String>> {
        let installation: Option<i64> = sqlx::query_scalar(
            "select installation_id from integrations
             where organization_id = $1 and provider = 'github' and lower(account) = lower(split_part($2, '/', 1))",
        )
        .bind(organization)
        .bind(repository)
        .fetch_optional(&self.db)
        .await?;
        match installation {
            Some(id) if self.github.has_app() => {
                Ok(Some(self.github.installation_token(id, repository, permissions).await?))
            }
            _ => Ok(None),
        }
    }

    /// What must fit into the namespace at once.
    fn demand(&self, w: &Work) -> Quota {
        let policy = w.scope.policy(&w.env.policy);
        match &w.env.spec {
            Some(spec) => {
                let defaults = w.cluster.report.as_ref().and_then(|r| serde_json::from_value(r["defaults"].clone()).ok()).unwrap_or_default();
                spec.demand(&defaults)
            }
            None => {
                let n = i64::from(w.scope.application.deploy.replicas);
                let ((rc, rm), (lc, lm)) = (policy.requests, policy.limits);
                Quota { requests_cpu: Some(Cpu(n * rc.0)), requests_memory: Some(Memory(n * rm.0)), limits_cpu: Some(Cpu(n * lc.0)), limits_memory: Some(Memory(n * lm.0)), pods: None }
            }
        }
    }

    /// The commit to deploy, looked up or checked at GitHub where that is needed, and the token used.
    async fn commit(&self, w: &Work, needed: bool, with_token: bool) -> Result<(Option<String>, Option<String>), Stop> {
        const FAILED: &str = "build_failed";
        let app = &w.scope.application;
        let mut commit = w.deployment.commit_sha.clone();
        let resolve = commit.is_none() && needed;
        let mut token = None;
        if resolve || w.deployment.verify_commit || with_token {
            token = self
                .git_token(app.organization_id, &app.repository, json!({"contents": "read"}))
                .await
                .stage(FAILED)?;
        }
        let (repository, branch) = (&app.repository, &w.env.source_branch);
        if resolve {
            let head = self.github.branch_head(token.as_deref(), repository, branch).await.stage(FAILED)?;
            let head = head.ok_or_else(|| Stop::Failed(FAILED, format!("branch '{branch}' was not found in {repository}")))?;
            sqlx::query(
                "with d as (update deployments set commit_sha = $2 where id = $1 returning environment_id)
                 update environments set source_commit_sha = $2 where id = (select environment_id from d)",
            )
            .bind(w.deployment.id)
            .bind(&head)
            .execute(&self.db)
            .await
            .stage(FAILED)?;
            commit = Some(head);
        } else if let Some(c) = commit.as_deref().filter(|_| w.deployment.verify_commit)
            && !self.github.branch_contains(token.as_deref(), repository, branch, c).await.stage(FAILED)?
        {
            return Err(Stop::Failed(FAILED, format!(
                "commit {c} is not on branch '{branch}' of {repository}, or the repository is private and the GitHub App is not connected"
            )));
        }
        Ok((commit, token))
    }

    /// The image to run, built first if necessary.
    async fn image(&self, w: &Work, registry: Option<&(String, String)>) -> Result<String, Stop> {
        const FAILED: &str = "build_failed";
        let app = &w.scope.application;
        let needs_commit = match &*app.build {
            Build::Image { image } => image.contains("{commit_sha}"),
            Build::Dockerfile { .. } => true,
        };
        let (commit, token) = self.commit(w, needs_commit, matches!(*app.build, Build::Dockerfile { .. })).await?;
        let repository = &app.repository;
        let commit = commit.unwrap_or_default();
        let (dockerfile, context, image_repository, insecure_registry) = match &*app.build {
            Build::Image { image } => {
                let image = image.replace("{commit_sha}", &commit);
                self.record_image(w, &image).await.stage(FAILED)?;
                return Ok(image);
            }
            Build::Dockerfile { dockerfile, context, image_repository, insecure_registry } => {
                (dockerfile, context, image_repository, *insecure_registry)
            }
        };
        // The tag covers the build settings too, so changing them builds again.
        let settings = serde_json::to_string(&*app.build).stage(FAILED)?;
        let image = format!("{image_repository}:{commit}-{}", &sha256_hex(&settings)[..8]);
        let built: bool = sqlx::query_scalar(
            "select exists (select 1 from deployments d join environments e on e.id = d.environment_id
             where e.application_id = $1 and d.image = $2 and d.build_finished_at is not null)",
        )
        .bind(app.id)
        .bind(&image)
        .fetch_one(&self.db)
        .await
        .stage(FAILED)?;
        // An explicit redeploy rebuilds once, in case the registry has dropped the image.
        if built && (w.deployment.trigger != "redeploy" || w.deployment.build_finished_at.is_some()) {
            self.record_image(w, &image).await.stage(FAILED)?;
            return Ok(image);
        }

        self.advance(w, "building").await?;
        sqlx::query("update deployments set build_started_at = coalesce(build_started_at, now()) where id = $1")
            .bind(w.deployment.id)
            .execute(&self.db)
            .await
            .stage(FAILED)?;
        let suffix = if context.is_empty() { String::new() } else { format!(":{context}") };
        let spec = BuildSpec {
            deployment: w.deployment.id,
            git_context: format!("{}#{commit}{suffix}", self.github.clone_url(repository)),
            git_token: token.as_deref(),
            dockerfile,
            image: &image,
            insecure_registry,
            registry_config: registry.map(|r| &*r.0),
            allowed_cidrs: &w.cluster.build_allowed_cidrs,
        };
        build::start(w.client(), &spec).await.stage(FAILED)?;
        let result = loop {
            if let Err(stop) = self.check(w).await {
                build::cleanup(w.client(), w.deployment.id).await.stage(FAILED)?;
                return Err(stop);
            }
            match build::status(w.client(), w.deployment.id).await.stage(FAILED)? {
                BuildStatus::Running => tokio::time::sleep(Duration::from_secs(3)).await,
                done => break done,
            }
        };
        let mut log = build::logs(w.client(), w.deployment.id).await.stage(FAILED)?;
        for secret in [token.as_deref(), registry.map(|r| &*r.1)].into_iter().flatten().filter(|s| !s.is_empty()) {
            log = log.replace(secret, "***");
        }
        sqlx::query(
            "insert into deployment_logs (deployment_id, content) values ($1, $2)
             on conflict (deployment_id) do update set content = excluded.content",
        )
        .bind(w.deployment.id)
        // PostgreSQL text cannot hold NUL.
        .bind(log.replace('\0', ""))
        .execute(&self.db)
        .await
        .stage(FAILED)?;
        if result == BuildStatus::Succeeded {
            self.record_image(w, &image).await.stage(FAILED)?;
            sqlx::query("update deployments set build_finished_at = now() where id = $1")
                .bind(w.deployment.id)
                .execute(&self.db)
                .await
                .stage(FAILED)?;
        }
        build::cleanup(w.client(), w.deployment.id).await.stage(FAILED)?;
        match result {
            BuildStatus::Succeeded => Ok(image),
            _ => Err(Stop::Failed(FAILED, "the image build failed, see the deployment logs".into())),
        }
    }

    async fn record_image(&self, w: &Work, image: &str) -> Result<()> {
        sqlx::query("update deployments set image = $2 where id = $1")
            .bind(w.deployment.id)
            .bind(image)
            .execute(&self.db)
            .await?;
        Ok(())
    }

    async fn run_cleanup(&self, job: &Job) -> Result<()> {
        let id: Uuid = job.key.parse()?;
        let (env, cluster) = self.environment(id).await?;
        if env.status != "deleting" {
            return Ok(());
        }
        if cluster.mode == "agent" {
            return self.agent_cleanup(job, &env, &cluster).await;
        }
        let client = self.cluster_client(&cluster)?;
        let started = Instant::now();
        while !veyra_kubernetes::delete_namespace(&client, &env.namespace).await? {
            if started.elapsed() > Duration::from_secs(300) {
                bail!("namespace {} is still terminating", env.namespace);
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
        let mut tx = self.db.begin().await?;
        transition(&mut tx, id, "deleted", "", job.correlation_id).await?;
        self.enqueue_notify(&mut tx, id, job.correlation_id).await?;
        Ok(tx.commit().await?)
    }

    async fn agent_cleanup(&self, job: &Job, env: &Environment, cluster: &Cluster) -> Result<()> {
        let mut dirty = None;
        if let Some(slot) = self.leased(&mut *self.db.acquire().await?, env.id).await? {
            if !is_online(cluster) {
                // Reconciliation starts this again when the agent is back.
                self.note(env.id, "cleanup_waiting", "the cluster's agent is not connected", job.correlation_id).await?;
                return Ok(());
            }
            let op = match self.underway(env.id, &["cleanup"], None).await? {
                Some(op) => op,
                None => {
                    let (plan, more) = self.farewell(env).await?.unzip();
                    self.submit(cluster.id, env.id, &Action::Cleanup { slot, plan }, json!({}), 240 + more.unwrap_or(0), job.correlation_id).await?
                }
            };
            match self.wait(op).await? {
                Some(Outcome::Done { data }) => {
                    for note in data["notes"].as_array().into_iter().flatten().filter_map(|n| n.as_str()) {
                        self.note(env.id, "before_delete_failed", note, job.correlation_id).await?;
                    }
                }
                Some(Outcome::Failed { reason } | Outcome::Rejected { reason }) => dirty = Some(reason),
                Some(Outcome::Retry { reason }) => bail!(reason),
                None => bail!("the cluster's agent did not answer in time"),
            }
        }
        let mut tx = self.db.begin().await?;
        self.release(&mut tx, cluster.id, env.id, dirty.as_deref()).await?;
        if dirty.is_none() {
            self.forget(&mut tx, env.id).await?;
        }
        let message = dirty.map(|why| format!("namespace {} was set aside: {why}", env.namespace)).unwrap_or_default();
        transition(&mut tx, env.id, "deleted", &message, job.correlation_id).await?;
        self.enqueue_notify(&mut tx, env.id, job.correlation_id).await?;
        Ok(tx.commit().await?)
    }

    async fn run_cancel(&self, job: &Job) -> Result<()> {
        let (env, cluster) = self.environment(job.key.parse()?).await?;
        let Some(slot) = self.leased(&mut *self.db.acquire().await?, env.id).await? else { return Ok(()) };
        if cluster.mode != "agent" || env.status != "cancelled" {
            return Ok(());
        }
        // Meanwhile it goes on with what it has, so it has to hear of this once it is back.
        if !is_online(&cluster) {
            bail!("the cluster's agent is not connected");
        }
        let force = job.payload["force"].as_bool().unwrap_or(false);
        // As long as a migration may take.
        let op = self.submit(cluster.id, env.id, &Action::Cancel { slot, force }, json!({}), 1860, job.correlation_id).await?;
        loop {
            if let ControlFlow::Break(answer) = self.answer(op).await? {
                if let Some(Outcome::Failed { reason } | Outcome::Rejected { reason } | Outcome::Retry { reason }) = answer {
                    self.note(env.id, "cancel_failed", &reason, job.correlation_id).await?;
                }
                return Ok(());
            }
            // Whatever comes next has been waiting for this job, and settles with the agent itself.
            if self.environment(env.id).await?.0.status != "cancelled" {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    }

    async fn run_one_job(&self, job: &Job) -> Result<()> {
        let (env, cluster) = self.environment(job.key.parse()?).await?;
        let (name, actor) = (job.payload["job"].as_str().unwrap_or_default(), job.payload["actor"].as_str().unwrap_or_default());
        let running = |e: &Environment| e.status == "ready" || e.status == "health_check_failed";
        let (true, Some(spec), Some(images)) = (running(&env), &env.spec, &env.images) else { return Ok(()) };
        let Some(Service::Job(j)) = spec.service(name) else { return Ok(()) };
        let Some(slot) = self.leased(&mut *self.db.acquire().await?, env.id).await? else { return Ok(()) };
        let op = match self.underway(env.id, &["run_job"], Some(job.correlation_id)).await? {
            Some(op) => op,
            None if !is_online(&cluster) && job.is_last_attempt() => {
                return self.note(env.id, "job_failed", &format!("{name}: the cluster's agent is not connected"), job.correlation_id).await;
            }
            None if !is_online(&cluster) => bail!("the cluster's agent is not connected"),
            None => {
                let plan = Plan { spec: spec.0.clone(), images: images.0.clone(), hostnames: self.hostnames(env.id).await?, values: BTreeMap::new() };
                let action = Action::RunJob { slot, plan, job: name.into() };
                self.submit(cluster.id, env.id, &action, json!({"deployment": job.correlation_id}), i64::from(j.timeout.0) + 180, job.correlation_id).await?
            }
        };
        let (kind, message) = loop {
            match self.answer(op).await? {
                ControlFlow::Break(Some(Outcome::Done { .. })) => break ("job_done", format!("{name}, run by {}", actor.trim_start_matches("user:"))),
                ControlFlow::Break(Some(Outcome::Failed { reason } | Outcome::Rejected { reason } | Outcome::Retry { reason })) => {
                    break ("job_failed", format!("{name}: {}", reason.lines().next().unwrap_or_default()));
                }
                ControlFlow::Break(None) => break ("job_failed", format!("{name}: nobody knows how it ended, see its log")),
                // A deployment or the end of the environment waits for this one, and settles with the agent itself.
                ControlFlow::Continue(()) if !running(&self.environment(env.id).await?.0) => return Ok(()),
                ControlFlow::Continue(()) => tokio::time::sleep(Duration::from_secs(1)).await,
            }
        };
        self.note(env.id, kind, &message, job.correlation_id).await
    }

    async fn run_stop(&self, job: &Job) -> Result<()> {
        let (env, cluster) = self.environment(job.key.parse()?).await?;
        if env.status != "stopping" {
            return Ok(());
        }
        if !is_online(&cluster) {
            bail!("the cluster's agent is not connected");
        }
        let mut problem = None;
        if let Some(slot) = self.leased(&mut *self.db.acquire().await?, env.id).await? {
            let op = self.submit(cluster.id, env.id, &Action::Stop { slot }, json!({}), 420, job.correlation_id).await?;
            problem = match self.wait(op).await? {
                Some(Outcome::Done { .. }) => None,
                Some(Outcome::Failed { reason } | Outcome::Rejected { reason }) => Some(format!("it did not stop: {reason}")),
                Some(Outcome::Retry { reason }) => bail!(reason),
                None => bail!("the cluster's agent did not answer in time"),
            };
        }
        let mut db = self.db.acquire().await?;
        let to = if problem.is_some() { "health_check_failed" } else { "stopped" };
        transition(&mut db, env.id, to, &problem.unwrap_or_default(), job.correlation_id).await?;
        Ok(())
    }

    async fn run_restart(&self, job: &Job) -> Result<()> {
        let (env, cluster) = self.environment(job.key.parse()?).await?;
        if env.status != "ready" && env.status != "health_check_failed" {
            return Ok(());
        }
        if cluster.mode == "agent" {
            let Some(slot) = self.leased(&mut *self.db.acquire().await?, env.id).await? else { return Ok(()) };
            let op = self.submit(cluster.id, env.id, &Action::Restart { slot, service: None }, json!({}), 60, job.correlation_id).await?;
            return match self.wait(op).await? {
                Some(Outcome::Done { .. }) => Ok(()),
                Some(Outcome::Rejected { reason } | Outcome::Failed { reason }) => self.note(env.id, "restart_failed", &reason, job.correlation_id).await,
                Some(Outcome::Retry { reason }) => bail!(reason),
                None => bail!("the cluster's agent did not answer in time"),
            };
        }
        veyra_kubernetes::restart(&self.cluster_client(&cluster)?, &env.namespace).await
    }

    /// Commit status and pull request comment, always describing the present state.
    async fn run_notify(&self, job: &Job) -> Result<()> {
        let id: Uuid = serde_json::from_value(job.payload["environment"].clone())?;
        let (env, _) = self.environment(id).await?;
        let app = fetch!(&self.db, veyra_database::Application, "applications", env.application_id)
            .await?
            .context("application is gone")?;
        let permissions = json!({"statuses": "write", "pull_requests": "write"});
        let Some(token) = self.git_token(env.organization_id, &app.repository, permissions).await? else {
            return Ok(());
        };
        let url = env.preview_url.clone();
        if let Some(commit) = &env.source_commit_sha {
            let state = match &*env.status {
                "ready" => "success",
                s if s.ends_with("_failed") || s == "cancelled" => "failure",
                "expired" | "deleting" | "deleted" | "created" | "stopping" | "stopped" => "",
                _ => "pending",
            };
            if !state.is_empty() {
                let mut body = json!({"state": state, "context": format!("preview/{}", app.slug),
                    "description": format!("Environment {}: {}", env.name, env.status)});
                if state == "success" {
                    body["target_url"] = url.clone().into();
                }
                self.github.commit_status(&token, &app.repository, commit, &body).await?;
            }
        }
        // A workflow that deploys writes its own comment, and two would only confuse.
        let trigger: Option<String> = sqlx::query_scalar("select trigger from deployments where environment_id = $1 and trigger <> 'retry' order by number desc limit 1").bind(id).fetch_optional(&self.db).await?;
        if let Some(number) = env.pull_request_number.filter(|_| trigger.as_deref() != Some("ci")) {
            let preview = if env.status == "ready" { url } else { "-".into() };
            let body = format!(
                "### Preview Environment\n\n| | |\n|---|---|\n| Application | {} |\n| Branch | `{}` |\n| Commit | {} |\n| Status | {} |\n| Preview URL | {preview} |",
                app.slug,
                env.source_branch,
                env.source_commit_sha.as_deref().unwrap_or("-"),
                env.status,
            );
            let comment =
                self.github.upsert_comment(&token, &app.repository, number, env.github_comment_id, &body).await?;
            sqlx::query("update environments set github_comment_id = $2 where id = $1")
                .bind(id)
                .bind(comment)
                .execute(&self.db)
                .await?;
        }
        Ok(())
    }

    async fn run_webhook(&self, job: &Job) -> Result<()> {
        #[derive(Deserialize)]
        struct Payload {
            installation: i64,
            event: GitEvent,
        }
        let Payload { installation, event: e } = serde_json::from_value(job.payload.clone())?;
        // Only the organization that proved it owns the installation gets its events.
        // Matching by id follows renames; matching by name pins the id the first time.
        let apps: Vec<Uuid> = sqlx::query_scalar(
            "update applications a set repository_id = $2, repository = $3 from integrations i
             where i.provider = 'github' and i.installation_id = $1 and a.organization_id = i.organization_id
               and a.deleted_at is null
               and (a.repository_id = $2 or (a.repository_id is null and lower(a.repository) = lower($3)))
             returning a.id",
        )
        .bind(installation)
        .bind(e.repository_id)
        .bind(&e.repository)
        .fetch_all(&self.db)
        .await?;
        for app in apps {
            match self.apply_event(app, &e, job.correlation_id).await {
                Ok(()) => {}
                Err(Error::Internal(e)) => return Err(e),
                Err(refused) => info!(application = %app, "event ignored: {refused}"),
            }
        }
        Ok(())
    }

    async fn apply_event(&self, app: Uuid, e: &GitEvent, correlation: Uuid) -> veyra_core::Result<()> {
        let (source, branch, commit) = match &e.change {
            Change::Pushed { branch, commit } => (crate::Source::Branch, branch, commit),
            Change::PullRequestUpdated { from_fork: true, number, .. } => {
                // Outsiders' code gets no environment and no credentials on its own.
                return Err(Error::forbidden(format!("pull request {number} comes from a fork")));
            }
            Change::PullRequestUpdated { number, branch, commit, .. } => (crate::Source::PullRequest(*number), branch, commit),
            Change::BranchDeleted { branch } => {
                // A late event must not remove the preview of a branch that was pushed again.
                if self.branch_exists(app, branch).await? {
                    return Err(Error::conflict("the branch exists again"));
                }
                return self.source_gone(app, "source_branch = $2 and source_type in ('branch', 'pull_request', 'workflow')", branch, e, correlation).await;
            }
            Change::PullRequestClosed { number } => {
                return self.source_gone(app, "source_ref = $2", &format!("pr:{number}"), e, correlation).await;
            }
        };
        self.deploy(
            app,
            DeployRequest {
                source,
                branch: branch.clone(),
                commit: Some(commit.clone()),
                verify_commit: false,
                digest: None,
                trigger: Trigger::Webhook,
                ttl: None,
                max_ttl: None,
                policy: Policy::default(),
                blueprint: None,
                overrides: Default::default(),
                variables: BTreeMap::new(),
                actor: "webhook:github".into(),
                at: Some(e.at),
                run: None,
                correlation_id: correlation,
            },
        )
        .await
        .map(drop)
    }

    /// Whether the provider has the branch right now.
    pub async fn branch_exists(&self, application: Uuid, branch: &str) -> veyra_core::Result<bool> {
        let app = fetch!(&self.db, veyra_database::Application, "applications", application).await.context("loading application")?;
        let app = app.ok_or(Error::NotFound("application"))?;
        let token = self.git_token(app.organization_id, &app.repository, json!({"contents": "read"})).await?;
        Ok(self.github.branch_head(token.as_deref(), &app.repository, branch).await?.is_some())
    }

    async fn source_gone(&self, app: Uuid, matching: &'static str, value: &str, e: &GitEvent, correlation: Uuid) -> veyra_core::Result<()> {
        let mut tx = self.db.begin().await.context("begin")?;
        let scope = Scope::load(&mut tx, app).await?;
        // `matching` is one of the two literals above.
        let sql = format!(
            "update environments set source_updated_at = $3 where application_id = $1 and {matching}
               and deleted_at is null and (source_updated_at is null or source_updated_at <= $3) returning *"
        );
        let gone: Vec<Environment> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(app)
            .bind(value)
            .bind(e.at)
            .fetch_all(&mut *tx)
            .await
            .context("finding environments")?;
        let closed = matches!(e.change, Change::PullRequestClosed { .. });
        let mut doomed = Vec::new();
        for env in gone {
            let policy = scope.policy(&env.policy);
            if if closed { policy.cleanup_on_pr_close } else { policy.cleanup_on_branch_delete } {
                doomed.push(env.id);
            } else {
                event(&mut tx, env.id, "source_gone", "kept by policy until it expires", correlation).await.context("event")?;
            }
        }
        tx.commit().await.context("commit")?;
        let reason = if closed { "pull request closed" } else { "branch deleted" };
        for id in doomed {
            self.delete(id, reason, "webhook:github", correlation).await?;
        }
        Ok(())
    }
}
