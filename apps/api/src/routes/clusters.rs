use super::{InOrganization, organizations::no_environments};
use crate::{App, error::Result, extract::Caller};
use axum::{
    Json,
    extract::{Path, Query, State},
    http::StatusCode,
};
use veyra_core::{Error, naming::is_hostname};
use veyra_database::{Cluster, audit, fetch};
use veyra_rbac::{self as rbac, Target};
use serde::Deserialize;
use serde_json::json;
use utoipa::ToSchema;
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;

pub fn router() -> OpenApiRouter<App> {
    OpenApiRouter::new().routes(routes!(list, create)).routes(routes!(get, update, remove)).routes(routes!(check))
}

#[utoipa::path(get, path = "/clusters", params(InOrganization), responses((status = 200, body = Vec<Cluster>)))]
async fn list(State(app): State<App>, caller: Caller, Query(q): Query<InOrganization>) -> Result<Json<Vec<Cluster>>> {
    caller.require(rbac::CLUSTER_READ, &Target::organization(q.organization_id))?;
    let rows = sqlx::query_as("select * from clusters where organization_id = $1 and deleted_at is null order by name")
        .bind(q.organization_id)
        .fetch_all(app.db())
        .await?;
    Ok(Json(rows))
}

#[derive(Deserialize, ToSchema)]
struct NewCluster {
    organization_id: Uuid,
    name: String,
    /// `https://` address reachable from the workers.
    api_server: String,
    /// PEM bundle that signs the API server's certificate.
    ca_certificate: String,
    /// Token of the service account from `deploy/kubernetes/cluster-access.yaml`. Never returned.
    token: String,
    #[serde(default = "traefik")]
    ingress_class: String,
    /// Namespace of the ingress controller, the only outside source previews accept traffic from.
    #[serde(default = "kube_system")]
    ingress_namespace: String,
    /// Wildcard DNS for this domain must point at the ingress controller.
    preview_domain: String,
    /// cert-manager ClusterIssuer; without one, previews are plain HTTP.
    tls_cluster_issuer: Option<String>,
    /// Private ranges image builds may reach, for example an internal registry.
    #[serde(default)]
    build_allowed_cidrs: Vec<String>,
}
fn traefik() -> String {
    "traefik".into()
}
fn kube_system() -> String {
    "kube-system".into()
}

fn check_server(url: &str) -> Result<()> {
    if url.starts_with("https://") { Ok(()) } else { Err(Error::invalid("api_server must use https").into()) }
}

fn check_ca(pem: &str) -> Result<()> {
    veyra_kubernetes::pem_certificates(pem).map(drop).map_err(|e| Error::invalid(format!("ca_certificate: {e}")).into())
}

fn check_domain(d: &str) -> Result<()> {
    if is_hostname(d) && d.contains('.') { Ok(()) } else { Err(Error::invalid("invalid preview_domain").into()) }
}

fn check_cidrs(cidrs: &[String]) -> Result<()> {
    let valid = |c: &String| {
        c.split_once('/').is_some_and(|(ip, n)| match ip.parse::<std::net::IpAddr>() {
            Ok(ip) => n.parse::<u8>().is_ok_and(|n| n <= if ip.is_ipv4() { 32 } else { 128 }),
            Err(_) => false,
        })
    };
    if cidrs.iter().all(valid) { Ok(()) } else { Err(Error::invalid("invalid build_allowed_cidrs").into()) }
}

/// Registers a cluster and queues a connectivity check.
#[utoipa::path(post, path = "/clusters", responses((status = 201, body = Cluster)))]
async fn create(State(app): State<App>, caller: Caller, Json(b): Json<NewCluster>) -> Result<(StatusCode, Json<Cluster>)> {
    super::cluster_admin(&app, &caller, b.organization_id, rbac::CLUSTER_MANAGE)?;
    check_server(&b.api_server)?;
    check_ca(&b.ca_certificate)?;
    check_domain(&b.preview_domain)?;
    check_cidrs(&b.build_allowed_cidrs)?;
    let id = Uuid::new_v4();
    let token = app.engine.cipher.seal(&format!("cluster:{id}"), b.token.trim())?;
    let mut tx = app.db().begin().await?;
    let cluster = sqlx::query_as(
        "insert into clusters (id, organization_id, name, api_server, ca_certificate, token_encrypted, ingress_class,
             ingress_namespace, preview_domain, tls_cluster_issuer, build_allowed_cidrs)
         values ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11) returning *",
    )
    .bind(id)
    .bind(b.organization_id)
    .bind(&b.name)
    .bind(&b.api_server)
    .bind(&b.ca_certificate)
    .bind(token)
    .bind(&b.ingress_class)
    .bind(&b.ingress_namespace)
    .bind(&b.preview_domain)
    .bind(&b.tls_cluster_issuer)
    .bind(&b.build_allowed_cidrs)
    .fetch_one(&mut *tx)
    .await?;
    audit(&mut tx, b.organization_id, &caller.name, "cluster.create", ("cluster", id),
        json!({"name": b.name, "api_server": b.api_server})).await?;
    queue_check(&mut tx, id, caller.request_id).await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(cluster)))
}

async fn queue_check(db: &mut sqlx::PgConnection, id: Uuid, correlation: Uuid) -> Result<()> {
    let trace = veyra_core::telemetry::inject();
    veyra_queue::enqueue(db, "reconcile", &format!("cluster:{id}"), json!({"cluster": id}), correlation, trace).await?;
    Ok(())
}

async fn load(app: &App, caller: &Caller, id: Uuid, permission: &str) -> Result<Cluster> {
    let c = fetch!(app.db(), Cluster, "clusters", id).await?.filter(|c| c.deleted_at.is_none());
    let c = c.ok_or(Error::NotFound("resource"))?;
    caller.require(permission, &Target::organization(c.organization_id))?;
    Ok(c)
}

/// Clusters behind an agent have their own endpoints and rules, which these must not go around.
fn direct(c: Cluster) -> Result<Cluster> {
    if c.mode == "direct" { Ok(c) } else { Err(Error::conflict("this cluster is managed through its agent").into()) }
}

#[utoipa::path(get, path = "/clusters/{id}", responses((status = 200, body = Cluster)))]
async fn get(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>) -> Result<Json<Cluster>> {
    Ok(Json(load(&app, &caller, id, rbac::CLUSTER_READ).await?))
}

#[derive(Deserialize, ToSchema)]
struct ClusterPatch {
    name: Option<String>,
    api_server: Option<String>,
    ca_certificate: Option<String>,
    token: Option<String>,
    ingress_class: Option<String>,
    ingress_namespace: Option<String>,
    /// Applies to environments created from now on.
    preview_domain: Option<String>,
    tls_cluster_issuer: Option<String>,
    build_allowed_cidrs: Option<Vec<String>>,
}

#[utoipa::path(patch, path = "/clusters/{id}", responses((status = 200, body = Cluster)))]
async fn update(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>, Json(b): Json<ClusterPatch>) -> Result<Json<Cluster>> {
    let old = direct(load(&app, &caller, id, rbac::CLUSTER_MANAGE).await?)?;
    super::cluster_admin(&app, &caller, old.organization_id, rbac::CLUSTER_MANAGE)?;
    b.api_server.as_deref().map(check_server).transpose()?;
    b.ca_certificate.as_deref().map(check_ca).transpose()?;
    b.preview_domain.as_deref().map(check_domain).transpose()?;
    b.build_allowed_cidrs.as_deref().map(check_cidrs).transpose()?;
    // The stored token must not be sent to a server its owner did not choose.
    if b.token.is_none() && b.api_server.as_ref().is_some_and(|s| *s != old.api_server) {
        return Err(Error::invalid("changing api_server needs a new token").into());
    }
    let token = b.token.as_ref().map(|t| app.engine.cipher.seal(&format!("cluster:{id}"), t.trim())).transpose()?;
    let mut tx = app.db().begin().await?;
    let cluster = sqlx::query_as(
        "update clusters set name = coalesce($2, name), api_server = coalesce($3, api_server),
             ca_certificate = coalesce($4, ca_certificate), token_encrypted = coalesce($5, token_encrypted),
             ingress_class = coalesce($6, ingress_class), ingress_namespace = coalesce($7, ingress_namespace),
             preview_domain = coalesce($8, preview_domain), tls_cluster_issuer = coalesce($9, tls_cluster_issuer),
             build_allowed_cidrs = coalesce($10, build_allowed_cidrs)
         where id = $1 returning *",
    )
    .bind(id)
    .bind(&b.name)
    .bind(&b.api_server)
    .bind(&b.ca_certificate)
    .bind(&token)
    .bind(&b.ingress_class)
    .bind(&b.ingress_namespace)
    .bind(&b.preview_domain)
    .bind(&b.tls_cluster_issuer)
    .bind(&b.build_allowed_cidrs)
    .fetch_one(&mut *tx)
    .await?;
    audit(&mut tx, old.organization_id, &caller.name, "cluster.update", ("cluster", id),
        json!({"name": b.name, "api_server": b.api_server, "token_changed": token.is_some()})).await?;
    queue_check(&mut tx, id, caller.request_id).await?;
    tx.commit().await?;
    Ok(Json(cluster))
}

/// Refused while environments run on it. Forgets the credentials.
#[utoipa::path(delete, path = "/clusters/{id}", responses((status = 204)))]
async fn remove(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>) -> Result<StatusCode> {
    let c = direct(load(&app, &caller, id, rbac::CLUSTER_MANAGE).await?)?;
    super::cluster_admin(&app, &caller, c.organization_id, rbac::CLUSTER_MANAGE)?;
    let mut tx = app.db().begin().await?;
    // Conflicts with the share lock an environment insert takes through its foreign key.
    sqlx::query("select 1 from clusters where id = $1 for update").bind(id).execute(&mut *tx).await?;
    no_environments(&mut tx, "cluster_id", id).await?;
    for sql in [
        "update clusters set deleted_at = now(), token_encrypted = '' where id = $1",
        "update projects set cluster_id = null where cluster_id = $1",
        "update applications set cluster_id = null where cluster_id = $1",
    ] {
        sqlx::query(sql).bind(id).execute(&mut *tx).await?;
    }
    audit(&mut tx, c.organization_id, &caller.name, "cluster.delete", ("cluster", id), json!({"name": c.name})).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Queues a connectivity check and reconciliation now.
#[utoipa::path(post, path = "/clusters/{id}/check", responses((status = 202)))]
async fn check(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>) -> Result<StatusCode> {
    let c = direct(load(&app, &caller, id, rbac::CLUSTER_MANAGE).await?)?;
    super::cluster_admin(&app, &caller, c.organization_id, rbac::CLUSTER_MANAGE)?;
    queue_check(&mut *app.db().acquire().await?, id, caller.request_id).await?;
    Ok(StatusCode::ACCEPTED)
}
