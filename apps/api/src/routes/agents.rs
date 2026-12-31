//! Clusters behind an agent: registration, pairing, the agent's own
//! connection, verification and project assignment. Nothing here creates or deletes infrastructure.
use crate::{App, error::Result, extract::Caller};
use axum::{
    Json, Router,
    extract::{
        ConnectInfo, Path, Query, State,
        ws::{Message, WebSocket, WebSocketUpgrade},
    },
    http::{HeaderMap, StatusCode, header},
    response::Response,
    routing::get,
};
use chrono::{DateTime, Utc};
use veyra_agent_protocol::{FromAgent, Held, Operation, Outcome, Provision, Report, OLDEST_VERSION, ToAgent, VERSION};
use veyra_core::{
    Error,
    crypto::{random_token, sha256_hex},
    naming::{is_hostname, is_slug},
    policy::Quota,
};
use veyra_database::{Cluster, RegistryConnection, audit, fetch};
use veyra_environment::{is_online, renewing};
use veyra_rbac::{self as rbac, Target};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{FromRow, PgConnection, types::Json as Db};
use std::{net::SocketAddr, time::Duration};
use tracing::{info, warn};
use utoipa::ToSchema;
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;

use super::InOrganization;

const TOKEN_HOURS: i32 = 24;

pub fn router() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(list_registries, create_registry))
        .routes(routes!(verify_registry))
        .routes(routes!(change_registry, remove_registry))
        .routes(routes!(register))
        .routes(routes!(new_token))
        .routes(routes!(enroll))
        .routes(routes!(rotate_agent))
        .routes(routes!(health))
        .routes(routes!(verify))
        .routes(routes!(list_assignments, assign))
        .routes(routes!(unassign))
        .routes(routes!(operations))
        .routes(routes!(clean_slot))
        .routes(routes!(add_namespace))
        .routes(routes!(remove_namespace, set_quota))
        .routes(routes!(disconnect))
        .routes(routes!(revoke_agent))
}

/// Outside the request limiter and the JSON body limit: one long-lived upgrade per cluster.
pub fn connection() -> Router<App> {
    Router::new().route("/agent/connect", get(connect))
}

/// Checks a permission for work on shared clusters, which may also demand a second factor.
fn admin(app: &App, caller: &Caller, organization: Uuid, permission: &str) -> Result<()> {
    super::cluster_admin(app, caller, organization, permission)
}

#[utoipa::path(get, path = "/registries", params(InOrganization), responses((status = 200, body = Vec<RegistryConnection>)))]
async fn list_registries(State(app): State<App>, caller: Caller, Query(q): Query<InOrganization>) -> Result<Json<Vec<RegistryConnection>>> {
    caller.require(rbac::CLUSTER_READ, &Target::organization(q.organization_id))?;
    let rows = sqlx::query_as("select * from registry_connections where organization_id = $1 order by created_at").bind(q.organization_id);
    Ok(Json(rows.fetch_all(app.db()).await?))
}

#[derive(Deserialize, ToSchema)]
struct NewRegistry {
    organization_id: Uuid,
    /// Created by the platform team, for example with Terraform. Veyra never changes it.
    role_arn: String,
    region: String,
    /// Repositories images may come from.
    repositories: Vec<String>,
}

fn check_region(r: &str) -> Result<()> {
    let ok = (9..=20).contains(&r.len()) && r.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    if ok { Ok(()) } else { Err(Error::invalid("invalid AWS region").into()) }
}

fn check_repositories(all: &[String]) -> Result<()> {
    let plain = |r: &String| !r.is_empty() && r.len() <= 256 && r.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || b"._-/".contains(&c));
    let ok = !all.is_empty() && all.iter().all(plain);
    if ok { Ok(()) } else { Err(Error::invalid("list at least one ECR repository by name").into()) }
}

/// Saves an ECR role and returns the External ID its trust policy must require.
#[utoipa::path(post, path = "/registries/ecr", responses((status = 201, body = RegistryConnection)))]
async fn create_registry(State(app): State<App>, caller: Caller, Json(b): Json<NewRegistry>) -> Result<(StatusCode, Json<RegistryConnection>)> {
    admin(&app, &caller, b.organization_id, rbac::REGISTRY_VERIFY)?;
    check_region(&b.region)?;
    let account = veyra_registry::role_account(&b.role_arn).ok_or_else(|| Error::invalid("invalid IAM role ARN"))?;
    check_repositories(&b.repositories)?;
    let mut tx = app.db().begin().await?;
    let r: RegistryConnection = sqlx::query_as(
        "insert into registry_connections (organization_id, role_arn, account_id, region, external_id, repositories)
         values ($1, $2, $3, $4, $5, $6) returning *",
    )
    .bind(b.organization_id)
    .bind(&b.role_arn)
    .bind(account)
    .bind(&b.region)
    .bind(random_token("veyra-"))
    .bind(&b.repositories)
    .fetch_one(&mut *tx)
    .await?;
    audit(&mut tx, b.organization_id, &caller.name, "registry.create", ("registry", r.id), json!({"name": b.role_arn, "repositories": b.repositories})).await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(r)))
}

#[derive(Deserialize, ToSchema)]
struct VerifyRegistry {
    registry_id: Uuid,
}

/// Queues a test of the role: that it can be assumed, reads each repository, and cannot touch EKS.
#[utoipa::path(post, path = "/registries/ecr/verify", responses((status = 202)))]
async fn verify_registry(State(app): State<App>, caller: Caller, Json(b): Json<VerifyRegistry>) -> Result<StatusCode> {
    let r = registry(&app, b.registry_id).await?;
    admin(&app, &caller, r.organization_id, rbac::REGISTRY_VERIFY)?;
    let mut tx = app.db().begin().await?;
    sqlx::query("update registry_connections set status = 'pending' where id = $1").bind(r.id).execute(&mut *tx).await?;
    veyra_queue::enqueue(&mut tx, "verify_registry", &format!("registry:{}", r.id), json!({"registry": r.id}), caller.request_id, veyra_core::telemetry::inject()).await?;
    audit(&mut tx, r.organization_id, &caller.name, "registry.verify", ("registry", r.id), json!({"name": r.role_arn})).await?;
    tx.commit().await?;
    Ok(StatusCode::ACCEPTED)
}

async fn registry(app: &App, id: Uuid) -> Result<RegistryConnection> {
    Ok(fetch!(app.db(), RegistryConnection, "registry_connections", id).await?.ok_or(Error::NotFound("resource"))?)
}

#[derive(Deserialize, ToSchema)]
struct Repositories {
    repositories: Vec<String>,
}

/// Replaces the list of repositories. Deployments go on meanwhile; the role decides what can be read.
#[utoipa::path(patch, path = "/registries/{id}", responses((status = 200, body = RegistryConnection)))]
async fn change_registry(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>, Json(b): Json<Repositories>) -> Result<Json<RegistryConnection>> {
    let r = registry(&app, id).await?;
    admin(&app, &caller, r.organization_id, rbac::REGISTRY_VERIFY)?;
    check_repositories(&b.repositories)?;
    let mut tx = app.db().begin().await?;
    let r = sqlx::query_as("update registry_connections set repositories = $2 where id = $1 returning *").bind(id).bind(&b.repositories).fetch_one(&mut *tx).await?;
    let RegistryConnection { organization_id, role_arn, .. } = &r;
    audit(&mut tx, *organization_id, &caller.name, "registry.update", ("registry", id), json!({"name": role_arn, "repositories": b.repositories})).await?;
    tx.commit().await?;
    Ok(Json(r))
}

/// Forgets a role no cluster uses. The role itself stays.
#[utoipa::path(delete, path = "/registries/{id}", responses((status = 204)))]
async fn remove_registry(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>) -> Result<StatusCode> {
    let r = registry(&app, id).await?;
    admin(&app, &caller, r.organization_id, rbac::REGISTRY_VERIFY)?;
    let mut tx = app.db().begin().await?;
    sqlx::query("update clusters set registry_id = null where registry_id = $1 and deleted_at is not null").bind(id).execute(&mut *tx).await?;
    sqlx::query("delete from registry_connections where id = $1").bind(id).execute(&mut *tx).await?;
    audit(&mut tx, r.organization_id, &caller.name, "registry.delete", ("registry", id), json!({"name": r.role_arn})).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize, ToSchema)]
struct Register {
    organization_id: Uuid,
    /// Name of the existing EKS cluster.
    name: String,
    region: String,
    registry_id: Uuid,
    /// Reserved for this cluster. Must be delegated separately from anything else.
    preview_domain: String,
}

#[derive(Serialize, ToSchema)]
struct Registered {
    cluster: Cluster,
    /// Shown once; absent when an `Idempotency-Key` repeats an earlier registration.
    enrollment_token: Option<String>,
}

/// Records an existing cluster and issues the token its agent enrolls with. Touches nothing in AWS.
#[utoipa::path(post, path = "/clusters/register", responses((status = 201, body = Registered)))]
async fn register(State(app): State<App>, caller: Caller, headers: HeaderMap, Json(b): Json<Register>) -> Result<(StatusCode, Json<Registered>)> {
    admin(&app, &caller, b.organization_id, rbac::CLUSTER_REGISTER)?;
    check_region(&b.region)?;
    let named = !b.name.is_empty() && b.name.len() <= 100 && b.name.bytes().all(|c| c.is_ascii_alphanumeric() || b"-_".contains(&c));
    if !named {
        return Err(Error::invalid("use the EKS cluster's own name").into());
    }
    if !is_hostname(&b.preview_domain) || !b.preview_domain.contains('.') {
        return Err(Error::invalid("invalid preview_domain, leave out https:// and the wildcard").into());
    }
    let r = registry(&app, b.registry_id).await?;
    if r.organization_id != b.organization_id {
        return Err(Error::NotFound("registry").into());
    }
    if r.status != "verified" {
        return Err(Error::conflict("verify the registry connection first").into());
    }
    // Handled here rather than by the general middleware, which would keep the token.
    let key = headers.get("idempotency-key").and_then(|v| v.to_str().ok());
    if let Some(key) = key {
        let known: Option<Cluster> = sqlx::query_as("select * from clusters where organization_id = $1 and registration_key = $2")
            .bind(b.organization_id)
            .bind(key)
            .fetch_optional(app.db())
            .await?;
        if let Some(cluster) = known {
            if cluster.name != b.name || cluster.preview_domain != b.preview_domain {
                return Err(Error::conflict("Idempotency-Key was used for a different cluster").into());
            }
            return Ok((StatusCode::OK, Json(Registered { cluster, enrollment_token: None })));
        }
    }
    let mut tx = app.db().begin().await?;
    let cluster: Cluster = sqlx::query_as(
        "insert into clusters (organization_id, name, mode, region, registry_id, registration_key, preview_domain, status,
             api_server, ca_certificate, token_encrypted, ingress_class, ingress_namespace)
         values ($1, $2, 'agent', $3, $4, $5, $6, 'registered', '', '', '', '', '') returning *",
    )
    .bind(b.organization_id)
    .bind(&b.name)
    .bind(&b.region)
    .bind(b.registry_id)
    .bind(key)
    .bind(&b.preview_domain)
    .fetch_one(&mut *tx)
    .await?;
    let token = issue(&mut tx, cluster.id).await?;
    audit(&mut tx, b.organization_id, &caller.name, "cluster.register", ("cluster", cluster.id),
        json!({"name": b.name, "region": b.region, "preview_domain": b.preview_domain})).await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(Registered { cluster, enrollment_token: Some(token) })))
}

/// A new enrollment token. Every earlier unused one stops working.
async fn issue(db: &mut PgConnection, cluster: Uuid) -> Result<String> {
    let token = random_token("veye_");
    sqlx::query("delete from enrollment_tokens where cluster_id = $1").bind(cluster).execute(&mut *db).await?;
    sqlx::query("insert into enrollment_tokens (token_hash, cluster_id, expires_at) values ($1, $2, now() + make_interval(hours => $3))")
        .bind(sha256_hex(&token))
        .bind(cluster)
        .bind(TOKEN_HOURS)
        .execute(db)
        .await?;
    Ok(token)
}

async fn agent_cluster(app: &App, id: Uuid) -> Result<Cluster> {
    let c = fetch!(app.db(), Cluster, "clusters", id).await?.filter(|c| c.deleted_at.is_none() && c.mode == "agent");
    Ok(c.ok_or(Error::NotFound("resource"))?)
}

#[derive(Serialize, ToSchema)]
struct Token {
    enrollment_token: String,
    expires_at: DateTime<Utc>,
}

/// Replaces the enrollment token, for one that expired or for pairing an agent that lost its identity.
#[utoipa::path(post, path = "/clusters/{id}/enrollment-tokens", responses((status = 201, body = Token)))]
async fn new_token(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>) -> Result<(StatusCode, Json<Token>)> {
    let c = agent_cluster(&app, id).await?;
    admin(&app, &caller, c.organization_id, rbac::CLUSTER_PAIR)?;
    let mut tx = app.db().begin().await?;
    sqlx::query("select id from clusters where id = $1 for update").bind(id).execute(&mut *tx).await?;
    let enrollment_token = issue(&mut tx, id).await?;
    audit(&mut tx, c.organization_id, &caller.name, "cluster.pair", ("cluster", id), json!({"name": c.name})).await?;
    tx.commit().await?;
    let expires_at = Utc::now() + chrono::Duration::hours(TOKEN_HOURS.into());
    Ok((StatusCode::CREATED, Json(Token { enrollment_token, expires_at })))
}

#[derive(Deserialize, ToSchema)]
struct RotateAgent {
    cluster_id: Uuid,
    credential: String,
}

/// Replaces the live credential; a retry with the already-installed replacement is harmless.
#[utoipa::path(post, path = "/agent/rotate", responses((status = 204)))]
async fn rotate_agent(State(app): State<App>, headers: HeaderMap, Json(b): Json<RotateAgent>) -> Result<StatusCode> {
    let current = headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()?.strip_prefix("Bearer ")).ok_or(Error::Unauthorized)?;
    if b.credential.len() < 40 || b.credential.len() > 200 {
        return Err(Error::invalid("credential is too short").into());
    }
    let old_hash = sha256_hex(current);
    let new_hash = sha256_hex(&b.credential);
    if old_hash == new_hash {
        return Err(Error::invalid("replacement credential must differ").into());
    }
    let mut tx = app.db().begin().await?;
    sqlx::query("select id from clusters where id = $1 for update").bind(b.cluster_id).execute(&mut *tx).await?;
    let changed = sqlx::query(
        "update agent_identities set credential_hash = $3, created_at = now(), connection_id = null
         where cluster_id = $1 and credential_hash = $2
           and exists (select 1 from clusters c where c.id = $1 and c.deleted_at is null)",
    )
    .bind(b.cluster_id).bind(&old_hash).bind(&new_hash).execute(&mut *tx).await?;
    if changed.rows_affected() == 0 {
        let retry: bool = sqlx::query_scalar(
            "select exists (select 1 from agent_identities i join clusters c on c.id = i.cluster_id
             where i.cluster_id = $1 and i.credential_hash = $2 and c.deleted_at is null)",
        ).bind(b.cluster_id).bind(&new_hash).fetch_one(&mut *tx).await?;
        if !retry {
            return Err(Error::Unauthorized.into());
        }
    } else {
        let (organization, name): (Uuid, String) = sqlx::query_as("select organization_id, name from clusters where id = $1")
            .bind(b.cluster_id).fetch_one(&mut *tx).await?;
        // A retry of the old enrollment must never restore the retired credential.
        sqlx::query("delete from enrollment_tokens where cluster_id = $1 and used_at is not null")
            .bind(b.cluster_id).execute(&mut *tx).await?;
        audit(&mut tx, organization, "agent", "cluster.rotate", ("cluster", b.cluster_id), json!({"name": name})).await?;
    }
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize, ToSchema)]
struct Enroll {
    cluster_id: Uuid,
    token: String,
    /// Generated by the agent, which alone keeps it.
    credential: String,
}

/// An agent trades its one-time token for a lasting identity. Repeating it with the same
/// credential is harmless, so a lost answer does not strand the agent.
#[utoipa::path(post, path = "/agent/enroll", responses((status = 204)))]
async fn enroll(State(app): State<App>, ConnectInfo(peer): ConnectInfo<SocketAddr>, headers: HeaderMap, Json(b): Json<Enroll>) -> Result<StatusCode> {
    if crate::middleware::client(&headers, Some(peer.ip()), app.trust_proxy).is_some_and(|ip| !app.attempts().admit(ip)) {
        return Err(Error::forbidden("too many attempts, wait a minute").into());
    }
    if b.credential.len() < 40 || b.credential.len() > 200 {
        return Err(Error::invalid("credential is too short").into());
    }
    let credential = sha256_hex(&b.credential);
    let mut tx = app.db().begin().await?;
    let active: Option<Uuid> = sqlx::query_scalar("select id from clusters where id = $1 and deleted_at is null and draining_at is null for update")
        .bind(b.cluster_id).fetch_optional(&mut *tx).await?;
    if active.is_none() {
        return Err(Error::forbidden("the enrollment token is not valid for this cluster").into());
    }
    let used = sqlx::query(
        "update enrollment_tokens t set used_at = coalesce(used_at, now()), used_by_hash = $3 from clusters c
         where t.token_hash = $1 and t.cluster_id = $2 and c.id = t.cluster_id and c.deleted_at is null and c.draining_at is null
           and t.expires_at > now() and (t.used_at is null or t.used_by_hash = $3)",
    )
    .bind(sha256_hex(&b.token))
    .bind(b.cluster_id)
    .bind(&credential)
    .execute(&mut *tx)
    .await?;
    if used.rows_affected() != 1 {
        // One answer for expired, used, revoked and foreign tokens.
        return Err(Error::forbidden("the enrollment token is not valid for this cluster").into());
    }
    sqlx::query(
        "insert into agent_identities (credential_hash, cluster_id) values ($1, $2)
         on conflict (cluster_id) do update set credential_hash = excluded.credential_hash, created_at = now(), connection_id = null
             where agent_identities.credential_hash <> excluded.credential_hash",
    )
    .bind(&credential)
    .bind(b.cluster_id)
    .execute(&mut *tx)
    .await?;
    let (organization, name): (Uuid, String) =
        sqlx::query_as("select organization_id, name from clusters where id = $1").bind(b.cluster_id).fetch_one(&mut *tx).await?;
    audit(&mut tx, organization, "agent", "cluster.enroll", ("cluster", b.cluster_id), json!({"name": name})).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

/// The agent's outbound connection.
async fn connect(State(app): State<App>, headers: HeaderMap, ws: WebSocketUpgrade) -> Result<Response> {
    let credential = headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()?.strip_prefix("Bearer ")).ok_or(Error::Unauthorized)?;
    let credential_hash = sha256_hex(credential);
    let cluster: Option<Uuid> = sqlx::query_scalar(
        "select c.id from agent_identities i join clusters c on c.id = i.cluster_id where i.credential_hash = $1 and c.deleted_at is null",
    )
    .bind(&credential_hash)
    .fetch_optional(app.db())
    .await?;
    let cluster = cluster.ok_or(Error::Unauthorized)?;
    Ok(ws.max_message_size(2 << 20).on_upgrade(move |socket| async move {
        let connection = Uuid::new_v4();
        match serve(&app, socket, cluster, connection, credential_hash).await {
            Ok(why) => info!(%cluster, "agent connection closed: {why}"),
            Err(e) => warn!(%cluster, "agent connection failed: {e:#}"),
        }
    }))
}

async fn current(app: &App, cluster: Uuid, connection: Uuid) -> anyhow::Result<bool> {
    Ok(sqlx::query_scalar(
        "select exists (select 1 from agent_identities i join clusters c on c.id = i.cluster_id
         where i.cluster_id = $1 and i.connection_id = $2 and c.deleted_at is null)",
    ).bind(cluster).bind(connection).fetch_one(app.db()).await?)
}

async fn send(socket: &mut WebSocket, m: &ToAgent) -> anyhow::Result<()> {
    Ok(socket.send(Message::Text(serde_json::to_string(m)?.into())).await?)
}

async fn serve(app: &App, mut socket: WebSocket, cluster: Uuid, connection: Uuid, credential_hash: String) -> anyhow::Result<&'static str> {
    let first = tokio::time::timeout(Duration::from_secs(15), socket.recv()).await?;
    let Some(Ok(Message::Text(text))) = first else { return Ok("no hello") };
    let FromAgent::Hello { protocol, agent_version, report } = serde_json::from_str(&text)? else { return Ok("no hello") };
    if !(OLDEST_VERSION..=VERSION).contains(&protocol) {
        return Ok("unsupported protocol version");
    }
    if report.cluster_id != cluster {
        return Ok("the agent is configured for another cluster");
    }
    let mut tx = app.db().begin().await?;
    sqlx::query("select id from clusters where id = $1 for update").bind(cluster).execute(&mut *tx).await?;
    let bound = sqlx::query("update agent_identities set connection_id = $2 where cluster_id = $1 and credential_hash = $3")
        .bind(cluster).bind(connection).bind(&credential_hash).execute(&mut *tx).await?;
    if bound.rows_affected() == 0 {
        return Ok("revoked or replaced before hello");
    }
    sqlx::query("update clusters set agent_version = $2 where id = $1").bind(cluster).bind(agent_version).execute(&mut *tx).await?;
    // Whatever drifted while the agent was away is looked at now.
    veyra_queue::enqueue(&mut tx, "reconcile", &format!("cluster:{cluster}"), json!({"cluster": cluster}), Uuid::new_v4(), Default::default()).await?;
    tx.commit().await?;
    heard(app, cluster, connection, &report).await?;
    send(&mut socket, &ToAgent::Alive { time: Utc::now() }).await?;
    info!(%cluster, "agent connected");

    let mut tick = tokio::time::interval(Duration::from_millis(500));
    let mut last = tokio::time::Instant::now();
    loop {
        tokio::select! {
            m = socket.recv() => {
                if !current(app, cluster, connection).await? {
                    return Ok("revoked or replaced");
                }
                let text = match m {
                    Some(Ok(Message::Text(t))) => t,
                    Some(Ok(Message::Close(_))) | None => return Ok("closed by the agent"),
                    Some(Ok(_)) => continue,
                    Some(Err(e)) => return Err(e.into()),
                };
                match serde_json::from_str(&text)? {
                    FromAgent::Hello { .. } => return Ok("unexpected hello"),
                    FromAgent::Heartbeat { report } => {
                        if report.cluster_id != cluster { return Ok("the agent changed its cluster"); }
                        last = tokio::time::Instant::now();
                        heard(app, cluster, connection, &report).await?;
                        send(&mut socket, &ToAgent::Alive { time: Utc::now() }).await?;
                    }
                    FromAgent::Ack { operation_id } => {
                        sqlx::query("update agent_operations set status = 'acknowledged' where id = $1 and cluster_id = $2 and status = 'sent'")
                            .bind(operation_id).bind(cluster).execute(app.db()).await?;
                    }
                    FromAgent::Progress { operation_id, steps } => {
                        sqlx::query("update agent_operations set progress = $3 where id = $1 and cluster_id = $2 and status in ('sent', 'acknowledged')")
                            .bind(operation_id).bind(cluster).bind(Db(&steps)).execute(app.db()).await?;
                        done_once(app, cluster, operation_id).await?;
                    }
                    FromAgent::Result { operation_id, outcome } => settle(app, cluster, operation_id, &outcome).await?,
                }
            }
            _ = tick.tick() => {
                if last.elapsed().as_secs() as i64 > veyra_agent_protocol::OFFLINE_SECS {
                    return Ok("heartbeats stopped");
                }
                if !deliver(app, &mut socket, cluster, connection, protocol).await? {
                    return Ok("replaced by a newer connection, or revoked");
                }
            }
        }
    }
}

async fn settle(app: &App, cluster: Uuid, id: Uuid, outcome: &Outcome) -> anyhow::Result<()> {
    sqlx::query(
        "update agent_operations set status = 'done', outcome = $3, finished_at = now()
         where id = $1 and cluster_id = $2 and status in ('sent', 'acknowledged')",
    )
    .bind(id)
    .bind(cluster)
    .bind(Db(outcome))
    .execute(app.db())
    .await?;
    done_once(app, cluster, id).await
}

/// Remembers which jobs that run once have done so. Progress may get lost, but a deployment that
/// ended well also ran every job whose failure would have stopped it.
async fn done_once(app: &App, cluster: Uuid, operation: Uuid) -> anyhow::Result<()> {
    sqlx::query(
        "with ran as (
             select o.environment_id, s ->> 'name' as job from agent_operations o cross join jsonb_array_elements(o.payload -> 'plan' -> 'spec' -> 'services') s
             where o.id = $1 and o.cluster_id = $2 and (s ->> 'once')::boolean and (
                 o.progress @> jsonb_build_array(jsonb_build_object('service', s ->> 'name', 'status', 'succeeded'))
                 or o.outcome ->> 'outcome' = 'done' and (o.action = 'run_job' and o.payload ->> 'job' = s ->> 'name'
                     or o.action = 'apply' and s ->> 'on_failure' is distinct from 'continue')))
         update namespace_leases l set jobs_done = array(select unnest(l.jobs_done) union select job from ran)
         where l.released_at is null and l.environment_id in (select environment_id from ran) and not l.jobs_done @> array(select job from ran)",
    )
    .bind(operation)
    .bind(cluster)
    .execute(app.db())
    .await?;
    Ok(())
}

/// Stores what the agent reports. A changed configuration takes the cluster out of service until verified again.
async fn heard(app: &App, cluster: Uuid, connection: Uuid, r: &Report) -> anyhow::Result<()> {
    let mut tx = app.db().begin().await?;
    // Serialize the report with revocation, including a hello already in flight.
    sqlx::query("select id from clusters where id = $1 for update").bind(cluster).execute(&mut *tx).await?;
    sqlx::query("select 1 from agent_identities where cluster_id = $1 and connection_id = $2")
        .bind(cluster).bind(connection).fetch_one(&mut *tx).await?;
    sqlx::query(
        "update clusters set last_heartbeat_at = now(), report = $2, kubernetes_version = $3, preview_scheme = $4,
             status_message = case when preview_domain <> $5 then format('the agent is configured for the domain %s', $5::text) end,
             status = case when preview_domain = $5 and verified_fingerprint = $6 then 'deployed' else 'connected' end
         where id = $1",
    )
    .bind(cluster)
    .bind(Db(r))
    .bind(&r.kubernetes_version)
    .bind(if r.scheme == "http" { "http" } else { "https" })
    .bind(&r.domain)
    .bind(&r.fingerprint)
    .execute(&mut *tx)
    .await?;
    let names: Vec<&str> = r.slots.iter().map(|s| s.namespace.as_str()).collect();
    for s in &r.slots {
        sqlx::query(
            "insert into namespace_slots (cluster_id, namespace, uid, usable, problem, requests_cpu, requests_memory, limits_cpu, limits_memory) values ($1, $2, $3, $4::text is null, $4, $5, $6, $7, $8)
             on conflict (cluster_id, namespace) do update set uid = excluded.uid, usable = excluded.usable, requests_cpu = excluded.requests_cpu,
                 requests_memory = excluded.requests_memory, limits_cpu = excluded.limits_cpu, limits_memory = excluded.limits_memory,
                 problem = case when namespace_slots.quarantined_at is null then excluded.problem else namespace_slots.problem end",
        )
        .bind(cluster)
        .bind(&s.namespace)
        .bind(&s.uid)
        .bind(&s.problem)
        .bind(s.quota.as_ref().and_then(|q| q.requests_cpu).map(|v| v.0))
        .bind(s.quota.as_ref().and_then(|q| q.requests_memory).map(|v| v.0))
        .bind(s.quota.as_ref().and_then(|q| q.limits_cpu).map(|v| v.0))
        .bind(s.quota.as_ref().and_then(|q| q.limits_memory).map(|v| v.0))
        .execute(&mut *tx)
        .await?;
    }
    sqlx::query("update namespace_slots set usable = false, problem = 'no longer in the agent''s pool' where cluster_id = $1 and namespace <> all($2)")
        .bind(cluster)
        .bind(names)
        .execute(&mut *tx)
        .await?;
    if let Some(held) = &r.held {
        recall(&mut tx, cluster, r, held).await?;
    }
    Ok(tx.commit().await?)
}

/// Learns from the agent what the database no longer knows, as after restoring a backup. In a database that was
/// never set back this changes nothing: it always knows a change before the agent does, and forgets a lease after it.
async fn recall(tx: &mut PgConnection, cluster: Uuid, r: &Report, held: &[Held]) -> anyhow::Result<()> {
    let known = held.iter().map(|h| (h.environment, h.generation)).collect::<(Vec<_>, Vec<_>)>();
    let behind: Vec<Uuid> = sqlx::query_scalar(
        "update environments e set generation = h.generation, expires_at = greatest(e.expires_at, h.expires_at)
         from unnest($2::uuid[], $3::bigint[], $4::timestamptz[]) h (id, generation, expires_at)
         where e.id = h.id and e.cluster_id = $1 and e.generation < h.generation returning e.id",
    )
    .bind(cluster)
    .bind(&known.0)
    .bind(&known.1)
    .bind(held.iter().map(|h| h.expires_at).collect::<Vec<_>>())
    .fetch_all(&mut *tx)
    .await?;
    if !behind.is_empty() {
        warn!(%cluster, environments = behind.len(), "the agent is ahead of the database, which was probably restored from a backup; caught up");
    }
    let live: Vec<&Held> = held.iter().filter(|h| !h.gone).collect();
    let ids: Vec<Uuid> = live.iter().map(|h| h.environment).collect();
    // Set aside for a person to decide about: it can hold somebody's data.
    sqlx::query(
        "update namespace_slots s set held_by = h.id, held_generation = h.generation, quarantined_at = coalesce(s.quarantined_at, now()),
             problem = 'holds an environment that Veyra does not know, probably made after the backup it was restored from; cleaning deletes it with its data'
         from unnest($2::uuid[], $3::bigint[], $4::text[]) h (id, generation, namespace)
         where s.cluster_id = $1 and s.namespace = h.namespace and (s.quarantined_at is null or s.held_by is not null)
           and not exists (select 1 from namespace_leases l where l.cluster_id = $1 and l.namespace = h.namespace and l.environment_id = h.id and l.released_at is null)",
    )
    .bind(cluster)
    .bind(&ids)
    .bind(live.iter().map(|h| h.generation).collect::<Vec<_>>())
    .bind(live.iter().map(|h| h.namespace.as_str()).collect::<Vec<_>>())
    .execute(&mut *tx)
    .await?;
    // Ended by the agent in the meantime.
    sqlx::query("update namespace_slots set held_by = null, quarantined_at = null, problem = null where cluster_id = $1 and held_by <> all($2)")
        .bind(cluster)
        .bind(&ids)
        .execute(&mut *tx)
        .await?;
    // Otherwise the next namespace someone adds would have the cluster remove these.
    sqlx::query(
        "insert into cluster_namespaces (cluster_id, namespace, ready_at, created_by, quota) select $1, n, now(), 'agent', q from unnest($2::text[], $3::jsonb[]) x (n, q) on conflict do nothing",
    )
    .bind(cluster)
    .bind(r.slots.iter().filter(|s| s.made).map(|s| s.namespace.as_str()).collect::<Vec<_>>())
    .bind(r.slots.iter().filter(|s| s.made).map(|s| s.asked.as_ref().map(Db)).collect::<Vec<_>>())
    .execute(&mut *tx)
    .await?;
    Ok(())
}

#[derive(FromRow)]
struct Pending {
    id: Uuid,
    organization_id: Uuid,
    environment_id: Uuid,
    generation: i64,
    payload: Value,
    created_at: DateTime<Utc>,
    deadline: DateTime<Utc>,
}

/// Sends whatever this connection has not carried yet, which after a reconnect includes unfinished
/// work. False once the connection is no longer the cluster's.
async fn deliver(app: &App, socket: &mut WebSocket, cluster: Uuid, connection: Uuid, protocol: u32) -> anyhow::Result<bool> {
    if !current(app, cluster, connection).await? {
        return Ok(false);
    }
    let due: Vec<Pending> = sqlx::query_as(
        "update agent_operations o set sent_to = $2, status = case when o.status = 'pending' then 'sent' else o.status end
         from clusters c where c.id = o.cluster_id and o.id in (
             select id from agent_operations where cluster_id = $1 and status in ('pending', 'sent', 'acknowledged')
                 and deadline > now() and sent_to is distinct from $2 order by created_at limit 20)
         returning o.*, c.organization_id",
    )
    .bind(cluster)
    .bind(connection)
    .fetch_all(app.db())
    .await?;
    for o in due {
        let action = match app.engine.assemble(o.environment_id, o.payload).await {
            Ok(a) => a,
            Err(e) => {
                warn!(operation = %o.id, "cannot assemble: {e:#}");
                settle(app, cluster, o.id, &Outcome::Rejected { reason: "the operation could not be prepared".into() }).await?;
                continue;
            }
        };
        if action.since() > protocol {
            settle(app, cluster, o.id, &Outcome::Rejected { reason: "this needs a newer agent; update the veyra-agent chart".into() }).await?;
            continue;
        }
        let operation = Operation {
            operation_id: o.id,
            organization_id: o.organization_id,
            cluster_id: cluster,
            environment_id: o.environment_id,
            generation: o.generation,
            issued_at: o.created_at,
            deadline: o.deadline,
            action,
        };
        if !current(app, cluster, connection).await? {
            return Ok(false);
        }
        send(socket, &ToAgent::Operation(Box::new(operation))).await?;
    }
    Ok(true)
}

#[derive(FromRow, Serialize, ToSchema)]
struct SlotView {
    namespace: String,
    usable: bool,
    problem: Option<String>,
    quarantined_at: Option<DateTime<Utc>>,
    /// It holds an environment that Veyra does not know. Cleaning deletes that.
    stranger: bool,
    environment_id: Option<Uuid>,
    environment_name: Option<String>,
    leased_at: Option<DateTime<Utc>>,
    /// Asked for in Veyra, and so removable here. The others come with the agent's installation.
    managed: bool,
    /// Whether the cluster has yet to make it.
    adding: bool,
    removing: bool,
    /// In thousandths of a CPU and in bytes. Absent if the agent does not say.
    quota: Option<Value>,
    /// Its quota was set here, and differs from the installed ones.
    own_quota: bool,
    /// Another quota was asked for, and the cluster does not have it yet.
    changing: bool,
}

#[derive(Serialize, ToSchema)]
struct Health {
    /// Time the persistent agent credential was last enrolled or rotated.
    credential_rotated_at: Option<DateTime<Utc>>,
    /// Age of the persistent agent credential in seconds.
    credential_age_seconds: Option<i64>,
    /// Which namespaces can be made on request, if any.
    provision: Option<Value>,
    online: bool,
    cluster: Cluster,
    slots: Vec<SlotView>,
    /// When the unused enrollment token stops working.
    token_expires_at: Option<DateTime<Utc>>,
    enrolled: bool,
    /// The agent changed and is checked again once two places are free. Environments that have one go on.
    renewing: bool,
}

/// Heartbeat, capabilities, the namespace pool and the last verification.
#[utoipa::path(get, path = "/clusters/{id}/health", responses((status = 200, body = Health)))]
async fn health(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>) -> Result<Json<Health>> {
    let cluster = agent_cluster(&app, id).await?;
    caller.require(rbac::CLUSTER_READ, &Target::organization(cluster.organization_id))?;
    let slots = sqlx::query_as(
        "select p.namespace, coalesce(s.usable, false) as usable, case when n.removing_at is not null or n.quota_changed_at is not null and n.problem is not null or n.ready_at is null and n.namespace is not null then n.problem else s.problem end as problem, s.quarantined_at, s.held_by is not null as stranger, l.environment_id, e.name as environment_name,
             l.created_at as leased_at, n.namespace is not null as managed, n.ready_at is null and n.namespace is not null and n.removing_at is null as adding,
             n.removing_at is not null as removing, n.quota is not null as own_quota, n.quota_changed_at is not null and n.ready_at is not null as changing,
             case when s.limits_cpu is not null then jsonb_build_object('requests_cpu', s.requests_cpu, 'requests_memory', s.requests_memory, 'limits_cpu', s.limits_cpu, 'limits_memory', s.limits_memory) end as quota
         from (select namespace from namespace_slots where cluster_id = $1 union select namespace from cluster_namespaces where cluster_id = $1) p
         left join namespace_slots s on s.cluster_id = $1 and s.namespace = p.namespace
         left join cluster_namespaces n on n.cluster_id = $1 and n.namespace = p.namespace
         left join namespace_leases l on l.cluster_id = $1 and l.namespace = p.namespace and l.released_at is null
         left join environments e on e.id = l.environment_id order by p.namespace",
    )
    .bind(id)
    .fetch_all(app.db())
    .await?;
    let token_expires_at = sqlx::query_scalar("select expires_at from enrollment_tokens where cluster_id = $1 and used_at is null")
        .bind(id)
        .fetch_optional(app.db())
        .await?;
    let credential_rotated_at: Option<DateTime<Utc>> = sqlx::query_scalar("select created_at from agent_identities where cluster_id = $1")
        .bind(id).fetch_optional(app.db()).await?;
    let credential_age_seconds = credential_rotated_at.map(|at| (Utc::now() - at).num_seconds().max(0));
    let enrolled = credential_rotated_at.is_some();
    let provision = cluster.report.as_ref().map(|r| r["provision"].clone()).filter(|p| !p.is_null());
    Ok(Json(Health { credential_rotated_at, credential_age_seconds, provision, online: is_online(&cluster), renewing: renewing(&cluster), cluster, slots, token_expires_at, enrolled }))
}

/// Queues the acceptance checks. The cluster takes deployments once all required ones pass.
#[utoipa::path(post, path = "/clusters/{id}/verify", responses((status = 202)))]
async fn verify(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>) -> Result<StatusCode> {
    let c = agent_cluster(&app, id).await?;
    admin(&app, &caller, c.organization_id, rbac::CLUSTER_CONNECT)?;
    if !is_online(&c) {
        return Err(Error::conflict("the cluster's agent is not connected").into());
    }
    let mut tx = app.db().begin().await?;
    veyra_queue::enqueue(&mut tx, "verify_cluster", &format!("verify:{id}"), json!({"cluster": id}), caller.request_id, veyra_core::telemetry::inject()).await?;
    audit(&mut tx, c.organization_id, &caller.name, "cluster.verify", ("cluster", id), json!({"name": c.name})).await?;
    tx.commit().await?;
    Ok(StatusCode::ACCEPTED)
}

#[derive(FromRow, Serialize, ToSchema)]
struct Assignment {
    project_id: Uuid,
    project_name: String,
    created_at: DateTime<Utc>,
}

#[utoipa::path(get, path = "/clusters/{id}/assignments", responses((status = 200, body = Vec<Assignment>)))]
async fn list_assignments(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>) -> Result<Json<Vec<Assignment>>> {
    let c = agent_cluster(&app, id).await?;
    caller.require(rbac::CLUSTER_READ, &Target::organization(c.organization_id))?;
    let rows = sqlx::query_as(
        "select a.project_id, p.name as project_name, a.created_at from cluster_assignments a join projects p on p.id = a.project_id
         where a.cluster_id = $1 order by p.name",
    );
    Ok(Json(rows.bind(id).fetch_all(app.db()).await?))
}

#[derive(Deserialize, ToSchema)]
struct Assign {
    project_id: Uuid,
}

/// Lets a project use the cluster and makes it the project's target for new environments.
#[utoipa::path(post, path = "/clusters/{id}/assignments", responses((status = 204)))]
async fn assign(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>, Json(b): Json<Assign>) -> Result<StatusCode> {
    let c = agent_cluster(&app, id).await?;
    admin(&app, &caller, c.organization_id, rbac::CLUSTER_ASSIGN)?;
    if c.status != "deployed" || c.draining_at.is_some() {
        return Err(Error::conflict("the cluster has to pass verification first").into());
    }
    let mut tx = app.db().begin().await?;
    let (p, _) = super::project(&mut tx, b.project_id).await?;
    if p.organization_id != c.organization_id {
        return Err(Error::NotFound("project").into());
    }
    sqlx::query("insert into cluster_assignments (organization_id, cluster_id, project_id) values ($1, $2, $3) on conflict do nothing")
        .bind(c.organization_id)
        .bind(id)
        .bind(p.id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("update projects set cluster_id = $2 where id = $1").bind(p.id).bind(id).execute(&mut *tx).await?;
    audit(&mut tx, c.organization_id, &caller.name, "cluster.assign", ("cluster", id), json!({"name": c.name, "project": p.slug})).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Stops new environments of a project here. Running ones stay until they end.
#[utoipa::path(delete, path = "/clusters/{id}/assignments/{project_id}", responses((status = 204)))]
async fn unassign(State(app): State<App>, caller: Caller, Path((id, project)): Path<(Uuid, Uuid)>) -> Result<StatusCode> {
    let c = agent_cluster(&app, id).await?;
    admin(&app, &caller, c.organization_id, rbac::CLUSTER_ASSIGN)?;
    let mut tx = app.db().begin().await?;
    sqlx::query("delete from cluster_assignments where cluster_id = $1 and project_id = $2").bind(id).bind(project).execute(&mut *tx).await?;
    for sql in [
        "update projects set cluster_id = null where cluster_id = $1 and id = $2",
        "update applications set cluster_id = null where cluster_id = $1 and project_id = $2",
    ] {
        sqlx::query(sql).bind(id).bind(project).execute(&mut *tx).await?;
    }
    audit(&mut tx, c.organization_id, &caller.name, "cluster.unassign", ("cluster", id), json!({"name": c.name, "project": project})).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(FromRow, Serialize, ToSchema)]
struct OperationView {
    id: Uuid,
    environment_id: Uuid,
    environment_name: Option<String>,
    generation: i64,
    action: String,
    status: String,
    result: Option<String>,
    reason: Option<String>,
    created_at: DateTime<Utc>,
    finished_at: Option<DateTime<Utc>>,
}

/// The last 100 operations handed to the agent.
#[utoipa::path(get, path = "/clusters/{id}/operations", responses((status = 200, body = Vec<OperationView>)))]
async fn operations(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>) -> Result<Json<Vec<OperationView>>> {
    let c = agent_cluster(&app, id).await?;
    caller.require(rbac::CLUSTER_READ, &Target::organization(c.organization_id))?;
    let rows = sqlx::query_as(
        "select o.*, e.name as environment_name, o.outcome ->> 'outcome' as result, o.outcome ->> 'reason' as reason
         from agent_operations o left join environments e on e.id = o.environment_id
         where o.cluster_id = $1 and o.action not in ('logs', 'status') order by o.created_at desc limit 100",
    );
    Ok(Json(rows.bind(id).fetch_all(app.db()).await?))
}

/// Cleans a quarantined namespace again, and returns it to the pool if that works.
#[utoipa::path(post, path = "/clusters/{id}/slots/{namespace}/clean", responses((status = 202)))]
async fn clean_slot(State(app): State<App>, caller: Caller, Path((id, namespace)): Path<(Uuid, String)>) -> Result<StatusCode> {
    let c = agent_cluster(&app, id).await?;
    admin(&app, &caller, c.organization_id, rbac::CLUSTER_CONNECT)?;
    let mut tx = app.db().begin().await?;
    if sqlx::query_scalar("select exists (select 1 from cluster_namespaces where cluster_id = $1 and namespace = $2 and removing_at is not null)").bind(id).bind(&namespace).fetch_one(&mut *tx).await? {
        return Err(Error::conflict("the namespace is being removed").into());
    }
    let payload = json!({"cluster": id, "namespace": namespace});
    veyra_queue::enqueue(&mut tx, "clean_slot", &format!("slot:{id}:{namespace}"), payload, caller.request_id, veyra_core::telemetry::inject()).await?;
    audit(&mut tx, c.organization_id, &caller.name, "cluster.clean_slot", ("cluster", id), json!({"name": c.name, "namespace": namespace})).await?;
    tx.commit().await?;
    Ok(StatusCode::ACCEPTED)
}

#[derive(Deserialize, ToSchema)]
struct NewNamespace {
    name: String,
    /// The same as the installed ones without it.
    quota: Option<Quota>,
}

async fn enqueue_pool(tx: &mut sqlx::PgConnection, cluster: Uuid, caller: &Caller) -> Result<()> {
    Ok(veyra_queue::enqueue(tx, "pool", &format!("pool:{cluster}"), json!({"cluster": cluster}), caller.request_id, veyra_core::telemetry::inject()).await?)
}

/// Has the cluster make another namespace for previews. Asking again for one that failed tries again.
#[utoipa::path(post, path = "/clusters/{id}/namespaces", responses((status = 202)))]
async fn add_namespace(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>, Json(b): Json<NewNamespace>) -> Result<StatusCode> {
    let c = agent_cluster(&app, id).await?;
    admin(&app, &caller, c.organization_id, rbac::CLUSTER_NAMESPACES)?;
    if c.draining_at.is_some() || !is_online(&c) {
        return Err(Error::conflict("the cluster's agent is not connected").into());
    }
    let rules: Option<Provision> = c.report.as_ref().and_then(|r| serde_json::from_value(r["provision"].clone()).ok());
    let rules = rules.ok_or_else(|| Error::conflict("the agent was installed without provisioner.enabled"))?;
    if b.name.len() > 63 || !is_slug(&b.name) || b.name.strip_prefix(&rules.prefix).is_none_or(str::is_empty) {
        return Err(Error::invalid(format!("a name starts with {} and goes on with lowercase letters, digits and dashes", rules.prefix)).into());
    }
    allowed_quota(&rules, b.quota.as_ref())?;
    let mut tx = app.db().begin().await?;
    // One at a time, or two could both be the last that fits.
    sqlx::query("select 1 from clusters where id = $1 for update").bind(id).execute(&mut *tx).await?;
    let taken: bool = sqlx::query_scalar("select exists (select 1 from namespace_slots s where cluster_id = $1 and namespace = $2 and not exists (select 1 from cluster_namespaces n where n.cluster_id = $1 and n.namespace = $2))")
        .bind(id).bind(&b.name).fetch_one(&mut *tx).await?;
    let others: i64 = sqlx::query_scalar("select count(*) from cluster_namespaces where cluster_id = $1 and namespace <> $2").bind(id).bind(&b.name).fetch_one(&mut *tx).await?;
    if taken {
        return Err(Error::conflict("the cluster has that namespace already").into());
    }
    if others >= rules.max as i64 {
        return Err(Error::conflict(format!("this cluster allows {} namespaces besides the installed ones", rules.max)).into());
    }
    let fine = sqlx::query(
        "insert into cluster_namespaces (cluster_id, namespace, created_by, quota) values ($1, $2, $3, $4)
         on conflict (cluster_id, namespace) do update set problem = null where cluster_namespaces.removing_at is null",
    )
    .bind(id).bind(&b.name).bind(&caller.name).bind(b.quota.as_ref().map(Db)).execute(&mut *tx).await?;
    if fine.rows_affected() == 0 {
        return Err(Error::conflict("the namespace is being removed").into());
    }
    enqueue_pool(&mut tx, id, &caller).await?;
    audit(&mut tx, c.organization_id, &caller.name, "cluster.namespace.add", ("cluster", id), json!({"name": b.name, "cluster": c.name})).await?;
    tx.commit().await?;
    Ok(StatusCode::ACCEPTED)
}

fn allowed_quota(rules: &Provision, quota: Option<&Quota>) -> Result<()> {
    let Some(q) = quota else { return Ok(()) };
    let rules = rules.quota.as_ref().ok_or_else(|| Error::conflict("this needs a newer agent; update the veyra-agent chart"))?;
    Ok(q.within(&rules.max).map_err(Error::invalid)?)
}

#[derive(Deserialize, ToSchema)]
struct NewQuota {
    /// The same as the installed ones without it.
    quota: Option<Quota>,
}

/// Changes what a namespace that was made here allows, also while an environment runs in it. Less than that
/// uses stops nothing that runs, and keeps new pods from starting.
#[utoipa::path(put, path = "/clusters/{id}/namespaces/{namespace}", responses((status = 202)))]
async fn set_quota(State(app): State<App>, caller: Caller, Path((id, namespace)): Path<(Uuid, String)>, Json(b): Json<NewQuota>) -> Result<StatusCode> {
    let c = agent_cluster(&app, id).await?;
    admin(&app, &caller, c.organization_id, rbac::CLUSTER_NAMESPACES)?;
    if c.draining_at.is_some() || !is_online(&c) {
        return Err(Error::conflict("the cluster's agent is not connected").into());
    }
    let rules: Option<Provision> = c.report.as_ref().and_then(|r| serde_json::from_value(r["provision"].clone()).ok());
    allowed_quota(&rules.ok_or_else(|| Error::conflict("the agent was installed without provisioner.enabled"))?, b.quota.as_ref())?;
    let mut tx = app.db().begin().await?;
    let changed = sqlx::query("update cluster_namespaces set quota = $3, quota_changed_at = now(), problem = null where cluster_id = $1 and namespace = $2 and removing_at is null")
        .bind(id).bind(&namespace).bind(b.quota.as_ref().map(Db)).execute(&mut *tx).await?;
    if changed.rows_affected() == 0 {
        return Err(Error::conflict("this namespace comes with the agent's installation, or is being removed").into());
    }
    enqueue_pool(&mut tx, id, &caller).await?;
    audit(&mut tx, c.organization_id, &caller.name, "cluster.namespace.quota", ("cluster", id), json!({"name": namespace, "cluster": c.name, "quota": b.quota})).await?;
    tx.commit().await?;
    Ok(StatusCode::ACCEPTED)
}

/// Deletes a namespace that was made here and that no environment uses.
#[utoipa::path(delete, path = "/clusters/{id}/namespaces/{namespace}", responses((status = 202)))]
async fn remove_namespace(State(app): State<App>, caller: Caller, Path((id, namespace)): Path<(Uuid, String)>) -> Result<StatusCode> {
    let c = agent_cluster(&app, id).await?;
    admin(&app, &caller, c.organization_id, rbac::CLUSTER_NAMESPACES)?;
    let mut tx = app.db().begin().await?;
    // Taking a slot locks it too, so nobody moves in between the look and the mark.
    sqlx::query("select 1 from namespace_slots where cluster_id = $1 and namespace = $2 for update").bind(id).bind(&namespace).execute(&mut *tx).await?;
    let used: bool = sqlx::query_scalar("select exists (select 1 from namespace_leases where cluster_id = $1 and namespace = $2 and released_at is null)")
        .bind(id).bind(&namespace).fetch_one(&mut *tx).await?;
    if used {
        return Err(Error::conflict("an environment uses this namespace; delete that first").into());
    }
    let marked = sqlx::query("update cluster_namespaces set removing_at = coalesce(removing_at, now()), problem = null where cluster_id = $1 and namespace = $2")
        .bind(id).bind(&namespace).execute(&mut *tx).await?;
    if marked.rows_affected() == 0 {
        return Err(Error::conflict("this namespace comes with the agent's installation; remove it there").into());
    }
    sqlx::query("update namespace_slots set quarantined_at = coalesce(quarantined_at, now()), problem = 'being removed' where cluster_id = $1 and namespace = $2")
        .bind(id).bind(&namespace).execute(&mut *tx).await?;
    enqueue_pool(&mut tx, id, &caller).await?;
    audit(&mut tx, c.organization_id, &caller.name, "cluster.namespace.remove", ("cluster", id), json!({"name": namespace, "cluster": c.name})).await?;
    tx.commit().await?;
    Ok(StatusCode::ACCEPTED)
}

#[derive(Serialize, ToSchema)]
struct Disconnect {
    /// Environments still being removed. Call again once there are none.
    remaining: i64,
    disconnected: bool,
}

/// Immediately invalidates the agent credential and any outstanding pairing token; workloads remain.
#[utoipa::path(post, path = "/clusters/{id}/revoke", responses((status = 204)))]
async fn revoke_agent(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>) -> Result<StatusCode> {
    let c = agent_cluster(&app, id).await?;
    admin(&app, &caller, c.organization_id, rbac::CLUSTER_DISCONNECT)?;
    let mut tx = app.db().begin().await?;
    sqlx::query("update clusters set status = 'disconnected', last_heartbeat_at = null, verified_fingerprint = null, verified_at = null,
                 checks = '[]', status_message = 'agent credential revoked' where id = $1")
        .bind(id).execute(&mut *tx).await?;
    sqlx::query("delete from agent_identities where cluster_id = $1").bind(id).execute(&mut *tx).await?;
    sqlx::query("delete from enrollment_tokens where cluster_id = $1").bind(id).execute(&mut *tx).await?;
    audit(&mut tx, c.organization_id, &caller.name, "cluster.revoke", ("cluster", id), json!({"name": c.name})).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Drains the cluster, then revokes its agent. The EKS cluster and everything Veyra did not create stay.
#[utoipa::path(post, path = "/clusters/{id}/disconnect", responses((status = 200, body = Disconnect)))]
async fn disconnect(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>) -> Result<Json<Disconnect>> {
    let c = agent_cluster(&app, id).await?;
    admin(&app, &caller, c.organization_id, rbac::CLUSTER_DISCONNECT)?;
    let mut tx = app.db().begin().await?;
    sqlx::query("update clusters set draining_at = coalesce(draining_at, now()) where id = $1").bind(id).execute(&mut *tx).await?;
    if c.draining_at.is_none() {
        audit(&mut tx, c.organization_id, &caller.name, "cluster.drain", ("cluster", id), json!({"name": c.name})).await?;
    }
    tx.commit().await?;
    let left: Vec<Uuid> =
        sqlx::query_scalar("select id from environments where cluster_id = $1 and deleted_at is null").bind(id).fetch_all(app.db()).await?;
    for env in &left {
        app.engine.delete(*env, "the cluster is being disconnected", &caller.name, caller.request_id).await?;
    }
    if !left.is_empty() {
        return Ok(Json(Disconnect { remaining: left.len() as i64, disconnected: false }));
    }
    let mut tx = app.db().begin().await?;
    for sql in [
        "delete from agent_identities where cluster_id = $1",
        "delete from enrollment_tokens where cluster_id = $1",
        "delete from cluster_assignments where cluster_id = $1",
        "update projects set cluster_id = null where cluster_id = $1",
        "update applications set cluster_id = null where cluster_id = $1",
        "update clusters set deleted_at = now(), status = 'disconnected' where id = $1",
    ] {
        sqlx::query(sql).bind(id).execute(&mut *tx).await?;
    }
    audit(&mut tx, c.organization_id, &caller.name, "cluster.disconnect", ("cluster", id), json!({"name": c.name})).await?;
    tx.commit().await?;
    Ok(Json(Disconnect { remaining: 0, disconnected: true }))
}
