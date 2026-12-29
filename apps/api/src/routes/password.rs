//! Signing in with a password, first-time setup, and the links that invite people.
use crate::{
    App,
    error::{ApiError, Result},
    extract::Caller,
    link_url,
};
use axum::{
    Json,
    extract::{ConnectInfo, FromRequestParts, Path, State},
    http::{HeaderName, Method, StatusCode, header, request::Parts},
    response::AppendHeaders,
};
use eph_auth::{SESSION_HOURS, password};
use eph_core::Error;
use eph_database::audit;
use eph_rbac::{self as rbac, Target};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::net::SocketAddr;
use utoipa::ToSchema;
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;

pub fn router() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(methods))
        .routes(routes!(login))
        .routes(routes!(setup))
        .routes(routes!(check_link))
        .routes(routes!(accept_link))
        .routes(routes!(change))
        .routes(routes!(create_link))
}

/// Guards requests made before anyone is signed in: right origin, password login on, few attempts.
struct Attempt;

impl FromRequestParts<App> for Attempt {
    type Rejection = ApiError;
    async fn from_request_parts(parts: &mut Parts, app: &App) -> Result<Self> {
        if !app.password_login {
            return Err(Error::NotFound("route").into());
        }
        let origin = parts.headers.get(header::ORIGIN).and_then(|v| v.to_str().ok());
        if parts.method != Method::GET && origin != Some(&app.public_url) {
            return Err(Error::forbidden("cross-origin request refused").into());
        }
        let peer = parts.extensions.get::<ConnectInfo<SocketAddr>>().map(|c| c.0.ip());
        if crate::middleware::client(&parts.headers, peer, app.trust_proxy).is_some_and(|ip| !app.attempts().admit(ip)) {
            return Err(Error::forbidden("too many attempts, wait a minute").into());
        }
        Ok(Self)
    }
}

type SignedIn = (AppendHeaders<[(HeaderName, String); 1]>, StatusCode);

async fn sign_in(app: &App, user: Uuid) -> Result<SignedIn> {
    let session = eph_auth::create_session(app.db(), user, false).await?;
    let cookie = app.set_cookie("session", &session, i64::from(SESSION_HOURS) * 3600);
    Ok((AppendHeaders([(header::SET_COOKIE, cookie)]), StatusCode::NO_CONTENT))
}

#[derive(Serialize, ToSchema)]
struct Methods {
    password: bool,
    sso: bool,
    /// Nobody can sign in yet; the first account may be created.
    setup: bool,
}

/// How people can sign in here.
#[utoipa::path(get, path = "/auth/methods", responses((status = 200, body = Methods)))]
async fn methods(State(app): State<App>) -> Result<Json<Methods>> {
    let setup = app.password_login && password::needs_setup(&mut *app.db().acquire().await?).await?;
    Ok(Json(Methods { password: app.password_login, sso: app.login.is_some(), setup }))
}

#[derive(Deserialize, ToSchema)]
struct Credentials {
    email: String,
    password: String,
}

#[utoipa::path(post, path = "/auth/password", responses((status = 204)))]
async fn login(State(app): State<App>, _: Attempt, Json(b): Json<Credentials>) -> Result<SignedIn> {
    let user = password::login(app.db(), &b.email, &b.password).await?;
    sign_in(&app, user).await
}

#[derive(Deserialize, ToSchema)]
struct Setup {
    email: String,
    name: String,
    password: String,
}

/// Creates the first account. Works once.
#[utoipa::path(post, path = "/auth/setup", responses((status = 204)))]
async fn setup(State(app): State<App>, _: Attempt, Json(b): Json<Setup>) -> Result<SignedIn> {
    let user = password::setup(app.db(), &b.email, &b.name, &b.password).await?;
    sign_in(&app, user).await
}

#[derive(Deserialize, ToSchema)]
struct Link {
    token: String,
}

#[derive(Serialize, ToSchema)]
struct LinkOwner {
    email: String,
    name: String,
}

/// Whose link this is, without using it.
#[utoipa::path(post, path = "/auth/link/check", responses((status = 200, body = LinkOwner)))]
async fn check_link(State(app): State<App>, _: Attempt, Json(b): Json<Link>) -> Result<Json<LinkOwner>> {
    let (_, email, name) = password::open_link(&mut *app.db().acquire().await?, &b.token).await?;
    Ok(Json(LinkOwner { email, name }))
}

#[derive(Deserialize, ToSchema)]
struct AcceptLink {
    token: String,
    #[serde(default)]
    name: String,
    password: String,
}

/// Sets the password and signs in. The link stops working.
#[utoipa::path(post, path = "/auth/link", responses((status = 204)))]
async fn accept_link(State(app): State<App>, _: Attempt, Json(b): Json<AcceptLink>) -> Result<SignedIn> {
    let user = password::accept_link(app.db(), &b.token, &b.name, &b.password).await?;
    sign_in(&app, user).await
}

#[derive(Deserialize, ToSchema)]
struct ChangePassword {
    current: String,
    new: String,
}

/// Also signs out every other session.
#[utoipa::path(post, path = "/me/password", responses((status = 204)))]
async fn change(State(app): State<App>, _: Attempt, caller: Caller, Json(b): Json<ChangePassword>) -> Result<SignedIn> {
    let user = caller.user_id()?;
    password::change(app.db(), user, &b.current, &b.new).await?;
    sign_in(&app, user).await
}

#[derive(Serialize, ToSchema)]
struct CreatedLink {
    /// Give this to the person. It works once, for three days.
    url: String,
}

/// A link with which a member chooses a new password.
///
/// Holding the link means becoming that person, so it is refused where that would reach further
/// than the caller: a member of another organization, or someone with permissions the caller lacks.
#[utoipa::path(post, path = "/organizations/{id}/members/{user_id}/link", responses((status = 201, body = CreatedLink)))]
async fn create_link(State(app): State<App>, caller: Caller, Path((id, user)): Path<(Uuid, Uuid)>) -> Result<(StatusCode, Json<CreatedLink>)> {
    let org = Target::organization(id);
    caller.require(rbac::MEMBERS_MANAGE, &org)?;
    if !app.password_login {
        return Err(Error::conflict("password sign-in is turned off here").into());
    }
    let mut tx = app.db().begin().await?;
    // Serializes with joining another organization, which takes the same lock.
    sqlx::query("select 1 from users where id = $1 for update").bind(user).execute(&mut *tx).await?;
    let organizations: Vec<Uuid> = sqlx::query_scalar("select organization_id from organization_members where user_id = $1")
        .bind(user)
        .fetch_all(&mut *tx)
        .await?;
    if !organizations.contains(&id) {
        return Err(Error::NotFound("member").into());
    }
    if organizations.len() > 1 {
        return Err(Error::conflict("this person belongs to another organization too, so nobody here can set their password").into());
    }
    let theirs = rbac::load_user(app.db(), user).await?;
    caller.grants.require_all(theirs.0.iter().flat_map(|g| &g.permissions), &org)?;
    let token = password::create_link(&mut tx, user).await?;
    audit(&mut tx, id, &caller.name, "member.invite", ("user", user), json!({})).await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(CreatedLink { url: link_url(&app.public_url, &token) })))
}
