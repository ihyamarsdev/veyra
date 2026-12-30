//! Signing in with a password, first-time setup, and the links that invite people.
use crate::{
    App,
    error::Result,
    extract::{Attempt, Caller, Visitor},
    link_url,
};
use axum::{
    Json,
    extract::{Path, State},
    http::{HeaderName, StatusCode, header},
    response::{AppendHeaders, IntoResponse, Response},
};
use veyra_auth::{SESSION_HOURS, password::{self, Outcome}, second_factor};
use veyra_core::{Error, crypto::sha256_hex};
use veyra_database::{audit, audit_person};
use veyra_rbac::{self as rbac, Target};
use serde::{Deserialize, Serialize};
use serde_json::json;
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
        .routes(routes!(forget_second_factor))
}

type SignedIn = (AppendHeaders<[(HeaderName, String); 1]>, StatusCode);

async fn sign_in(app: &App, user: Uuid, mfa: bool, visitor: &Visitor) -> Result<SignedIn> {
    let session = veyra_auth::create_session(app.db(), user, mfa, &visitor.address(), &visitor.agent).await?;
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
    /// From the authenticator app, or a recovery code. Only for those who turned it on.
    code: Option<String>,
}

/// The password was right, but signing in also takes a code.
#[derive(Serialize, ToSchema)]
struct NeedsCode {
    needs_code: bool,
}

#[utoipa::path(post, path = "/auth/password", responses((status = 204), (status = 200, body = NeedsCode)))]
async fn login(State(app): State<App>, Attempt(from): Attempt, Json(b): Json<Credentials>) -> Result<Response> {
    let address = from.address();
    match password::login(app.db(), &app.engine.cipher, &b.email, &b.password, b.code.as_deref()).await? {
        Outcome::In { user, mfa } => {
            audit_person(app.db(), user, "session.start", json!({"with": "password", "second_factor": mfa, "address": address})).await?;
            Ok(sign_in(&app, user, mfa, &from).await?.into_response())
        }
        Outcome::NeedsCode => Ok(Json(NeedsCode { needs_code: true }).into_response()),
        Outcome::Refused { user, why, message } => {
            tracing::warn!(address, why, "sign-in refused");
            if let Some(user) = user {
                audit_person(app.db(), user, "session.refuse", json!({"reason": why, "address": address})).await?;
            }
            Err(Error::forbidden(message).into())
        }
    }
}

#[derive(Deserialize, ToSchema)]
struct Setup {
    /// From the server's log, or `veyra-api setup-code`.
    code: String,
    email: String,
    name: String,
    password: String,
}

/// Creates the first account. Works once.
#[utoipa::path(post, path = "/auth/setup", responses((status = 204)))]
async fn setup(State(app): State<App>, Attempt(from): Attempt, Json(b): Json<Setup>) -> Result<SignedIn> {
    // Hashed so that the time it takes says nothing about how much of it is right.
    if sha256_hex(b.code.trim()) != sha256_hex(&app.setup_code) {
        return Err(Error::forbidden("the setup code is wrong, it is in the server's log").into());
    }
    let user = password::setup(app.db(), &b.email, &b.name, &b.password).await?;
    sign_in(&app, user, false, &from).await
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

/// Sets the password, and signs in those without a second factor. The link stops working.
#[utoipa::path(post, path = "/auth/link", responses((status = 204), (status = 200, body = NeedsCode)))]
async fn accept_link(State(app): State<App>, Attempt(from): Attempt, Json(b): Json<AcceptLink>) -> Result<Response> {
    let (user, second) = password::accept_link(app.db(), &b.token, &b.name, &b.password).await?;
    audit_person(app.db(), user, "password.change", json!({"with": "link", "address": from.address()})).await?;
    if second {
        return Ok(Json(NeedsCode { needs_code: true }).into_response());
    }
    Ok(sign_in(&app, user, false, &from).await?.into_response())
}

#[derive(Deserialize, ToSchema)]
struct ChangePassword {
    current: String,
    new: String,
}

/// Also signs out every other session.
#[utoipa::path(post, path = "/me/password", responses((status = 204)))]
async fn change(State(app): State<App>, Attempt(from): Attempt, caller: Caller, Json(b): Json<ChangePassword>) -> Result<SignedIn> {
    let user = caller.user_id()?;
    password::change(app.db(), user, &b.current, &b.new).await?;
    audit_person(app.db(), user, "password.change", json!({"address": from.address()})).await?;
    sign_in(&app, user, caller.mfa, &from).await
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
    let mut tx = answerable(&app, &caller, id, user).await?;
    let token = password::create_link(&mut tx, user).await?;
    audit(&mut tx, id, &caller.name, "member.invite", ("user", user), json!({})).await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(CreatedLink { url: link_url(&app.public_url, &token) })))
}

/// For a member who lost both the app and the recovery codes. Refused where a new password would be.
#[utoipa::path(delete, path = "/organizations/{id}/members/{user_id}/second-factor", responses((status = 204)))]
async fn forget_second_factor(State(app): State<App>, caller: Caller, Path((id, user)): Path<(Uuid, Uuid)>) -> Result<StatusCode> {
    let mut tx = answerable(&app, &caller, id, user).await?;
    second_factor::turn_off(&mut tx, user).await?;
    let email: String = sqlx::query_scalar("select email from users where id = $1").bind(user).fetch_one(&mut *tx).await?;
    audit(&mut tx, id, &caller.name, "second_factor.disable", ("user", user), json!({"email": email})).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Whether the caller may decide how this member signs in.
async fn answerable(app: &App, caller: &Caller, id: Uuid, user: Uuid) -> Result<sqlx::Transaction<'static, sqlx::Postgres>> {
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
        return Err(Error::conflict("this person belongs to another organization too, so nobody here can change how they sign in").into());
    }
    let theirs = rbac::load_user(app.db(), user).await?;
    caller.require_all(theirs.0.iter().flat_map(|g| &g.permissions), &org)?;
    Ok(tx)
}
