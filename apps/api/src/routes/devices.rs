//! Signing in from a terminal: it shows a code, its person approves the code in the browser, and
//! the terminal collects a token of its own.
use crate::{App, error::Result, extract::Caller};
use axum::{
    Json,
    extract::{ConnectInfo, Path, State},
    http::{HeaderMap, StatusCode, header},
};
use chrono::{DateTime, Utc};
use eph_auth::TOKEN_PREFIX;
use eph_core::{
    Error,
    crypto::{random_token, sha256_hex},
};
use serde::{Deserialize, Serialize};
use std::net::SocketAddr;
use utoipa::ToSchema;
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;

const TOKEN_DAYS: i32 = 30;
const CODE_MINUTES: i32 = 10;

pub fn router() -> OpenApiRouter<App> {
    OpenApiRouter::new().routes(routes!(begin)).routes(routes!(collect)).routes(routes!(look, approve)).routes(routes!(list)).routes(routes!(revoke))
}

fn slow_down(app: &App, peer: SocketAddr, headers: &HeaderMap) -> Result<()> {
    match crate::middleware::client(headers, Some(peer.ip()), app.trust_proxy).is_some_and(|ip| !app.attempts().admit(ip)) {
        true => Err(Error::forbidden("too many attempts, wait a minute").into()),
        false => Ok(()),
    }
}

/// Eight letters without vowels, so they spell nothing, and without ones that look alike.
fn user_code() -> String {
    const LETTERS: &[u8; 20] = b"BCDFGHJKLMNPQRSTVWXZ";
    let bytes = Uuid::new_v4().into_bytes();
    // Skips the bytes in which a UUID stores its version.
    let mut code: String = bytes[..4].iter().chain(&bytes[10..14]).map(|b| char::from(LETTERS[usize::from(*b) % 20])).collect();
    code.insert(4, '-');
    code
}

#[derive(Deserialize, ToSchema)]
struct Begin {
    /// Shown to the person who approves, such as the computer's name.
    name: String,
}

#[derive(Serialize, ToSchema)]
struct Begun {
    device_code: String,
    user_code: String,
    verification_url: String,
    expires_in: i32,
    interval: i32,
}

#[utoipa::path(post, path = "/auth/device", responses((status = 200, body = Begun)))]
async fn begin(State(app): State<App>, ConnectInfo(peer): ConnectInfo<SocketAddr>, headers: HeaderMap, Json(b): Json<Begin>) -> Result<Json<Begun>> {
    slow_down(&app, peer, &headers)?;
    let (device_code, user_code) = (random_token(""), user_code());
    let name: String = b.name.chars().filter(|c| !c.is_control()).take(60).collect();
    sqlx::query("insert into device_logins (device_hash, user_code, name, expires_at) values ($1, $2, $3, now() + make_interval(mins => $4))")
        .bind(sha256_hex(&device_code))
        .bind(&user_code)
        .bind(name)
        .bind(CODE_MINUTES)
        .execute(app.db())
        .await?;
    Ok(Json(Begun { verification_url: format!("{}/device?code={user_code}", app.public_url), device_code, user_code, expires_in: CODE_MINUTES * 60, interval: 3 }))
}

#[derive(Deserialize, ToSchema)]
struct Collect {
    device_code: String,
}

#[derive(Serialize, ToSchema)]
struct Collected {
    /// Absent until someone has approved the code.
    access_token: Option<String>,
}

#[utoipa::path(post, path = "/auth/device/token", responses((status = 200, body = Collected)))]
async fn collect(State(app): State<App>, Json(b): Json<Collect>) -> Result<Json<Collected>> {
    let mut tx = app.db().begin().await?;
    let row: Option<(Option<Uuid>, String)> = sqlx::query_as("select user_id, name from device_logins where device_hash = $1 and expires_at > now() for update")
        .bind(sha256_hex(&b.device_code))
        .fetch_optional(&mut *tx)
        .await?;
    let (user, name) = row.ok_or_else(|| Error::invalid("the code has expired, start again"))?;
    let Some(user) = user else { return Ok(Json(Collected { access_token: None })) };
    let token = random_token(TOKEN_PREFIX);
    sqlx::query("insert into user_tokens (user_id, token_hash, name, expires_at) values ($1, $2, $3, now() + make_interval(days => $4))")
        .bind(user)
        .bind(sha256_hex(&token))
        .bind(name)
        .bind(TOKEN_DAYS)
        .execute(&mut *tx)
        .await?;
    sqlx::query("delete from device_logins where device_hash = $1").bind(sha256_hex(&b.device_code)).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Json(Collected { access_token: Some(token) }))
}

/// Only the browser approves. A token that could would renew itself for ever.
fn in_browser(caller: &Caller, headers: &HeaderMap) -> Result<Uuid> {
    if headers.contains_key(header::AUTHORIZATION) {
        return Err(Error::forbidden("approve this in the browser").into());
    }
    Ok(caller.user_id()?)
}

#[derive(Serialize, ToSchema)]
struct Waiting {
    name: String,
}

/// Who is asking, before anything is approved.
#[utoipa::path(get, path = "/auth/device/{code}", responses((status = 200, body = Waiting)))]
async fn look(State(app): State<App>, ConnectInfo(peer): ConnectInfo<SocketAddr>, headers: HeaderMap, caller: Caller, Path(code): Path<String>) -> Result<Json<Waiting>> {
    in_browser(&caller, &headers)?;
    slow_down(&app, peer, &headers)?;
    let name = sqlx::query_scalar("select name from device_logins where user_code = $1 and expires_at > now() and user_id is null").bind(code).fetch_optional(app.db()).await?;
    Ok(Json(Waiting { name: name.ok_or(Error::NotFound("code"))? }))
}

#[utoipa::path(post, path = "/auth/device/{code}", responses((status = 204)))]
async fn approve(State(app): State<App>, ConnectInfo(peer): ConnectInfo<SocketAddr>, headers: HeaderMap, caller: Caller, Path(code): Path<String>) -> Result<StatusCode> {
    let user = in_browser(&caller, &headers)?;
    slow_down(&app, peer, &headers)?;
    let done = sqlx::query("update device_logins set user_id = $2 where user_code = $1 and expires_at > now() and user_id is null").bind(code).bind(user).execute(app.db()).await?;
    if done.rows_affected() == 0 {
        return Err(Error::NotFound("code").into());
    }
    Ok(StatusCode::NO_CONTENT)
}

#[derive(sqlx::FromRow, Serialize, ToSchema)]
struct Device {
    id: Uuid,
    name: String,
    created_at: DateTime<Utc>,
    expires_at: DateTime<Utc>,
    last_used_at: Option<DateTime<Utc>>,
}

/// The caller's signed-in terminals.
#[utoipa::path(get, path = "/me/devices", responses((status = 200, body = Vec<Device>)))]
async fn list(State(app): State<App>, caller: Caller) -> Result<Json<Vec<Device>>> {
    let rows = sqlx::query_as("select * from user_tokens where user_id = $1 and expires_at > now() order by created_at desc").bind(caller.user_id()?);
    Ok(Json(rows.fetch_all(app.db()).await?))
}

#[utoipa::path(delete, path = "/me/devices/{id}", responses((status = 204)))]
async fn revoke(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>) -> Result<StatusCode> {
    sqlx::query("delete from user_tokens where id = $1 and user_id = $2").bind(id).bind(caller.user_id()?).execute(app.db()).await?;
    Ok(StatusCode::NO_CONTENT)
}
