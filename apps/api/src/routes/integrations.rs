//! Connecting the GitHub App, and receiving its webhooks.
use crate::{
    App,
    error::Result,
    extract::{Caller, RequestId, cookie},
};
use axum::{
    Extension, Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, Path, Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{AppendHeaders, IntoResponse, Redirect},
    routing::post,
};
use chrono::{DateTime, Utc};
use veyra_core::{Error, crypto::random_token, telemetry};
use veyra_database::audit;
use veyra_rbac::{self as rbac, Target};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::FromRow;
use utoipa::ToSchema;
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;

const INSTALL: &str = "install";

pub fn router() -> OpenApiRouter<App> {
    OpenApiRouter::new().routes(routes!(list)).routes(routes!(install)).routes(routes!(callback)).routes(routes!(remove))
}

pub fn webhooks() -> Router<App> {
    // GitHub sends payloads of up to 25 MB.
    Router::new().route("/webhooks/github", post(github)).layer(DefaultBodyLimit::max(25 << 20))
}

#[derive(FromRow, Serialize, ToSchema)]
struct Integration {
    id: Uuid,
    organization_id: Uuid,
    provider: String,
    installation_id: i64,
    account: String,
    created_at: DateTime<Utc>,
}

#[utoipa::path(get, path = "/organizations/{id}/integrations", responses((status = 200, body = Vec<Integration>)))]
async fn list(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>) -> Result<Json<Vec<Integration>>> {
    caller.require(rbac::ORG_READ, &Target::organization(id))?;
    let rows = sqlx::query_as("select * from integrations where organization_id = $1 order by account").bind(id);
    Ok(Json(rows.fetch_all(app.db()).await?))
}

/// Sends an administrator to GitHub to install the App.
#[utoipa::path(get, path = "/organizations/{id}/integrations/github/install", responses((status = 303)))]
async fn install(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>) -> Result<impl IntoResponse> {
    caller.require(rbac::ORG_UPDATE, &Target::organization(id))?;
    if !app.engine.github.has_app() {
        return Err(Error::conflict("no GitHub App is configured on this platform").into());
    }
    let state = random_token("");
    let sealed = app.engine.cipher.seal(INSTALL, &format!("{state} {id}"))?;
    Ok((
        AppendHeaders([(header::SET_COOKIE, app.set_cookie(INSTALL, &sealed, 1800))]),
        Redirect::to(&app.engine.github.install_url(&state)?),
    ))
}

#[derive(Deserialize)]
struct Installed {
    installation_id: i64,
    code: String,
    state: String,
}

#[utoipa::path(get, path = "/integrations/github/callback", responses((status = 303)))]
async fn callback(State(app): State<App>, caller: Caller, headers: HeaderMap, Query(q): Query<Installed>) -> Result<impl IntoResponse> {
    let saved = cookie(&headers, &app.cookie_name(INSTALL)).and_then(|c| app.engine.cipher.open(INSTALL, &c).ok());
    let organization: Uuid = saved
        .as_deref()
        .and_then(|s| s.split_once(' '))
        .filter(|(state, _)| *state == q.state)
        .and_then(|(_, id)| id.parse().ok())
        .ok_or_else(|| Error::invalid("the installation was not started from this browser"))?;
    caller.require(rbac::ORG_UPDATE, &Target::organization(organization))?;
    // Anyone can type an installation id into this URL; GitHub says which ones this person has.
    let secret = app.github_client_secret.as_deref().ok_or_else(|| Error::conflict("no GitHub App is configured on this platform"))?;
    let theirs = app.engine.github.user_installations(&q.code, secret).await?;
    let found = theirs
        .into_iter()
        .find(|i| i.id == q.installation_id)
        .ok_or_else(|| Error::forbidden("your GitHub account has no access to this installation"))?;
    let mut tx = app.db().begin().await?;
    let id: Uuid = sqlx::query_scalar(
        "insert into integrations (organization_id, provider, installation_id, account) values ($1, 'github', $2, $3)
         on conflict (provider, installation_id) do update set account = excluded.account
             where integrations.organization_id = excluded.organization_id
         returning id",
    )
    .bind(organization)
    .bind(found.id)
    .bind(&found.account.login)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| Error::conflict("this installation is connected to another organization"))?;
    audit(&mut tx, organization, &caller.name, "integration.create", ("integration", id), json!({"account": found.account.login})).await?;
    tx.commit().await?;
    Ok((AppendHeaders([(header::SET_COOKIE, app.set_cookie(INSTALL, "", 0))]), Redirect::to("/")))
}

#[utoipa::path(delete, path = "/integrations/{id}", responses((status = 204)))]
async fn remove(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>) -> Result<StatusCode> {
    let i: Option<Integration> =
        sqlx::query_as("select * from integrations where id = $1").bind(id).fetch_optional(app.db()).await?;
    let i = i.ok_or(Error::NotFound("resource"))?;
    caller.require(rbac::ORG_UPDATE, &Target::organization(i.organization_id))?;
    let mut tx = app.db().begin().await?;
    sqlx::query("delete from integrations where id = $1").bind(id).execute(&mut *tx).await?;
    audit(&mut tx, i.organization_id, &caller.name, "integration.delete", ("integration", id), json!({"account": i.account})).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Verifies, stores and acknowledges; a worker does the rest.
async fn github(State(app): State<App>, Extension(RequestId(correlation)): Extension<RequestId>, headers: HeaderMap, body: Bytes) -> Result<StatusCode> {
    let header = |name: &str| headers.get(name).and_then(|v| v.to_str().ok()).unwrap_or_default();
    let secret = app.webhook_secret.as_ref().ok_or(Error::NotFound("webhook"))?;
    if !veyra_github::verify_signature(secret, &body, header("x-hub-signature-256")) {
        return Err(Error::Unauthorized.into());
    }
    let delivery = header("x-github-delivery");
    if delivery.is_empty() {
        return Err(Error::invalid("missing X-GitHub-Delivery").into());
    }
    let payload: Value = serde_json::from_slice(&body).map_err(|e| Error::invalid(e.to_string()))?;
    let event = veyra_github::parse_event(header("x-github-event"), &payload).map_err(|e| Error::invalid(e.to_string()))?;
    let Some((installation, event)) = event else { return Ok(StatusCode::NO_CONTENT) };
    let mut tx = app.db().begin().await?;
    let first = sqlx::query("insert into webhook_deliveries (provider, delivery_id) values ('github', $1) on conflict do nothing")
        .bind(delivery)
        .execute(&mut *tx)
        .await?
        .rows_affected()
        == 1;
    if first {
        let payload = json!({"installation": installation, "event": event});
        veyra_queue::enqueue(&mut tx, "webhook", &format!("webhook:{delivery}"), payload, correlation, telemetry::inject()).await?;
    }
    tx.commit().await?;
    Ok(StatusCode::ACCEPTED)
}
