//! Where an organization's notifications go.
use crate::{App, error::Result, extract::Caller};
use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use chrono::{DateTime, Utc};
use veyra_core::{Error, crypto::random_token};
use veyra_database::audit;
use veyra_environment::{EVENTS, channel_context};
use veyra_rbac::{self as rbac, Target};
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa::ToSchema;
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;

const MOST: i64 = 20;

pub fn router() -> OpenApiRouter<App> {
    OpenApiRouter::new().routes(routes!(list, create)).routes(routes!(update, remove)).routes(routes!(test))
}

#[derive(sqlx::FromRow, Serialize, ToSchema)]
struct Channel {
    id: Uuid,
    name: String,
    /// `slack` or `webhook`.
    kind: String,
    /// The rest of the address is not shown again.
    host: String,
    events: Vec<String>,
    delivered_at: Option<DateTime<Utc>>,
    /// Why the newest delivery failed.
    problem: Option<String>,
}
const COLUMNS: &str = "id, name, kind, host, events, delivered_at, problem";

#[utoipa::path(get, path = "/organizations/{id}/notifications", responses((status = 200, body = Vec<Channel>)))]
async fn list(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>) -> Result<Json<Vec<Channel>>> {
    caller.require(rbac::ORG_UPDATE, &Target::organization(id))?;
    let sql = format!("select {COLUMNS} from notification_channels where organization_id = $1 order by name");
    Ok(Json(sqlx::query_as(sqlx::AssertSqlSafe(sql)).bind(id).fetch_all(app.db()).await?))
}

#[derive(Deserialize, ToSchema)]
struct Listening {
    name: String,
    /// Of `ready`, `failed`, `expiring` and `cluster`.
    events: Vec<String>,
}

impl Listening {
    fn check(&self) -> Result<()> {
        let name = self.name.trim();
        if name.is_empty() || name.chars().count() > 60 {
            return Err(Error::invalid("the name must have 1 to 60 characters").into());
        }
        if self.events.is_empty() || self.events.len() > EVENTS.len() || self.events.iter().any(|e| !EVENTS.contains(&&**e)) {
            return Err(Error::invalid(format!("choose at least one of: {}", EVENTS.join(", "))).into());
        }
        Ok(())
    }
}

#[derive(Deserialize, ToSchema)]
struct NewChannel {
    #[serde(flatten)]
    listening: Listening,
    kind: String,
    url: String,
}

#[derive(Serialize, ToSchema)]
struct Created {
    id: Uuid,
    /// Signs every message to a webhook. Not shown again.
    signing_secret: Option<String>,
}

#[utoipa::path(post, path = "/organizations/{id}/notifications", responses((status = 201, body = Created)))]
async fn create(State(app): State<App>, caller: Caller, Path(org): Path<Uuid>, Json(b): Json<NewChannel>) -> Result<(StatusCode, Json<Created>)> {
    caller.require(rbac::ORG_UPDATE, &Target::organization(org))?;
    b.listening.check()?;
    if !matches!(&*b.kind, "slack" | "webhook") {
        return Err(Error::invalid("the kind must be slack or webhook").into());
    }
    let url = app.engine.outside.check(&b.url).map_err(Error::invalid)?;
    let (id, cipher) = (Uuid::new_v4(), &app.engine.cipher);
    let signing_secret = (b.kind == "webhook").then(|| random_token("veyw_"));
    let mut tx = app.db().begin().await?;
    // Two at once: the second waits, and counts the first.
    sqlx::query("select 1 from organizations where id = $1 for update").bind(org).execute(&mut *tx).await?;
    let made = sqlx::query(
        "insert into notification_channels (id, organization_id, name, kind, url_encrypted, host, secret_encrypted, events)
         select $1, $2, $3, $4, $5, $6, $7, $8 where (select count(*) from notification_channels where organization_id = $2) < $9",
    )
    .bind(id)
    .bind(org)
    .bind(b.listening.name.trim())
    .bind(&b.kind)
    .bind(cipher.seal(&channel_context(id, "url"), url.as_str())?)
    .bind(url.host_str())
    .bind(signing_secret.as_ref().map(|s| cipher.seal(&channel_context(id, "secret"), s)).transpose()?)
    .bind(&b.listening.events)
    .bind(MOST)
    .execute(&mut *tx)
    .await?;
    if made.rows_affected() == 0 {
        return Err(Error::conflict(format!("an organization can have {MOST} of these")).into());
    }
    audit(&mut tx, org, &caller.name, "notification.create", ("notification", id), json!({"name": b.listening.name.trim(), "events": b.listening.events})).await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(Created { id, signing_secret })))
}

/// The organization and name of a channel the caller may change.
async fn mine(app: &App, caller: &Caller, id: Uuid) -> Result<(Uuid, String)> {
    let found: Option<(Uuid, String)> = sqlx::query_as("select organization_id, name from notification_channels where id = $1").bind(id).fetch_optional(app.db()).await?;
    let (org, name) = found.ok_or(Error::NotFound("resource"))?;
    caller.require(rbac::ORG_UPDATE, &Target::organization(org))?;
    Ok((org, name))
}

#[utoipa::path(put, path = "/notifications/{id}", responses((status = 204)))]
async fn update(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>, Json(b): Json<Listening>) -> Result<StatusCode> {
    let (org, _) = mine(&app, &caller, id).await?;
    b.check()?;
    let mut tx = app.db().begin().await?;
    sqlx::query("update notification_channels set name = $2, events = $3 where id = $1").bind(id).bind(b.name.trim()).bind(&b.events).execute(&mut *tx).await?;
    audit(&mut tx, org, &caller.name, "notification.update", ("notification", id), json!({"name": b.name.trim(), "events": b.events})).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(delete, path = "/notifications/{id}", responses((status = 204)))]
async fn remove(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>) -> Result<StatusCode> {
    let (org, name) = mine(&app, &caller, id).await?;
    let mut tx = app.db().begin().await?;
    sqlx::query("delete from notification_channels where id = $1").bind(id).execute(&mut *tx).await?;
    audit(&mut tx, org, &caller.name, "notification.delete", ("notification", id), json!({"name": name})).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Sends a message right away and says whether it arrived.
#[utoipa::path(post, path = "/notifications/{id}/test", responses((status = 204)))]
async fn test(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>) -> Result<StatusCode> {
    let (_, name) = mine(&app, &caller, id).await?;
    let body = json!({"event": "test", "at": Utc::now(), "message": format!("This is a test from Veyra. {name} works.")});
    let sent = app.engine.announce(id, &Uuid::new_v4().to_string(), &body).await?;
    sent.map_err(|e| Error::invalid(format!("not delivered: {}", e.message)))?;
    Ok(StatusCode::NO_CONTENT)
}
