//! Environments made from a blueprint: what is copied, what is made new, and the values and images
//! each deployment needs.
use crate::{ACTIVE, DeployRequest, Engine, Scope, Source, Trigger, agents::connection};
use anyhow::{Context, Result, anyhow, bail};
use chrono::SecondsFormat;
use veyra_agent_protocol::{Plan, Values};
use veyra_core::{
    Error,
    crypto::random_token,
    naming,
    policy::{Policy, Ttl},
    resolve::{self, PARAMETERS, Pairs},
    spec::{Container, Hook, MAX_VALUE, Resources, Service, Severity, Spec, Variable},
};
use veyra_database::{Blueprint, Cluster, Environment, RegistryConnection, audit, fetch};
use serde::Deserialize;
use serde_json::json;
use sqlx::{PgConnection, types::Json};
use std::collections::{BTreeMap, BTreeSet};
use utoipa::ToSchema;
use uuid::Uuid;

/// The connection that stands for the application's own secrets, kept in Veyra.
const APPLICATION: &str = "application";

#[derive(Clone, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ImageChoice {
    pub tag: Option<String>,
    pub digest: Option<String>,
}

#[derive(Clone, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct VariableChoice {
    /// Not needed if a single service is public, which is then meant.
    #[serde(default)]
    pub service: String,
    pub key: String,
    /// May contain references, unless it is a secret.
    pub value: String,
    #[serde(default)]
    pub secret: bool,
}

/// How many and how large, for one service of one environment. What is left out stays as the blueprint says.
#[derive(Clone, Default, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct SizeChoice {
    /// Containers only. Still within what the cluster allows.
    pub replicas: Option<u32>,
    /// Only the amounts given are replaced. Their sum must fit a namespace of the cluster.
    #[serde(default)]
    pub resources: Resources,
}

/// What a new environment does differently from its blueprint. Kept for later deployments.
#[derive(Clone, Default)]
pub struct Overrides {
    pub images: BTreeMap<String, ImageChoice>,
    pub variables: Vec<VariableChoice>,
    /// Values of the blueprint's parameters, by name.
    pub parameters: BTreeMap<String, String>,
    /// Replicas and resources, by service.
    pub sizes: BTreeMap<String, SizeChoice>,
    /// One label or a whole host under the cluster's domain.
    pub domain: Option<String>,
}

impl Overrides {
    fn is_empty(&self) -> bool {
        self.images.is_empty() && self.variables.is_empty() && self.parameters.is_empty() && self.sizes.is_empty() && self.domain.is_none()
    }

    /// The image a pipeline pushed, for the service people open, unless one was named.
    pub(crate) fn digest(&mut self, spec: Option<&Spec>, digest: Option<&str>) {
        if let (Some(d), Some(c)) = (digest, spec.and_then(|s| s.public().next()))
            && c.image.from.is_none()
        {
            self.images.entry(c.name.clone()).or_insert(ImageChoice { tag: None, digest: Some(d.into()) });
        }
    }
}

pub struct CloneRequest {
    /// The latest without it.
    pub version: Option<i32>,
    pub name: String,
    pub branch: Option<String>,
    pub commit: Option<String>,
    pub overrides: Overrides,
    pub ttl: Option<Ttl>,
    /// Without it nothing runs and no namespace is taken until the first deployment.
    pub deploy: bool,
    pub actor: String,
    pub correlation_id: Uuid,
}

fn secret_context(environment: Uuid, service: &str, key: &str) -> String {
    format!("environment-secret:{environment}:{service}:{key}")
}
pub fn connection_context(project: Uuid, name: &str) -> String {
    format!("secret-connection:{project}:{name}")
}

/// Letters, digits, dashes and underscores, so a value fits into a URL as it is.
fn random_secret(length: usize) -> String {
    let mut s = String::new();
    while s.len() < length {
        s.push_str(&random_token(""));
    }
    s.truncate(length);
    s
}

/// Puts the overrides into the spec, except for secret values, which are returned.
fn apply(spec: &mut Spec, o: Overrides) -> veyra_core::Result<Vec<(String, String, String)>> {
    for (name, choice) in o.images {
        match spec.services.iter_mut().find(|s| s.name() == name) {
            Some(Service::Container(Container { image, .. }) | Service::Job(veyra_core::spec::Job { image, .. })) if image.from.is_none() => {
                (image.tag, image.digest) = (choice.tag, choice.digest);
            }
            _ => return Err(Error::invalid(format!("'{name}' has no image of its own to replace"))),
        }
    }
    let mut secrets = Vec::new();
    let only = match spec.public().collect::<Vec<_>>()[..] {
        [c] => Some(c.name.clone()),
        _ => None,
    };
    for mut v in o.variables {
        if v.service.is_empty() {
            v.service = only.clone().ok_or_else(|| Error::invalid(format!("name the service that gets {}", v.key)))?;
        }
        let variables = match spec.services.iter_mut().find(|s| s.name() == v.service) {
            Some(Service::Container(c)) => &mut c.variables,
            Some(Service::Job(j)) => &mut j.variables,
            _ => return Err(Error::invalid(format!("'{}' takes no variables", v.service))),
        };
        if v.value.len() > MAX_VALUE {
            return Err(Error::invalid(format!("the value of {} is too long", v.key)));
        }
        variables.retain(|old| old.key != v.key);
        if v.secret {
            // Its place in the spec shows that the key exists; the value is stored apart.
            variables.push(Variable { key: v.key.clone(), generated: Some(32), ..Default::default() });
            secrets.push((v.service, v.key, v.value));
        } else {
            variables.push(Variable { key: v.key, value: Some(v.value), ..Default::default() });
        }
    }
    for (name, size) in o.sizes {
        let s = spec.services.iter_mut().find(|s| s.name() == name).ok_or_else(|| Error::invalid(format!("there is no service {name}")))?;
        match (&mut *s, size.replicas) {
            (Service::Container(c), Some(n)) => c.replicas = n,
            (_, Some(_)) => return Err(Error::invalid(format!("only a container has replicas, and {name} is not one"))),
            (_, None) => {}
        }
        s.resources_mut().overlay(&size.resources);
    }
    for (name, value) in o.parameters {
        let p = spec.parameters.iter_mut().find(|p| p.name == name).ok_or_else(|| Error::invalid(format!("the blueprint has no parameter {name}")))?;
        if let Some(why) = p.refuses(&value) {
            return Err(Error::invalid(why));
        }
        if p.secret {
            secrets.push((PARAMETERS.to_owned(), name, value));
        } else {
            // The environment's spec keeps what was chosen, for every later deployment.
            p.default = Some(value);
        }
    }
    Ok(secrets)
}

/// A new environment needs a value for every parameter.
fn complete(spec: &Spec, secrets: &[(String, String, String)]) -> veyra_core::Result<()> {
    let given = |name: &str| secrets.iter().any(|(service, key, _)| service == PARAMETERS && key == name);
    let missing: Vec<&str> = spec.parameters.iter().filter(|p| if p.secret { !given(&p.name) } else { p.default.is_none() }).map(|p| p.name.as_str()).collect();
    match missing[..] {
        [] => Ok(()),
        [one] => Err(Error::invalid(format!("give a value for parameter {one}"))),
        _ => Err(Error::invalid(format!("give values for parameters {}", missing.join(", ")))),
    }
}

/// What `Engine::create` needs to know about the blueprint.
pub(crate) struct Prepared {
    version: Uuid,
    pub spec: Spec,
    secrets: Vec<(String, String, String)>,
    domain: Option<String>,
    blueprint: String,
}

/// Whether any image or variable depends on which commit is deployed.
fn needs_commit(spec: &Spec) -> bool {
    let tag = |s: &Service| match s {
        Service::Container(Container { image, .. }) | Service::Job(veyra_core::spec::Job { image, .. }) => {
            image.repository.is_some() && image.digest.is_none() && image.tag.as_ref().is_none_or(|t| t.contains("deployment.commit_sha"))
        }
        Service::Database(_) => false,
    };
    let variable = |v: &Variable| [&v.value, &v.alias].into_iter().flatten().any(|t| t.contains("deployment.commit_sha"));
    spec.services.iter().any(|s| tag(s) || s.variables().iter().any(variable) || s.files().iter().any(|f| f.content.contains("deployment.commit_sha")))
}

impl Engine {
    /// A new environment with the content of a published version, and nothing of any other environment.
    pub async fn clone_blueprint(&self, id: Uuid, c: CloneRequest) -> veyra_core::Result<Environment> {
        let mut tx = self.db.begin().await.context("begin")?;
        let b = fetch!(&mut *tx, Blueprint, "blueprints", id).await.context("loading blueprint")?;
        let b = b.filter(|b| b.deleted_at.is_none()).ok_or(Error::NotFound("blueprint"))?;
        let scope = Scope::load(&mut tx, b.application_id).await?;
        let prepared = self.prepare(&mut tx, &scope, &b, c.version, c.overrides).await?;
        let request = DeployRequest {
            source: Source::Manual(c.name),
            branch: c.branch.unwrap_or_else(|| scope.application.default_branch.clone()),
            verify_commit: c.commit.is_some(),
            commit: c.commit,
            digest: None,
            trigger: Trigger::Manual,
            ttl: c.ttl,
            max_ttl: None,
            policy: Policy::default(),
            blueprint: None,
            overrides: Overrides::default(),
            variables: BTreeMap::new(),
            actor: c.actor,
            at: None,
            run: None,
            correlation_id: c.correlation_id,
        };
        crate::check_request(&request)?;
        let policy = scope.policy(&request.policy);
        crate::allowed(&policy, &request)?;
        let ttl = crate::lifetime(&policy, c.ttl, Some(&prepared.spec), None)?;
        let reference = request.source.reference(&request.branch);
        let taken: bool = sqlx::query_scalar("select exists (select 1 from environments where application_id = $1 and source_ref = $2 and status = any($3))")
            .bind(scope.application.id)
            .bind(&reference)
            .bind(ACTIVE)
            .fetch_one(&mut *tx)
            .await
            .context("finding environment")?;
        if taken {
            return Err(Error::conflict("an environment with this name already exists"));
        }
        let env = self.create(&mut tx, &scope, &request, &reference, ttl, Some(prepared)).await?;
        if c.deploy {
            self.new_deployment(&mut tx, &env, request.commit.as_deref(), request.verify_commit, "clone", &request.actor, c.correlation_id).await?;
        }
        let env = fetch!(&mut *tx, Environment, "environments", env.id).await.context("reloading")?;
        tx.commit().await.context("commit")?;
        env.ok_or(Error::NotFound("environment"))
    }

    /// A published version with the overrides in it, checked and ready to become an environment.
    async fn prepare(&self, tx: &mut PgConnection, scope: &Scope, b: &Blueprint, version: Option<i32>, o: Overrides) -> veyra_core::Result<Prepared> {
        let version = version.unwrap_or(b.latest_version);
        if version == 0 {
            return Err(Error::conflict("publish the blueprint first"));
        }
        let found: Option<(Uuid, Json<Spec>)> = sqlx::query_as("select id, spec from blueprint_versions where blueprint_id = $1 and version = $2")
            .bind(b.id)
            .bind(version)
            .fetch_optional(&mut *tx)
            .await
            .context("loading version")?;
        let (version, Json(mut spec)) = found.ok_or(Error::NotFound("version"))?;
        let domain = o.domain.clone();
        let secrets = apply(&mut spec, o)?;
        complete(&spec, &secrets)?;
        self.sound(tx, scope.project.id, &spec).await?;
        Ok(Prepared { version, spec, secrets, domain, blueprint: b.slug.clone() })
    }

    async fn sound(&self, tx: &mut PgConnection, project: Uuid, spec: &Spec) -> veyra_core::Result<()> {
        if let Some(f) = spec.check().into_iter().find(|f| f.severity == Severity::Error) {
            return Err(Error::invalid(format!("{}: {}", f.path, f.message)));
        }
        self.known_connections(tx, project, spec).await
    }

    /// The blueprint a new environment of a branch or pull request is made from, if any.
    pub(crate) async fn chosen(&self, tx: &mut PgConnection, s: &Scope, r: &DeployRequest) -> veyra_core::Result<Option<Prepared>> {
        let found: Option<Blueprint> = match &r.blueprint {
            Some(slug) => {
                let b: Option<Blueprint> = sqlx::query_as("select * from blueprints where project_id = $1 and slug = $2 and deleted_at is null")
                    .bind(s.project.id).bind(slug).fetch_optional(&mut *tx).await.context("loading blueprint")?;
                let b = b.ok_or(Error::NotFound("blueprint"))?;
                if b.application_id != s.application.id {
                    return Err(Error::invalid(format!("blueprint '{slug}' belongs to another application")));
                }
                Some(b)
            }
            None if matches!(r.trigger, Trigger::Webhook | Trigger::Ci | Trigger::Cli) && s.cluster(&mut *tx).await?.mode == "agent" => {
                sqlx::query_as("select b.* from blueprints b join projects p on p.default_blueprint_id = b.id
                        where p.id = $1 and b.application_id = $2 and b.latest_version > 0 and b.deleted_at is null")
                    .bind(s.project.id).bind(s.application.id).fetch_optional(&mut *tx).await.context("loading default blueprint")?
            }
            None => None,
        };
        let Some(b) = found else {
            return if r.overrides.is_empty() { Ok(None) } else { Err(Error::invalid("images, variables and a domain can only be given with a blueprint")) };
        };
        let mut overrides = r.overrides.clone();
        if r.digest.is_some() {
            let latest: Option<Json<Spec>> = sqlx::query_scalar("select spec from blueprint_versions where blueprint_id = $1 and version = $2")
                .bind(b.id).bind(b.latest_version).fetch_optional(&mut *tx).await.context("loading version")?;
            overrides.digest(latest.as_deref(), r.digest.as_deref());
        }
        self.prepare(tx, s, &b, None, overrides).await.map(Some)
    }

    /// An environment stays with the blueprint it was made from.
    pub(crate) async fn same_blueprint(&self, tx: &mut PgConnection, env: &Environment, r: &DeployRequest) -> veyra_core::Result<()> {
        let Some(wanted) = &r.blueprint else { return Ok(()) };
        let slug: Option<String> = sqlx::query_scalar("select b.slug from blueprints b join blueprint_versions v on v.blueprint_id = b.id where v.id = $1")
            .bind(env.blueprint_version_id).fetch_optional(tx).await.context("loading blueprint")?;
        match slug {
            Some(s) if s == *wanted => Ok(()),
            other => Err(Error::conflict(format!(
                "environment {} was made from {}; delete it to use '{wanted}'", env.name, other.map_or("the application alone".into(), |s| format!("blueprint '{s}'"))
            ))),
        }
    }

    /// Puts overrides into an environment that exists. Returns whether that changed anything.
    pub(crate) async fn adjust(&self, tx: &mut PgConnection, env: &Environment, o: Overrides) -> veyra_core::Result<bool> {
        if o.is_empty() {
            return Ok(false);
        }
        let Some(Json(old)) = &env.spec else {
            return Err(Error::invalid("this environment runs the application alone, which has no images or variables to replace"));
        };
        // The address is reserved when an environment is made, and stays.
        let mut spec = old.clone();
        let secrets = apply(&mut spec, Overrides { domain: None, ..o })?;
        self.sound(tx, env.project_id, &spec).await?;
        if spec == *old && secrets.is_empty() {
            return Ok(false);
        }
        sqlx::query("update environments set spec = $2 where id = $1").bind(env.id).bind(Json(&spec)).execute(&mut *tx).await.context("saving spec")?;
        for (service, key, value) in &secrets {
            self.keep_secret(tx, env.id, service, key, value).await?;
        }
        // What used to be a secret and is plain now must not win over its new value.
        for s in &spec.services {
            let plain: Vec<&str> = s.variables().iter().filter(|v| v.generated.is_none()).map(|v| v.key.as_str()).collect();
            sqlx::query("delete from environment_secrets where environment_id = $1 and service = $2 and key = any($3)")
                .bind(env.id).bind(s.name()).bind(plain).execute(&mut *tx).await.context("dropping secrets")?;
        }
        Ok(true)
    }

    async fn keep_secret(&self, tx: &mut PgConnection, env: Uuid, service: &str, key: &str, value: &str) -> veyra_core::Result<()> {
        sqlx::query(
            "insert into environment_secrets (environment_id, service, key, value_encrypted) values ($1, $2, $3, $4)
             on conflict (environment_id, service, key) do update set value_encrypted = excluded.value_encrypted",
        )
        .bind(env)
        .bind(service)
        .bind(key)
        .bind(self.cipher.seal(&secret_context(env, service, key), value)?)
        .execute(tx)
        .await
        .context("saving secret")?;
        Ok(())
    }

    async fn known_connections(&self, tx: &mut PgConnection, project: Uuid, spec: &Spec) -> veyra_core::Result<()> {
        let names: Vec<String> = sqlx::query_scalar("select name from secret_connections where project_id = $1").bind(project).fetch_all(tx).await.context("loading connections")?;
        let used = spec.services.iter().flat_map(|s| s.variables()).filter_map(|v| v.secret_ref.as_ref());
        match used.map(|r| &r.connection).find(|c| *c != APPLICATION && !names.contains(c)) {
            Some(c) => Err(Error::invalid(format!("the project has no secret connection named '{c}'"))),
            None => Ok(()),
        }
    }

    /// Everything that belongs to the new environment alone: its spec, addresses and secrets.
    pub(crate) async fn equip(&self, tx: &mut PgConnection, s: &Scope, cluster: &Cluster, env: &Environment, p: Prepared) -> veyra_core::Result<()> {
        let template = match env.source_type.as_str() {
            "pull_request" => &p.spec.domain.pull_request,
            "manual" => &p.spec.domain.named,
            _ => &p.spec.domain.branch,
        };
        let public: Vec<&Container> = p.spec.public().collect();
        let number = env.pull_request_number.unwrap_or_default().to_string();
        let mut first = None;
        for c in &public {
            let asked = p.domain.as_deref().map(|d| d.strip_suffix(&format!(".{}", cluster.preview_domain)).unwrap_or(d));
            let label = match asked {
                Some(_) if public.len() > 1 => return Err(Error::invalid("several services are public, so their names come from the blueprint")),
                Some(d) if d.len() > 63 || naming::slugify(d) != d => return Err(Error::invalid(format!("the domain must be one name directly under {}", cluster.preview_domain))),
                Some(d) => d.to_owned(),
                None => naming::label(template, &[
                    ("pr_number", &number), ("branch_slug", &env.source_branch), ("environment_name", &env.name),
                    ("project_name", &s.project.slug), ("service_name", &c.name), ("blueprint_name", &p.blueprint),
                ]),
            };
            let mut host = format!("{label}.{}", cluster.preview_domain);
            if !reserve(tx, env.id, &c.name, &host).await? {
                if asked.is_some() {
                    return Err(Error::conflict(format!("{host} is already in use")));
                }
                host = format!("{}.{}", naming::label("{{l}}-{{id}}", &[("l", &label), ("id", &naming::short_id(env.id))]), cluster.preview_domain);
                if !reserve(tx, env.id, &c.name, &host).await? {
                    return Err(Error::conflict(format!("{host} is already in use")));
                }
            }
            first.get_or_insert(host);
        }
        let host = first.unwrap_or_default();
        let url = if host.is_empty() { String::new() } else { format!("{}://{host}", cluster.preview_scheme) };
        sqlx::query("update environments set blueprint_version_id = $2, spec = $3, hostname = $4, preview_url = $5 where id = $1")
            .bind(env.id)
            .bind(p.version)
            .bind(Json(&p.spec))
            .bind(host)
            .bind(url)
            .execute(&mut *tx)
            .await
            .context("saving spec")?;

        let mut secrets = p.secrets;
        for s in &p.spec.services {
            if let Service::Database(d) = s {
                secrets.push((d.name.clone(), d.engine.password_key().into(), random_secret(40)));
            }
            for (key, length) in s.variables().iter().filter_map(|v| Some((&v.key, v.generated?))) {
                if !secrets.iter().any(|(service, k, _)| service == s.name() && k == key) {
                    secrets.push((s.name().to_owned(), key.clone(), random_secret(length as usize)));
                }
            }
        }
        for (service, key, value) in secrets {
            self.keep_secret(tx, env.id, &service, &key, &value).await?;
        }
        Ok(())
    }

    /// Addresses and secrets of an environment that is proven gone.
    pub(crate) async fn forget(&self, tx: &mut PgConnection, env: Uuid) -> Result<()> {
        sqlx::query("delete from domains where environment_id = $1").bind(env).execute(&mut *tx).await?;
        sqlx::query("delete from environment_secrets where environment_id = $1").bind(env).execute(tx).await?;
        Ok(())
    }

    pub(crate) async fn hostnames(&self, env: Uuid) -> Result<BTreeMap<String, String>> {
        let rows: Vec<(String, String)> = sqlx::query_as("select service, hostname from domains where environment_id = $1").bind(env).fetch_all(&self.db).await?;
        Ok(rows.into_iter().collect())
    }

    /// Values of every service, for this moment. An error says what is missing, never a value.
    pub(crate) async fn values(&self, environment: Uuid, spec: &Spec) -> Result<BTreeMap<String, Values>> {
        let env = fetch!(&self.db, Environment, "environments", environment).await?.context("environment is gone")?;
        let (number, commit): (i32, Option<String>) =
            sqlx::query_as("select number, commit_sha from deployments where environment_id = $1 order by number desc limit 1").bind(env.id).fetch_one(&self.db).await?;
        let scheme = env.preview_url.split_once("://").map_or("https", |(s, _)| s);
        let mut context = resolve::Context {
            facts: [
                ("environment.id", env.id.to_string()),
                ("environment.name", env.name.clone()),
                ("environment.expires_at", env.expires_at.to_rfc3339_opts(SecondsFormat::Secs, true)),
                ("deployment.branch", env.source_branch.clone()),
                ("deployment.number", number.to_string()),
            ].map(|(k, v)| (k.to_owned(), v)).into(),
            urls: self.hostnames(env.id).await?.into_iter().map(|(service, host)| (service, format!("{scheme}://{host}"))).collect(),
            ..Default::default()
        };
        if !env.preview_url.is_empty() {
            context.facts.insert("environment.public_url".into(), env.preview_url.clone());
        }
        if let Some(c) = commit {
            context.facts.insert("deployment.commit_sha".into(), c);
        }
        let rows: Vec<(String, String, String)> =
            sqlx::query_as("select service, key, value_encrypted from environment_secrets where environment_id = $1").bind(env.id).fetch_all(&self.db).await?;
        for (service, key, sealed) in rows {
            let value = self.cipher.open(&secret_context(env.id, &service, &key), &sealed)?;
            context.own.insert((service, key), value);
        }
        context.external = self.external(&env, spec).await?;
        let all = resolve::resolve(spec, &context).map_err(|e| anyhow!(e))?;
        let mut files = resolve::files(spec, &context).map_err(|e| anyhow!(e))?;
        Ok(all.into_iter().map(|(service, (variables, secrets))| { let files = files.remove(&service).unwrap_or_default(); (service, Values { variables, secrets, files }) }).collect())
    }

    async fn external(&self, env: &Environment, spec: &Spec) -> Result<Pairs> {
        let mut wanted: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
        for r in spec.services.iter().flat_map(|s| s.variables()).filter_map(|v| v.secret_ref.as_ref()) {
            wanted.entry(&r.connection).or_default().insert(&r.name);
        }
        let mut out = Pairs::new();
        for (connection, names) in wanted {
            let mut found = if connection == APPLICATION {
                let (mut plain, secret) = self.variables(env.application_id, env.id).await?;
                plain.extend(secret);
                plain
            } else {
                let sealed: Option<String> = sqlx::query_scalar("select token_encrypted from secret_connections where project_id = $1 and name = $2")
                    .bind(env.project_id).bind(connection).fetch_optional(&self.db).await?;
                let sealed = sealed.with_context(|| format!("the project has no secret connection named '{connection}'"))?;
                self.doppler(&self.cipher.open(&connection_context(env.project_id, connection), &sealed)?, &names).await.with_context(|| format!("reading {connection}"))?
            };
            out.extend(names.into_iter().filter_map(|n| Some(((connection.to_owned(), n.to_owned()), found.remove(n)?))));
        }
        Ok(out)
    }

    /// Check the provider's own scope on connection and every read, not the user-chosen alias.
    async fn doppler(&self, token: &str, names: &BTreeSet<&str>) -> Result<BTreeMap<String, String>> {
        if self.doppler_previews.is_empty() {
            bail!("no preview configs approved in DOPPLER_PREVIEW_CONFIGS");
        }
        let keys = names.iter().copied().chain(["DOPPLER_PROJECT", "DOPPLER_CONFIG"]).collect::<Vec<_>>().join(",");
        let query = [("format", "json"), ("secrets", keys.as_str())];
        let r = self.http.get(format!("{}/v3/configs/config/secrets/download", self.doppler_url)).bearer_auth(token).query(&query).send().await;
        let r = r.map_err(|_| anyhow!("Doppler did not answer"))?;
        match r.status().as_u16() {
            200 => {
                let mut values: BTreeMap<String, String> = r.json().await.context("Doppler answered something else than secrets")?;
                let project = values.get("DOPPLER_PROJECT").context("Doppler did not confirm the project")?;
                let config = values.get("DOPPLER_CONFIG").context("Doppler did not confirm the config")?;
                if !self.doppler_previews.contains(&format!("{project}/{config}")) {
                    bail!("Doppler token is not for an approved preview config");
                }
                values.retain(|key, _| names.contains(key.as_str()));
                Ok(values)
            }
            401 | 403 => bail!("Doppler refused the token"),
            s => bail!("Doppler answered {s}"),
        }
    }

    /// The plan of a deployment, its values left out. `Err(Ok(_))` is for a person to correct.
    pub(crate) async fn plan(&self, cluster: &Cluster, env: &Environment, spec: &Spec, commit: Option<&str>) -> Result<Plan, Result<String>> {
        let registry = match cluster.registry_id {
            Some(id) => fetch!(&self.db, RegistryConnection, "registry_connections", id).await.map_err(|e| Err(e.into()))?,
            None => None,
        };
        let host = connection(&registry.ok_or(Ok("the cluster has no registry connection".to_owned()))?).host();
        // Each image once: services often share one.
        let mut pinned: BTreeMap<(String, Option<String>), String> = BTreeMap::new();
        let mut images = BTreeMap::new();
        for s in &spec.services {
            let (repository, tag, digest) = match s {
                Service::Database(d) => (d.engine.repository().to_owned(), d.version.clone(), None),
                Service::Container(Container { image, .. }) | Service::Job(veyra_core::spec::Job { image, .. }) => {
                    let image = match image.from.as_deref().and_then(|f| spec.service(f)) {
                        Some(Service::Container(c)) => &c.image,
                        _ => image,
                    };
                    let commit = commit.unwrap_or_default();
                    let tag = match &image.tag {
                        Some(t) => veyra_core::spec::parse(t).map_err(Ok)?.into_iter().map(|p| match p {
                            veyra_core::spec::Part::Text(t) => t,
                            veyra_core::spec::Part::Reference(_) => commit.to_owned(),
                        }).collect(),
                        None => commit.to_owned(),
                    };
                    (image.repository.clone().unwrap_or_default(), tag, image.digest.clone())
                }
            };
            let key = (format!("{host}/{repository}{}", if digest.is_some() { String::new() } else { format!(":{tag}") }), digest);
            if !pinned.contains_key(&key) {
                let image = self.pin(cluster, &key.0, key.1.as_deref()).await.map_err(|e| Ok(format!("{}: {e}", s.name())))?;
                pinned.insert(key.clone(), image);
            }
            images.insert(s.name().to_owned(), pinned[&key].clone());
        }
        let hostnames = self.hostnames(env.id).await.map_err(Err)?;
        // Resolved again when it is sent; this finds what is missing while it can still be explained.
        self.values(env.id, spec).await.map_err(|e| Ok(format!("{e:#}")))?;
        sqlx::query("update environments set images = $2 where id = $1").bind(env.id).bind(Json(&images)).execute(&self.db).await.map_err(|e| Err(e.into()))?;
        Ok(Plan { spec: spec.clone(), images, hostnames, values: BTreeMap::new() })
    }

    pub(crate) fn needs_commit(spec: &Spec) -> bool {
        needs_commit(spec)
    }

    /// The plan for jobs that run before the environment goes, and how long they may take.
    pub(crate) async fn farewell(&self, env: &Environment) -> Result<Option<(Plan, i64)>> {
        let (Some(spec), Some(images)) = (&env.spec, &env.images) else { return Ok(None) };
        let seconds: i64 = spec.services.iter().filter_map(|s| match s {
            Service::Job(j) if j.hooks.contains(&Hook::BeforeDelete) => Some(i64::from(j.timeout.0) + 60),
            _ => None,
        }).sum();
        if seconds == 0 {
            return Ok(None);
        }
        Ok(Some((Plan { spec: spec.0.clone(), images: images.0.clone(), hostnames: self.hostnames(env.id).await?, values: BTreeMap::new() }, seconds)))
    }

    /// Stores a token after proving that Doppler accepts it.
    pub async fn connect_secrets(&self, organization: Uuid, project: Uuid, name: &str, token: &str, actor: &str) -> veyra_core::Result<()> {
        if !naming::is_slug(name) || name == APPLICATION {
            return Err(Error::invalid("a name has lowercase letters, digits and dashes, and is not 'application'"));
        }
        self.doppler(token, &BTreeSet::new()).await.map_err(|e| Error::invalid(e.to_string()))?;
        let mut tx = self.db.begin().await.context("begin")?;
        sqlx::query(
            "insert into secret_connections (organization_id, project_id, name, token_encrypted) values ($1, $2, $3, $4)
             on conflict (project_id, name) do update set token_encrypted = excluded.token_encrypted",
        )
        .bind(organization)
        .bind(project)
        .bind(name)
        .bind(self.cipher.seal(&connection_context(project, name), token)?)
        .execute(&mut *tx)
        .await
        .context("saving connection")?;
        audit(&mut tx, organization, actor, "project.secret_connection.set", ("project", project), json!({"name": name})).await.context("audit")?;
        Ok(tx.commit().await.context("commit")?)
    }
}

async fn reserve(tx: &mut PgConnection, env: Uuid, service: &str, host: &str) -> veyra_core::Result<bool> {
    let done = sqlx::query(
        "insert into domains (hostname, environment_id, service) select $1, $2, $3
         where not exists (select 1 from environments where hostname = $1 and deleted_at is null and id <> $2) on conflict (hostname) do nothing",
    )
    .bind(host)
    .bind(env)
    .bind(service)
    .execute(tx)
    .await
    .context("reserving the hostname")?;
    Ok(done.rows_affected() == 1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    #[test]
    fn overrides_reach_the_spec_and_secrets_do_not() {
        let spec = || -> Spec { serde_json::from_value(json!({"services": [
            {"name": "web", "type": "container", "image": {"repository": "web", "tag": "v1"}, "port": 80, "variables": [{"key": "MODE", "value": "a"}]},
            {"name": "job", "type": "job", "image": {"from": "web"}, "hooks": ["before_deploy"]}]})).unwrap() };
        let choice = |service: &str, key: &str, secret| VariableChoice { service: service.into(), key: key.into(), value: "top-secret".into(), secret };
        let mut s = spec();
        let secrets = apply(&mut s, Overrides {
            images: [("web".to_owned(), ImageChoice { tag: Some("v2".into()), digest: None })].into(),
            variables: vec![choice("web", "KEY", true), choice("web", "MODE", false)],
            ..Default::default()
        }).unwrap();
        assert_eq!(secrets, [("web".into(), "KEY".into(), "top-secret".into())]);
        let text = serde_json::to_value(&s).unwrap();
        assert_eq!(text["services"][0]["image"]["tag"], "v2");
        assert_eq!(text["services"][0]["variables"], json!([{"key": "KEY", "generated": 32}, {"key": "MODE", "value": "top-secret"}]));
        for bad in [
            Overrides { images: [("job".to_owned(), ImageChoice { tag: Some("v2".into()), digest: None })].into(), ..Default::default() },
            Overrides { variables: vec![choice("gone", "A", false)], ..Default::default() },
        ] {
            assert!(apply(&mut spec(), bad).is_err());
        }
        assert!(!needs_commit(&s));
        assert_eq!(random_secret(100).len(), 100);
    }

    #[test]
    fn parameters_are_chosen_once_and_kept() {
        let spec = || -> Spec { serde_json::from_value(json!({
            "parameters": [{"name": "LEVEL", "choices": ["debug", "info"]}, {"name": "SIZE", "default": "s"}, {"name": "TOKEN", "secret": true}],
            "services": [{"name": "web", "type": "container", "image": {"repository": "web"}, "port": 80, "variables": [
                {"key": "A", "alias": "parameters.LEVEL"}, {"key": "B", "alias": "parameters.SIZE"}, {"key": "C", "alias": "parameters.TOKEN"}]}]})).unwrap() };
        let given = |pairs: &[(&str, &str)]| Overrides { parameters: pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect(), ..Default::default() };

        let mut s = spec();
        let secrets = apply(&mut s, given(&[("LEVEL", "debug"), ("TOKEN", "t0k")])).unwrap();
        assert_eq!(secrets, [(PARAMETERS.into(), "TOKEN".into(), "t0k".into())]);
        complete(&s, &secrets).unwrap();
        let text = serde_json::to_value(&s).unwrap();
        assert_eq!(text["parameters"], json!([{"name": "LEVEL", "default": "debug", "choices": ["debug", "info"]}, {"name": "SIZE", "default": "s"}, {"name": "TOKEN", "secret": true}]));
        assert!(!text.to_string().contains("t0k"), "a secret stays out of the spec");

        let mut s = spec();
        let secrets = apply(&mut s, given(&[])).unwrap();
        assert_eq!(complete(&s, &secrets).unwrap_err().to_string(), Error::invalid("give values for parameters LEVEL, TOKEN").to_string());
        assert!(apply(&mut spec(), given(&[("LEVEL", "trace")])).unwrap_err().to_string().contains("one of debug, info"));
        assert!(apply(&mut spec(), given(&[("GONE", "x")])).unwrap_err().to_string().contains("no parameter GONE"));
    }

    #[test]
    fn sizes_replace_only_what_is_given() {
        let spec = || -> Spec { serde_json::from_value(json!({"services": [
            {"name": "db", "type": "database", "engine": "postgresql", "version": "17", "storage": {"size": "1Gi"}},
            {"name": "web", "type": "container", "image": {"repository": "web"}, "port": 80, "resources": {"requests": {"cpu": "100m", "memory": "128Mi"}, "limits": {"cpu": "500m"}}},
            {"name": "job", "type": "job", "image": {"from": "web"}, "hooks": ["before_deploy"]}]})).unwrap() };
        let size = |v: Value| -> SizeChoice { serde_json::from_value(v).unwrap() };
        let mut s = spec();
        apply(&mut s, Overrides { sizes: [
            ("web".to_owned(), size(json!({"replicas": 2, "resources": {"limits": {"cpu": "1", "memory": "1Gi"}}}))),
            ("db".to_owned(), size(json!({"resources": {"requests": {"memory": "256Mi"}}}))),
        ].into(), ..Default::default() }).unwrap();
        let text = serde_json::to_value(&s).unwrap();
        assert_eq!(text["services"][1]["replicas"], 2);
        assert_eq!(text["services"][1]["resources"], json!({"requests": {"cpu": "100m", "memory": "128Mi"}, "limits": {"cpu": "1000m", "memory": "1Gi"}}));
        assert_eq!(text["services"][0]["resources"], json!({"requests": {"memory": "256Mi"}}));
        for (name, v, says) in [("job", json!({"replicas": 2}), "only a container"), ("gone", json!({}), "no service gone")] {
            let e = apply(&mut spec(), Overrides { sizes: [(name.to_owned(), size(v))].into(), ..Default::default() }).unwrap_err();
            assert!(e.to_string().contains(says), "{e}");
        }
        // What the blueprint's checks refuse is refused here too, when the result is checked.
        let mut s = spec();
        apply(&mut s, Overrides { sizes: [("web".to_owned(), size(json!({"replicas": 99, "resources": {"requests": {"cpu": "2"}}})))].into(), ..Default::default() }).unwrap();
        let found: Vec<String> = s.check().into_iter().filter(|f| f.severity == Severity::Error).map(|f| f.message).collect();
        assert!(found.iter().any(|m| m.contains("replicas are 1 to 50")) && found.iter().any(|m| m.contains("larger than its limit")), "{found:?}");
        assert!(serde_json::from_value::<SizeChoice>(json!({"replica": 2})).is_err(), "a typo is refused");
    }
}
