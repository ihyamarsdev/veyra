//! What a person can see and change about how they sign in: browsers and the second factor.
use crate::{
    App,
    error::Result,
    extract::{Attempt, Caller, in_browser},
};
use axum::{
    Json,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
};
use chrono::{DateTime, Utc};
use veyra_auth::{password::{self, Outcome}, second_factor};
use veyra_core::{Error, crypto::sha256_hex};
use veyra_database::audit_person;
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa::ToSchema;
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;

pub fn router() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(sessions, end_others))
        .routes(routes!(end))
        .routes(routes!(begin))
        .routes(routes!(turn_off))
        .routes(routes!(confirm))
}

#[derive(sqlx::FromRow, Serialize, ToSchema)]
struct Session {
    id: Uuid,
    address: String,
    user_agent: String,
    created_at: DateTime<Utc>,
    last_used_at: DateTime<Utc>,
    expires_at: DateTime<Utc>,
    /// The one asking.
    current: bool,
}

/// The browsers in which the caller is signed in.
#[utoipa::path(get, path = "/me/sessions", responses((status = 200, body = Vec<Session>)))]
async fn sessions(State(app): State<App>, caller: Caller, headers: HeaderMap) -> Result<Json<Vec<Session>>> {
    let (user, session) = in_browser(&app, &caller, &headers)?;
    let rows = sqlx::query_as(
        "select id, address, user_agent, created_at, last_used_at, expires_at, token_hash = $2 as current
         from user_sessions where user_id = $1 and expires_at > now() order by current desc, last_used_at desc",
    );
    Ok(Json(rows.bind(user).bind(sha256_hex(&session)).fetch_all(app.db()).await?))
}

#[utoipa::path(delete, path = "/me/sessions/{id}", responses((status = 204)))]
async fn end(State(app): State<App>, caller: Caller, headers: HeaderMap, Path(id): Path<Uuid>) -> Result<StatusCode> {
    let (user, _) = in_browser(&app, &caller, &headers)?;
    let ended = sqlx::query("delete from user_sessions where id = $1 and user_id = $2").bind(id).bind(user).execute(app.db()).await?;
    if ended.rows_affected() > 0 {
        audit_person(app.db(), user, "session.end", json!({})).await?;
    }
    Ok(StatusCode::NO_CONTENT)
}

/// Signs out every browser but this one.
#[utoipa::path(delete, path = "/me/sessions", responses((status = 204)))]
async fn end_others(State(app): State<App>, caller: Caller, headers: HeaderMap) -> Result<StatusCode> {
    let (user, session) = in_browser(&app, &caller, &headers)?;
    let ended = sqlx::query("delete from user_sessions where user_id = $1 and token_hash <> $2").bind(user).bind(sha256_hex(&session)).execute(app.db()).await?;
    if ended.rows_affected() > 0 {
        audit_person(app.db(), user, "session.end", json!({"sessions": ended.rows_affected()})).await?;
    }
    Ok(StatusCode::NO_CONTENT)
}

/// A session left open somewhere is not enough to change how its person signs in.
async fn prove(app: &App, user: Uuid, password: &str, code: Option<&str>) -> Result<()> {
    let email: String = sqlx::query_scalar("select email from users where id = $1").bind(user).fetch_one(app.db()).await?;
    match password::login(app.db(), &app.engine.cipher, &email, password, code).await? {
        Outcome::In { .. } => Ok(()),
        Outcome::NeedsCode => Err(Error::invalid("the code is missing").into()),
        Outcome::Refused { user, why, message } => {
            if let Some(user) = user {
                audit_person(app.db(), user, "session.refuse", json!({"reason": why})).await?;
            }
            Err(Error::forbidden(message).into())
        }
    }
}

#[derive(Deserialize, ToSchema)]
struct Proof {
    password: String,
    /// From the app, or a recovery code.
    code: Option<String>,
}

#[derive(Serialize, ToSchema)]
struct Begun {
    /// For typing into the app by hand.
    secret: String,
    /// The same as an address, for a QR code.
    url: String,
}

/// Starts turning on a second factor. It is on once a code from the app is confirmed.
#[utoipa::path(post, path = "/me/second-factor", responses((status = 200, body = Begun)))]
async fn begin(State(app): State<App>, _: Attempt, caller: Caller, headers: HeaderMap, Json(b): Json<Proof>) -> Result<Json<Begun>> {
    let (user, _) = in_browser(&app, &caller, &headers)?;
    prove(&app, user, &b.password, b.code.as_deref()).await?;
    let secret = second_factor::begin(app.db(), &app.engine.cipher, user).await?;
    let email: String = caller.name.trim_start_matches("user:").bytes().map(|c| if c.is_ascii_alphanumeric() { char::from(c).to_string() } else { format!("%{c:02X}") }).collect();
    Ok(Json(Begun { url: format!("otpauth://totp/Veyra:{email}?secret={secret}&issuer=Veyra"), secret }))
}

#[derive(Deserialize, ToSchema)]
struct Code {
    code: String,
}

#[derive(Serialize, ToSchema)]
struct RecoveryCodes {
    /// Each works once instead of the app. They are not shown again.
    codes: Vec<String>,
}

#[utoipa::path(post, path = "/me/second-factor/confirm", responses((status = 200, body = RecoveryCodes)))]
async fn confirm(State(app): State<App>, _: Attempt, caller: Caller, headers: HeaderMap, Json(b): Json<Code>) -> Result<Json<RecoveryCodes>> {
    let (user, session) = in_browser(&app, &caller, &headers)?;
    let mut tx = app.db().begin().await?;
    let codes = second_factor::confirm(&mut tx, &app.engine.cipher, user, &b.code).await?;
    // This browser has just shown it. The others began without one and are signed out.
    sqlx::query("update user_sessions set mfa = true where token_hash = $1").bind(sha256_hex(&session)).execute(&mut *tx).await?;
    sqlx::query("delete from user_sessions where user_id = $1 and token_hash <> $2").bind(user).bind(sha256_hex(&session)).execute(&mut *tx).await?;
    tx.commit().await?;
    audit_person(app.db(), user, "second_factor.enable", json!({})).await?;
    Ok(Json(RecoveryCodes { codes }))
}

#[utoipa::path(post, path = "/me/second-factor/off", responses((status = 204)))]
async fn turn_off(State(app): State<App>, _: Attempt, caller: Caller, headers: HeaderMap, Json(b): Json<Proof>) -> Result<StatusCode> {
    let (user, _) = in_browser(&app, &caller, &headers)?;
    prove(&app, user, &b.password, b.code.as_deref()).await?;
    let mut tx = app.db().begin().await?;
    second_factor::turn_off(&mut tx, user).await?;
    sqlx::query("update user_sessions set mfa = false where user_id = $1").bind(user).execute(&mut *tx).await?;
    tx.commit().await?;
    audit_person(app.db(), user, "second_factor.disable", json!({})).await?;
    Ok(StatusCode::NO_CONTENT)
}
