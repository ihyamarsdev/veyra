use crate::{
    App,
    error::Result,
    extract::{Caller, Visitor, cookie},
};
use axum::{
    Json,
    extract::{Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{AppendHeaders, IntoResponse, Redirect},
};
use veyra_auth::{SESSION_HOURS, ci, oidc::LoginState};
use veyra_core::{Error, crypto::sha256_hex};
use veyra_rbac::Grants;
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa::ToSchema;
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;

const LOGIN: &str = "login";

pub fn router() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(login))
        .routes(routes!(callback))
        .routes(routes!(logout))
        .routes(routes!(me))
        .routes(routes!(exchange))
}

#[utoipa::path(get, path = "/auth/login", responses((status = 303)))]
async fn login(State(app): State<App>) -> Result<impl IntoResponse> {
    let sso = app.login.as_ref().ok_or(Error::NotFound("single sign-on"))?;
    let (url, state) = sso.begin().await?;
    let sealed = app.engine.cipher.seal(LOGIN, &serde_json::to_string(&state).map_err(anyhow::Error::from)?)?;
    Ok((AppendHeaders([(header::SET_COOKIE, app.set_cookie(LOGIN, &sealed, 600))]), Redirect::to(&url)))
}

#[derive(Deserialize)]
struct Callback {
    code: String,
    state: String,
}

#[utoipa::path(get, path = "/auth/callback", responses((status = 303)))]
async fn callback(State(app): State<App>, from: Visitor, headers: HeaderMap, Query(q): Query<Callback>) -> Result<impl IntoResponse> {
    let saved = cookie(&headers, &app.cookie_name(LOGIN)).and_then(|c| app.engine.cipher.open(LOGIN, &c).ok());
    let saved: LoginState = saved
        .and_then(|s| serde_json::from_str(&s).ok())
        .ok_or_else(|| Error::invalid("the login expired, start again"))?;
    if saved.state != q.state {
        return Err(Error::invalid("the login does not match this browser, start again").into());
    }
    let sso = app.login.as_ref().ok_or(Error::NotFound("single sign-on"))?;
    let (user, mfa) = sso.complete(app.db(), &saved, &q.code).await.map_err(|e| {
        tracing::warn!("login refused: {e:#}");
        Error::forbidden("the identity provider's answer was not accepted")
    })?;
    let session = veyra_auth::create_session(app.db(), user, mfa, &from.address(), &from.agent).await?;
    let how = json!({"with": "single sign-on", "second_factor": mfa, "address": from.address()});
    veyra_database::audit_person(app.db(), user, "session.start", how).await?;
    let max_age = i64::from(SESSION_HOURS) * 3600;
    Ok((
        AppendHeaders([
            (header::SET_COOKIE, app.set_cookie("session", &session, max_age)),
            (header::SET_COOKIE, app.set_cookie(LOGIN, "", 0)),
        ]),
        Redirect::to("/"),
    ))
}

#[utoipa::path(post, path = "/auth/logout", responses((status = 204)))]
async fn logout(State(app): State<App>, _: Caller, headers: HeaderMap) -> Result<impl IntoResponse> {
    if let Some(session) = cookie(&headers, &app.cookie_name("session")) {
        veyra_auth::delete_session(app.db(), &session).await?;
    }
    if let Some(token) = headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()?.strip_prefix("Bearer ")) {
        sqlx::query("delete from user_tokens where token_hash = $1").bind(sha256_hex(token)).execute(app.db()).await?;
    }
    Ok((StatusCode::NO_CONTENT, AppendHeaders([(header::SET_COOKIE, app.set_cookie("session", "", 0))])))
}

#[derive(Serialize, ToSchema)]
struct Me {
    id: Uuid,
    name: String,
    /// False for people who only use single sign-on.
    has_password: bool,
    /// A password alone does not sign them in.
    second_factor: bool,
    grants: Vec<GrantView>,
}

#[derive(Serialize, ToSchema)]
struct GrantView {
    organization_id: Uuid,
    scope_type: String,
    scope_id: Uuid,
    permissions: Vec<String>,
}

/// The signed-in user and everything they may do.
#[utoipa::path(get, path = "/me", responses((status = 200, body = Me)))]
async fn me(State(app): State<App>, caller: Caller) -> Result<Json<Me>> {
    let Grants(grants) = caller.grants.clone();
    let grants = grants
        .into_iter()
        .map(|g| GrantView {
            organization_id: g.organization_id,
            scope_type: g.scope_type,
            scope_id: g.scope_id,
            permissions: g.permissions,
        })
        .collect();
    let id = caller.user_id()?;
    let (has_password, second_factor) = sqlx::query_as("select password_hash is not null, totp is not null from users where id = $1")
        .bind(id)
        .fetch_one(app.db())
        .await?;
    Ok(Json(Me { id, has_password, second_factor, name: caller.name.trim_start_matches("user:").into(), grants }))
}

#[derive(Deserialize, ToSchema)]
struct Exchange {
    /// OIDC token issued by GitHub Actions for this platform's audience.
    token: String,
    /// Organization slug; needed only if several organizations trust the repository.
    organization: Option<String>,
    project: String,
    /// Defaults to the one of the project's default blueprint, or its only one.
    application: Option<String>,
}

#[derive(Serialize, ToSchema)]
struct Session {
    access_token: String,
    expires_in: i32,
}

/// Trades a GitHub Actions OIDC token for a short-lived session.
#[utoipa::path(post, path = "/auth/github/oidc", responses((status = 200, body = Session)))]
async fn exchange(State(app): State<App>, Json(b): Json<Exchange>) -> Result<Json<Session>> {
    let (access_token, expires_in) = ci::exchange(
        app.db(),
        &app.github_oidc,
        &app.ci_audience,
        &b.token,
        b.organization.as_deref().filter(|o| !o.is_empty()),
        &b.project,
        b.application.as_deref().filter(|a| !a.is_empty()),
    )
    .await?;
    Ok(Json(Session { access_token, expires_in }))
}
