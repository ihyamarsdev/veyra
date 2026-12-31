//! OAuth 2.1 for coding agents: a client registers itself, a person lets it in on the dashboard, and it
//! trades the code for tokens that open the MCP server and nothing else.
use crate::{
    App,
    error::Result,
    extract::{Caller, Visitor, in_browser},
};
use axum::{
    Form, Json, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;
use veyra_auth::CONNECTION_PREFIX;
use veyra_core::{
    Error,
    crypto::{pkce_challenge, random_token, sha256_hex},
};
use veyra_database::audit_person;

const CODE_MINUTES: i32 = 5;
const ACCESS_HOURS: i32 = 1;
/// Counted from the last renewal.
const CONNECTION_DAYS: i32 = 30;

/// Where the standards say these are, outside of `/api/v1`.
pub fn standard() -> Router<App> {
    Router::new()
        .route("/.well-known/oauth-protected-resource", get(resource))
        .route("/.well-known/oauth-protected-resource/mcp", get(resource))
        .route("/.well-known/oauth-authorization-server", get(server))
        // Clients try other documents too, and must not take the dashboard's page for one.
        .route("/.well-known/{*other}", get(|| async { StatusCode::NOT_FOUND }))
        .route("/oauth/register", post(register))
        .route("/oauth/token", post(token))
}

pub fn router() -> OpenApiRouter<App> {
    OpenApiRouter::new().routes(routes!(look, decide)).routes(routes!(list)).routes(routes!(revoke))
}

async fn resource(State(app): State<App>) -> Json<Value> {
    Json(json!({
        "resource": format!("{}/mcp", app.public_url), "resource_name": "Veyra", "authorization_servers": [app.public_url],
        "scopes_supported": ["read", "write"], "bearer_methods_supported": ["header"],
    }))
}

async fn server(State(app): State<App>) -> Json<Value> {
    let at = |path: &str| format!("{}{path}", app.public_url);
    Json(json!({
        "issuer": app.public_url, "authorization_endpoint": at("/oauth/authorize"), "token_endpoint": at("/oauth/token"), "registration_endpoint": at("/oauth/register"),
        "response_types_supported": ["code"], "grant_types_supported": ["authorization_code", "refresh_token"], "code_challenge_methods_supported": ["S256"],
        "token_endpoint_auth_methods_supported": ["none"], "scopes_supported": ["read", "write"], "authorization_response_iss_parameter_supported": true,
    }))
}

/// An error in the form OAuth prescribes.
struct Refusal(&'static str, String);

impl IntoResponse for Refusal {
    fn into_response(self) -> Response {
        (StatusCode::BAD_REQUEST, Json(json!({"error": self.0, "error_description": self.1}))).into_response()
    }
}

impl From<sqlx::Error> for Refusal {
    fn from(e: sqlx::Error) -> Self {
        tracing::error!("oauth: {e:#}");
        Self("server_error", "internal error".into())
    }
}

fn split(uri: &str) -> Option<(&str, &str)> {
    let (scheme, rest) = uri.split_once(':')?;
    let fits = scheme.starts_with(|c: char| c.is_ascii_alphabetic()) && scheme.chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c));
    fits.then_some((scheme, rest))
}

/// The host and what follows, without the port that a program on this computer picks each time.
fn loopback(uri: &str) -> Option<(&str, &str)> {
    let rest = uri.strip_prefix("http://")?;
    let (authority, path) = rest.split_at(rest.find(['/', '?']).unwrap_or(rest.len()));
    let host = match authority.rsplit_once(':') {
        Some((h, port)) if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) => h,
        _ => authority,
    };
    ["localhost", "127.0.0.1", "[::1]"].contains(&host).then_some((host, path))
}

/// HTTPS, this computer, or an app's own scheme, such as `cursor://`. Never one that a browser would run.
fn may_return_to(uri: &str) -> bool {
    if uri.len() > 2000 || uri.contains('#') || uri.contains('\\') || uri.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return false;
    }
    match split(uri) {
        Some(("https", rest)) => rest.strip_prefix("//").is_some_and(|r| {
            let authority = r.split(['/', '?']).next().unwrap_or_default();
            !authority.is_empty() && !authority.contains('@')
        }),
        Some(("http", _)) => loopback(uri).is_some(),
        Some((scheme, rest)) => {
            let known = ["javascript", "data", "vbscript", "file", "blob", "about", "view-source", "filesystem", "ftp", "ws", "wss", "http", "https", "mailto", "tel", "intent"];
            !known.contains(&scheme.to_ascii_lowercase().as_str()) && rest.len() > 1
        }
        None => false,
    }
}

fn same(registered: &str, given: &str) -> bool {
    registered == given || matches!((loopback(registered), loopback(given)), (Some(a), Some(b)) if a == b)
}

#[derive(Deserialize)]
struct Registration {
    client_name: Option<String>,
    #[serde(default)]
    redirect_uris: Vec<String>,
}

async fn register(State(app): State<App>, visitor: Visitor, Json(b): Json<Registration>) -> Result<Response, Refusal> {
    if visitor.address.is_some_and(|ip| !app.attempts().admit(ip)) {
        return Ok((StatusCode::TOO_MANY_REQUESTS, [("retry-after", "60")]).into_response());
    }
    if b.redirect_uris.is_empty() || b.redirect_uris.len() > 10 || !b.redirect_uris.iter().all(|u| may_return_to(u)) {
        return Err(Refusal("invalid_redirect_uri", "give 1 to 10 addresses with https, http on this computer, or the app's own scheme".into()));
    }
    let name: String = b.client_name.unwrap_or_default().chars().filter(|c| !c.is_control()).take(60).collect();
    let name = if name.trim().is_empty() { "An agent" } else { name.trim() };
    let (id, created): (Uuid, DateTime<Utc>) = sqlx::query_as("insert into oauth_clients (name, redirect_uris) values ($1, $2) returning id, created_at")
        .bind(name)
        .bind(&b.redirect_uris)
        .fetch_one(app.db())
        .await?;
    let answer = json!({
        "client_id": id, "client_id_issued_at": created.timestamp(), "client_name": name, "redirect_uris": b.redirect_uris, "token_endpoint_auth_method": "none",
        "grant_types": ["authorization_code", "refresh_token"], "response_types": ["code"],
    });
    Ok((StatusCode::CREATED, Json(answer)).into_response())
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
struct Asking {
    client_id: String,
    redirect_uri: String,
}

#[derive(Serialize, ToSchema)]
struct AskingAgent {
    /// What it calls itself. Nobody has checked it.
    name: String,
    /// Where the answer goes.
    returns_to: String,
}

/// The name of a client, if the answer may go where it asks.
async fn client(app: &App, id: &str, redirect_uri: &str) -> Result<(Uuid, String)> {
    let id = Uuid::parse_str(id).map_err(|_| Error::NotFound("agent"))?;
    let found: Option<(String, Vec<String>)> = sqlx::query_as("select name, redirect_uris from oauth_clients where id = $1").bind(id).fetch_optional(app.db()).await?;
    let (name, uris) = found.ok_or(Error::NotFound("agent"))?;
    if !may_return_to(redirect_uri) || !uris.iter().any(|u| same(u, redirect_uri)) {
        return Err(Error::invalid("the agent asks for an address it has not registered").into());
    }
    Ok((id, name))
}

/// Who asks to be let in, before anything is decided.
#[utoipa::path(get, path = "/oauth-requests", params(Asking), responses((status = 200, body = AskingAgent)))]
async fn look(State(app): State<App>, caller: Caller, headers: HeaderMap, Query(q): Query<Asking>) -> Result<Json<AskingAgent>> {
    in_browser(&app, &caller, &headers)?;
    let (_, name) = client(&app, &q.client_id, &q.redirect_uri).await?;
    let returns_to = match loopback(&q.redirect_uri) {
        Some(_) => "this computer".into(),
        None => match q.redirect_uri.split_once("://") {
            Some(("https", rest)) => rest.split(['/', '?']).next().unwrap_or_default().into(),
            _ => format!("the app that opens {}: links", split(&q.redirect_uri).map_or("", |s| s.0)),
        },
    };
    Ok(Json(AskingAgent { name, returns_to }))
}

#[derive(Deserialize, ToSchema)]
struct Decision {
    client_id: String,
    redirect_uri: String,
    code_challenge: String,
    code_challenge_method: String,
    state: Option<String>,
    resource: Option<String>,
    allow: bool,
    /// Also make changes, where the organization lets agents.
    #[serde(default)]
    write: bool,
}

#[derive(Serialize, ToSchema)]
struct Decided {
    redirect_to: String,
}

fn encode(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { char::from(b).to_string() } else { format!("%{b:02X}") }).collect()
}

/// A resource is the MCP server, with or without its `read_write`.
fn is_mcp(app: &App, resource: Option<&str>) -> bool {
    resource.is_none_or(|r| {
        let plain = r.split('?').next().unwrap_or_default().trim_end_matches('/');
        plain == format!("{}/mcp", app.public_url) || plain == app.public_url
    })
}

#[utoipa::path(post, path = "/oauth-requests", responses((status = 200, body = Decided)))]
async fn decide(State(app): State<App>, caller: Caller, headers: HeaderMap, Json(b): Json<Decision>) -> Result<Json<Decided>> {
    let (user, _) = in_browser(&app, &caller, &headers)?;
    let (id, name) = client(&app, &b.client_id, &b.redirect_uri).await?;
    let mut answer: Vec<(&str, String)> = Vec::new();
    if !b.allow {
        answer.push(("error", "access_denied".into()));
    } else if b.code_challenge_method != "S256" || b.code_challenge.len() != 43 {
        answer.push(("error", "invalid_request".into()));
    } else if !is_mcp(&app, b.resource.as_deref()) {
        answer.push(("error", "invalid_target".into()));
    } else {
        let code = random_token("");
        sqlx::query(
            "insert into oauth_codes (code_hash, client_id, user_id, redirect_uri, challenge, write, expires_at) values ($1, $2, $3, $4, $5, $6, now() + make_interval(mins => $7))",
        )
        .bind(sha256_hex(&code))
        .bind(id)
        .bind(user)
        .bind(&b.redirect_uri)
        .bind(&b.code_challenge)
        .bind(b.write)
        .bind(CODE_MINUTES)
        .execute(app.db())
        .await?;
        audit_person(app.db(), user, "connection.approve", json!({"name": name, "write": b.write})).await?;
        answer.push(("code", code));
    }
    answer.extend(b.state.map(|s| ("state", s)));
    answer.push(("iss", app.public_url.clone()));
    let query: Vec<String> = answer.iter().map(|(k, v)| format!("{k}={}", encode(v))).collect();
    let mark = if b.redirect_uri.contains('?') { '&' } else { '?' };
    Ok(Json(Decided { redirect_to: format!("{}{mark}{}", b.redirect_uri, query.join("&")) }))
}

#[derive(Deserialize)]
struct Exchange {
    grant_type: String,
    #[serde(default)]
    client_id: String,
    code: Option<String>,
    redirect_uri: Option<String>,
    code_verifier: Option<String>,
    refresh_token: Option<String>,
    resource: Option<String>,
}

async fn token(State(app): State<App>, visitor: Visitor, Form(b): Form<Exchange>) -> Result<Response, Refusal> {
    // Shared with nobody who signs in: agents behind one address renew every hour.
    if visitor.address.is_some_and(|ip| !app.requests().admit(ip)) {
        return Ok((StatusCode::TOO_MANY_REQUESTS, [("retry-after", "60")]).into_response());
    }
    let ended = || Refusal("invalid_grant", "it has expired, was used before or belongs to another client".into());
    if !is_mcp(&app, b.resource.as_deref()) {
        return Err(Refusal("invalid_target", "tokens are only given for the MCP server".into()));
    }
    let client = Uuid::parse_str(&b.client_id).map_err(|_| Refusal("invalid_client", "unknown client_id".into()))?;
    let (access, refresh) = (random_token(CONNECTION_PREFIX), random_token("veyr_"));
    let mut tx = app.db().begin().await?;
    let write: bool = match b.grant_type.as_str() {
        "authorization_code" => {
            // Gone whatever comes of it, so that nobody can guess twice.
            let row: Option<(Uuid, Uuid, String, String, bool)> =
                sqlx::query_as("delete from oauth_codes where code_hash = $1 and expires_at > now() returning client_id, user_id, redirect_uri, challenge, write")
                    .bind(sha256_hex(b.code.as_deref().unwrap_or_default()))
                    .fetch_optional(&mut *tx)
                    .await?;
            let (of, user, uri, challenge, write) = match row {
                Some(r) => r,
                None => return Err(ended()),
            };
            if of != client || b.redirect_uri.is_some_and(|u| u != uri) || pkce_challenge(b.code_verifier.as_deref().unwrap_or_default()) != challenge {
                tx.commit().await?;
                return Err(ended());
            }
            sqlx::query(
                "insert into oauth_grants (client_id, user_id, name, write, access_hash, access_expires_at, refresh_hash, expires_at)
                 select id, $2, name, $3, $4, now() + make_interval(hours => $6), $5, now() + make_interval(days => $7) from oauth_clients where id = $1",
            )
            .bind(client)
            .bind(user)
            .bind(write)
            .bind(sha256_hex(&access))
            .bind(sha256_hex(&refresh))
            .bind(ACCESS_HOURS)
            .bind(CONNECTION_DAYS)
            .execute(&mut *tx)
            .await?;
            write
        }
        "refresh_token" => {
            let given = sha256_hex(b.refresh_token.as_deref().unwrap_or_default());
            let renewed: Option<bool> = sqlx::query_scalar(
                "update oauth_grants set access_hash = $3, access_expires_at = now() + make_interval(hours => $5), refresh_hash = $4, old_refresh_hash = refresh_hash,
                     refreshed_at = now(), expires_at = now() + make_interval(days => $6)
                 where refresh_hash = $1 and client_id = $2 and expires_at > now() returning write",
            )
            .bind(&given)
            .bind(client)
            .bind(sha256_hex(&access))
            .bind(sha256_hex(&refresh))
            .bind(ACCESS_HOURS)
            .bind(CONNECTION_DAYS)
            .fetch_optional(&mut *tx)
            .await?;
            let Some(write) = renewed else {
                // Two windows of one agent may renew at the same moment. Later than that, it is a copy.
                let copied: Option<(Uuid, String)> = sqlx::query_as("delete from oauth_grants where old_refresh_hash = $1 and refreshed_at < now() - interval '1 minute' returning user_id, name")
                    .bind(&given)
                    .fetch_optional(&mut *tx)
                    .await?;
                tx.commit().await?;
                if let Some((user, name)) = copied {
                    tracing::warn!("a used refresh token of '{name}' came back, so its connection ended");
                    audit_person(app.db(), user, "connection.revoke", json!({"name": name, "reason": "a used token came back"})).await?;
                }
                return Err(ended());
            };
            write
        }
        _ => return Err(Refusal("unsupported_grant_type", "use authorization_code or refresh_token".into())),
    };
    sqlx::query("update oauth_clients set used_at = now() where id = $1").bind(client).execute(&mut *tx).await?;
    tx.commit().await?;
    let answer = json!({
        "access_token": access, "token_type": "Bearer", "expires_in": ACCESS_HOURS * 3600, "refresh_token": refresh, "scope": if write { "read write" } else { "read" },
    });
    Ok(([("cache-control", "no-store")], Json(answer)).into_response())
}

#[derive(sqlx::FromRow, Serialize, ToSchema)]
struct Connection {
    id: Uuid,
    name: String,
    write: bool,
    created_at: DateTime<Utc>,
    expires_at: DateTime<Utc>,
    last_used_at: Option<DateTime<Utc>>,
}

/// The agents the caller let in.
#[utoipa::path(get, path = "/me/agents", responses((status = 200, body = Vec<Connection>)))]
async fn list(State(app): State<App>, caller: Caller) -> Result<Json<Vec<Connection>>> {
    let rows = sqlx::query_as("select * from oauth_grants where user_id = $1 and expires_at > now() order by created_at desc").bind(caller.user_id()?);
    Ok(Json(rows.fetch_all(app.db()).await?))
}

#[utoipa::path(delete, path = "/me/agents/{id}", responses((status = 204)))]
async fn revoke(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>) -> Result<StatusCode> {
    let user = caller.user_id()?;
    let name: Option<String> = sqlx::query_scalar("delete from oauth_grants where id = $1 and user_id = $2 returning name").bind(id).bind(user).fetch_optional(app.db()).await?;
    if let Some(name) = name {
        audit_person(app.db(), user, "connection.revoke", json!({"name": name})).await?;
    }
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_go_only_where_they_may() {
        for good in ["https://claude.ai/api/mcp/auth_callback", "http://localhost:3118/callback", "http://127.0.0.1/callback", "http://[::1]:80/", "cursor://anysphere.cursor-mcp/oauth/callback", "com.example.app:/oauth"] {
            assert!(may_return_to(good), "{good}");
        }
        for bad in [
            "", "x", "http://evil.test/", "http://localhost.evil.test/", "http://localhost:80@evil.test/", "https://", "https://a@b/", "https:evil", "javascript:alert(1)", "JavaScript:alert(1)",
            "data:text/html,x", "https://a/#x", "https://a/ b", "https://a\\@b/", "HTTP://evil.test/", "cursor:",
        ] {
            assert!(!may_return_to(bad), "{bad}");
        }
        assert!(same("http://localhost/callback", "http://localhost:5000/callback") && same("http://127.0.0.1:1/c?a", "http://127.0.0.1:2/c?a"));
        assert!(!same("http://localhost/callback", "http://localhost:5000/other") && !same("http://localhost/c", "http://127.0.0.1/c"));
        assert!(!same("https://a.test/c", "https://a.test:444/c") && !same("https://a.test/c", "https://a.test/c/"));
    }
}
