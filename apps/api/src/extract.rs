use crate::{App, error::ApiError};
use axum::{
    extract::FromRequestParts,
    http::{HeaderMap, Method, header, request::Parts},
};
use eph_auth::{Kind, Principal};
use eph_core::Error;
use uuid::Uuid;

/// Correlates a request with its logs, events and jobs.
#[derive(Clone, Copy)]
pub struct RequestId(pub Uuid);

/// The authenticated caller.
#[derive(Clone)]
pub struct Caller {
    pub principal: Principal,
    pub request_id: Uuid,
}

impl std::ops::Deref for Caller {
    type Target = Principal;
    fn deref(&self) -> &Principal {
        &self.principal
    }
}

impl Caller {
    /// Identity to which idempotency keys belong. A workflow run keeps it across token exchanges.
    pub fn idempotency_scope(&self) -> String {
        match &self.kind {
            Kind::Ci(ci) => {
                let run = ci.claims.as_ref().map(|c| (c.run_id, c.run_attempt));
                format!("{}:{}:{run:?}", self.name, ci.project_id)
            }
            Kind::User(id) => id.to_string(),
        }
    }
}

pub fn cookie(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .find_map(|c| c.trim().strip_prefix(name)?.strip_prefix('=').map(Into::into))
}

impl App {
    /// The `__Host-` prefix stops previews on sibling subdomains from planting cookies,
    /// but browsers accept it only over HTTPS.
    pub fn cookie_name(&self, name: &str) -> String {
        if self.public_url.starts_with("https://") { format!("__Host-{name}") } else { name.into() }
    }

    pub fn set_cookie(&self, name: &str, value: &str, max_age: i64) -> String {
        let secure = if self.public_url.starts_with("https://") { "; Secure" } else { "" };
        format!("{}={value}; Path=/; HttpOnly; SameSite=Lax; Max-Age={max_age}{secure}", self.cookie_name(name))
    }
}

impl FromRequestParts<App> for Caller {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, app: &App) -> Result<Self, ApiError> {
        if let Some(c) = parts.extensions.get::<Caller>() {
            return Ok(c.clone());
        }
        let bearer = parts
            .headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok()?.strip_prefix("Bearer ").map(str::to_owned));
        let principal = if let Some(token) = bearer {
            match token.starts_with(eph_auth::TOKEN_PREFIX) {
                true => eph_auth::token_principal(app.db(), &token).await?,
                false => eph_auth::ci_principal(app.db(), &token).await?,
            }
        } else {
            let session = cookie(&parts.headers, &app.cookie_name("session")).ok_or(Error::Unauthorized)?;
            // Previews may share this site's domain, where SameSite does not help.
            let safe = matches!(parts.method, Method::GET | Method::HEAD);
            let origin = parts.headers.get(header::ORIGIN).and_then(|v| v.to_str().ok());
            if !safe && origin != Some(&app.public_url) {
                return Err(Error::forbidden("cross-origin request refused").into());
            }
            eph_auth::user_principal(app.db(), &session).await?
        };
        let request_id = parts.extensions.get::<RequestId>().map_or_else(Uuid::new_v4, |r| r.0);
        let caller = Caller { principal, request_id };
        parts.extensions.insert(caller.clone());
        Ok(caller)
    }
}
