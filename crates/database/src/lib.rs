use anyhow::{Context, Result, ensure};
use chrono::{DateTime, Utc};
use veyra_core::{policy::Policy, spec::Spec};
use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeMap;
use sqlx::{FromRow, PgConnection, PgPool, postgres::PgPoolOptions, types::Json};
use utoipa::ToSchema;
use uuid::Uuid;

pub async fn connect(url: &str) -> Result<PgPool> {
    Ok(PgPoolOptions::new().max_connections(20).connect(url).await?)
}

static MIGRATIONS: sqlx::migrate::Migrator = sqlx::migrate!("../../migrations");

/// Safe to call from every process at once; sqlx takes an advisory lock.
pub async fn migrate(db: &PgPool) -> Result<()> {
    Ok(MIGRATIONS.run(db).await?)
}

/// For a process that may not migrate: it stops here rather than work on an older schema.
pub async fn ensure_migrated(db: &PgPool) -> Result<()> {
    let done: Vec<i64> = sqlx::query_scalar("select version from _sqlx_migrations where success")
        .fetch_all(db)
        .await
        .context("reading the migrations; run `veyra-api migrate --grant` with the owner's login first")?;
    let missing = MIGRATIONS.iter().find(|m| !done.contains(&m.version));
    ensure!(missing.is_none(), "migration {} is missing; run `veyra-api migrate --grant` with the owner's login first", missing.unwrap().version);
    Ok(())
}

pub async fn platform_id(db: &PgPool) -> Result<Uuid> {
    Ok(sqlx::query_scalar("select id from platform").fetch_one(db).await?)
}

#[derive(FromRow, Serialize, ToSchema, Clone, Debug)]
pub struct Organization {
    pub id: Uuid,
    pub slug: String,
    pub name: String,
    #[schema(value_type = Policy)]
    pub policy: Json<Policy>,
    /// What agents may do here through the MCP server: `off`, `read` or `write`.
    pub agent_access: String,
    pub created_at: DateTime<Utc>,
}

#[derive(FromRow, Serialize, ToSchema, Clone, Debug)]
pub struct Project {
    pub id: Uuid,
    pub organization_id: Uuid,
    pub cluster_id: Option<Uuid>,
    pub slug: String,
    pub name: String,
    #[schema(value_type = Policy)]
    pub policy: Json<Policy>,
    pub default_blueprint_id: Option<Uuid>,
    pub archived_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
}

#[derive(FromRow, Serialize, ToSchema, Clone, Debug)]
pub struct Application {
    pub id: Uuid,
    pub organization_id: Uuid,
    pub project_id: Uuid,
    pub cluster_id: Option<Uuid>,
    pub slug: String,
    pub name: String,
    pub git_provider: String,
    pub repository: String,
    pub repository_id: Option<i64>,
    pub default_branch: String,
    #[schema(value_type = Build)]
    pub build: Json<Build>,
    #[schema(value_type = Deploy)]
    pub deploy: Json<Deploy>,
    #[serde(skip)]
    pub registry_encrypted: Option<String>,
    pub preview_domain: Option<String>,
    #[schema(value_type = Policy)]
    pub policy: Json<Policy>,
    #[serde(skip)]
    pub scheduled_at: Option<DateTime<Utc>>,
    #[serde(skip)]
    pub deleted_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
}

/// A template for environments. It runs nothing itself.
#[derive(FromRow, Serialize, ToSchema, Clone, Debug)]
pub struct Blueprint {
    pub id: Uuid,
    pub organization_id: Uuid,
    pub project_id: Uuid,
    pub application_id: Uuid,
    pub slug: String,
    pub name: String,
    #[schema(value_type = Spec)]
    pub draft: Json<Spec>,
    pub draft_revision: i32,
    /// 0 until it is first published.
    pub latest_version: i32,
    #[serde(skip)]
    pub deleted_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(FromRow, Serialize, ToSchema, Clone, Debug)]
pub struct BlueprintVersion {
    pub version: i32,
    #[schema(value_type = Spec)]
    pub spec: Json<Spec>,
    pub note: String,
    pub created_by: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Serialize, serde::Deserialize, ToSchema, Clone, Debug)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Build {
    /// Build a Dockerfile from the repository and push it to `image_repository`.
    Dockerfile {
        #[serde(default = "default_dockerfile")]
        dockerfile: String,
        #[serde(default)]
        context: String,
        image_repository: String,
        /// Push over plain HTTP, for a registry inside a private network.
        #[serde(default)]
        insecure_registry: bool,
    },
    /// Deploy an image built elsewhere. `{commit_sha}` is replaced.
    Image { image: String },
}
fn default_dockerfile() -> String {
    "Dockerfile".into()
}

#[derive(Serialize, serde::Deserialize, ToSchema, Clone, Debug)]
#[serde(deny_unknown_fields)]
pub struct Deploy {
    pub port: u16,
    #[serde(default = "one")]
    pub replicas: u32,
    /// HTTP path that must answer 2xx/3xx; without it a TCP connect is enough.
    #[serde(default)]
    pub health_path: Option<String>,
    /// Needed for images that declare no numeric non-root user.
    #[serde(default)]
    pub run_as_user: Option<i64>,
    #[serde(default)]
    pub command: Vec<String>,
}
fn one() -> u32 {
    1
}

#[derive(FromRow, Serialize, ToSchema, Clone, Debug)]
pub struct Cluster {
    pub id: Uuid,
    pub organization_id: Uuid,
    pub name: String,
    pub api_server: String,
    #[serde(skip)]
    pub ca_certificate: String,
    #[serde(skip)]
    pub token_encrypted: String,
    pub ingress_class: String,
    pub ingress_namespace: String,
    pub preview_domain: String,
    pub tls_cluster_issuer: Option<String>,
    pub build_allowed_cidrs: Vec<String>,
    /// `direct`: the platform calls the API server. `agent`: an agent in the cluster calls the platform.
    pub mode: String,
    pub region: Option<String>,
    pub registry_id: Option<Uuid>,
    pub preview_scheme: String,
    pub agent_version: Option<String>,
    pub last_heartbeat_at: Option<DateTime<Utc>>,
    pub draining_at: Option<DateTime<Utc>>,
    pub report: Option<Value>,
    pub checks: Value,
    pub verified_at: Option<DateTime<Utc>>,
    /// The agent and configuration that passed the last checks; none if they failed.
    #[serde(skip)]
    pub verified_fingerprint: Option<String>,
    pub status: String,
    pub status_message: Option<String>,
    pub kubernetes_version: Option<String>,
    pub capacity: Option<Value>,
    pub last_checked_at: Option<DateTime<Utc>>,
    #[serde(skip)]
    pub deleted_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
}

/// A role in the organization's AWS account through which image metadata is read.
#[derive(FromRow, Serialize, ToSchema, Clone, Debug)]
pub struct RegistryConnection {
    pub id: Uuid,
    pub organization_id: Uuid,
    pub role_arn: String,
    pub account_id: String,
    pub region: String,
    /// Belongs in the role's trust policy.
    pub external_id: String,
    pub repositories: Vec<String>,
    pub status: String,
    pub checks: Value,
    pub verified_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
}

#[derive(FromRow, Serialize, ToSchema, Clone, Debug)]
pub struct Environment {
    pub id: Uuid,
    pub organization_id: Uuid,
    pub project_id: Uuid,
    pub application_id: Uuid,
    pub cluster_id: Uuid,
    pub name: String,
    pub source_type: String,
    pub source_ref: String,
    pub source_branch: String,
    pub source_commit_sha: Option<String>,
    pub pull_request_number: Option<i64>,
    pub github_repository: String,
    pub github_run_id: Option<i64>,
    pub github_run_attempt: Option<i32>,
    #[serde(skip)]
    pub github_comment_id: Option<i64>,
    #[serde(skip)]
    pub source_updated_at: Option<DateTime<Utc>>,
    pub namespace: String,
    pub hostname: String,
    pub preview_url: String,
    #[schema(value_type = Policy)]
    pub policy: Json<Policy>,
    pub status: String,
    pub status_message: Option<String>,
    pub created_by: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    pub deleted_at: Option<DateTime<Utc>>,
    /// Services of an environment made from a blueprint, overrides included.
    #[schema(value_type = Option<Spec>)]
    pub spec: Option<Json<Spec>>,
    pub blueprint_version_id: Option<Uuid>,
    /// By service, pinned.
    #[schema(value_type = Option<BTreeMap<String, String>>)]
    pub images: Option<Json<BTreeMap<String, String>>>,
}

#[derive(FromRow, Serialize, ToSchema, Clone, Debug)]
pub struct Deployment {
    pub id: Uuid,
    pub environment_id: Uuid,
    pub number: i32,
    pub commit_sha: Option<String>,
    pub image: Option<String>,
    pub status: String,
    pub trigger: String,
    #[serde(skip)]
    pub verify_commit: bool,
    #[serde(skip)]
    pub requested_digest: Option<String>,
    pub created_by: String,
    pub correlation_id: Uuid,
    pub error: Option<String>,
    pub created_at: DateTime<Utc>,
    pub started_at: Option<DateTime<Utc>>,
    pub build_started_at: Option<DateTime<Utc>>,
    pub build_finished_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
}

#[derive(FromRow, Serialize, ToSchema, Clone, Debug)]
pub struct EnvironmentEvent {
    pub id: i64,
    pub kind: String,
    pub from_status: Option<String>,
    pub to_status: Option<String>,
    pub message: String,
    pub correlation_id: Option<Uuid>,
    pub created_at: DateTime<Utc>,
}

/// Fetch one row of a table by id, as `fetch!(db, Project, "projects", id)`.
#[macro_export]
macro_rules! fetch {
    ($db:expr, $ty:ty, $table:literal, $id:expr) => {
        sqlx::query_as::<_, $ty>(concat!("select * from ", $table, " where id = $1")).bind($id).fetch_optional($db)
    };
}

/// Never put secret values in `metadata`.
pub async fn audit(
    db: &mut PgConnection,
    organization: Uuid,
    actor: &str,
    action: &str,
    resource: (&str, impl ToString),
    metadata: Value,
) -> sqlx::Result<()> {
    sqlx::query(
        "insert into audit_logs (organization_id, actor, action, resource_type, resource_id, metadata)
         values ($1, $2, $3, $4, $5, $6)",
    )
    .bind(organization)
    .bind(actor)
    .bind(action)
    .bind(resource.0)
    .bind(resource.1.to_string())
    .bind(metadata)
    .execute(db)
    .await?;
    Ok(())
}

/// Records something about how a person signs in, in every organization they belong to.
pub async fn audit_person(db: &PgPool, user: Uuid, action: &str, metadata: Value) -> sqlx::Result<()> {
    sqlx::query(
        "insert into audit_logs (organization_id, actor, action, resource_type, resource_id, metadata)
         select m.organization_id, 'user:' || u.email, $2, 'user', u.id::text, $3
         from organization_members m join users u on u.id = m.user_id where u.id = $1",
    )
    .bind(user)
    .bind(action)
    .bind(metadata)
    .execute(db)
    .await?;
    Ok(())
}
