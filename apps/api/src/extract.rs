use crate::{App, error::ApiError};
use axum::{
    extract::{ConnectInfo, FromRequestParts},
    http::{HeaderMap, Method, header, request::Parts},
};
use veyra_auth::{Kind, Principal};
use veyra_core::Error;
use std::{convert::Infallible, net::{IpAddr, SocketAddr}};
use uuid::Uuid;

/// Correlates a request with its logs, events and jobs.
#[derive(Clone, Copy)]
pub struct RequestId(pub Uuid);

/// Marks what the MCP server asks of the API for an agent.
#[derive(Clone, Copy)]
pub struct ViaMcp {
    pub tool: &'static str,
    /// Asked for by the address the agent connected to.
    pub write: bool,
}

pub fn bearer(headers: &HeaderMap) -> Option<&str> {
    headers.get(header::AUTHORIZATION)?.to_str().ok()?.strip_prefix("Bearer ")
}

/// The authenticated caller.
#[derive(Clone)]
pub struct Caller {
    pub principal: Principal,
    pub request_id: Uuid,
    mfa_required: bool,
}

impl std::ops::Deref for Caller {
    type Target = Principal;
    fn deref(&self) -> &Principal {
        &self.principal
    }
}

impl Caller {
    pub fn require(&self, permission: &str, target: &veyra_rbac::Target) -> Result<(), ApiError> {
        self.principal.require(permission, target)?;
        if self.mfa_required && matches!(&self.kind, Kind::User(_)) && veyra_rbac::MFA_REQUIRED.contains(&permission) && !self.mfa {
            return Err(Error::forbidden("this permission requires a second factor: turn it on under Security, or sign in through single sign-on that asks for one").into());
        }
        Ok(())
    }

    pub fn require_all<'a>(&self, permissions: impl IntoIterator<Item = &'a String> + Clone, target: &veyra_rbac::Target) -> Result<(), ApiError> {
        self.principal.require_all(permissions.clone(), target)?;
        if self.mfa_required && matches!(&self.kind, Kind::User(_)) && !self.mfa
            && permissions.into_iter().any(|p| veyra_rbac::MFA_REQUIRED.contains(&p.as_str()))
        {
            return Err(Error::forbidden("granting this permission requires a second factor: turn it on under Security, or sign in through single sign-on that asks for one").into());
        }
        Ok(())
    }

    /// Identity to which idempotency keys belong. A workflow run keeps it across token exchanges.
    pub fn idempotency_scope(&self) -> String {
        match &self.kind {
            Kind::Ci(ci) => {
                let run = ci.claims.as_ref().map(|c| (c.run_id, c.run_attempt));
                format!("{}:{}:{run:?}", self.name, ci.project_id)
            }
            Kind::User(id) | Kind::Token(id) | Kind::Agent(id) => id.to_string(),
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

/// Where a request comes from, for a person to recognize their own.
pub struct Visitor {
    pub address: Option<IpAddr>,
    pub agent: String,
}

impl Visitor {
    pub fn address(&self) -> String {
        self.address.map(|a| a.to_string()).unwrap_or_default()
    }
}

impl FromRequestParts<App> for Visitor {
    type Rejection = Infallible;
    async fn from_request_parts(parts: &mut Parts, app: &App) -> Result<Self, Infallible> {
        let peer = parts.extensions.get::<ConnectInfo<SocketAddr>>().map(|c| c.0.ip());
        let agent = parts.headers.get(header::USER_AGENT).and_then(|v| v.to_str().ok()).unwrap_or_default();
        Ok(Self { address: crate::middleware::client(&parts.headers, peer, app.trust_proxy), agent: agent.chars().take(300).collect() })
    }
}

/// Guards requests that carry a password or a code: right origin, password login on, few attempts.
pub struct Attempt(pub Visitor);

impl FromRequestParts<App> for Attempt {
    type Rejection = ApiError;
    async fn from_request_parts(parts: &mut Parts, app: &App) -> Result<Self, ApiError> {
        if !app.password_login {
            return Err(Error::NotFound("route").into());
        }
        let origin = parts.headers.get(header::ORIGIN).and_then(|v| v.to_str().ok());
        if parts.method != Method::GET && origin != Some(&app.public_url) {
            return Err(Error::forbidden("cross-origin request refused").into());
        }
        let Ok(visitor) = Visitor::from_request_parts(parts, app).await;
        if visitor.address.is_some_and(|ip| !app.attempts().admit(ip)) {
            return Err(Error::forbidden("too many attempts, wait a minute").into());
        }
        Ok(Self(visitor))
    }
}

/// The person and their session, for what a token must not do: approve another, or change how its person signs in.
pub fn in_browser(app: &App, caller: &Caller, headers: &HeaderMap) -> Result<(Uuid, String), ApiError> {
    let session = cookie(headers, &app.cookie_name("session")).filter(|_| !headers.contains_key(header::AUTHORIZATION));
    Ok((caller.user_id()?, session.ok_or_else(|| Error::forbidden("do this in the browser"))?))
}

impl FromRequestParts<App> for Caller {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, app: &App) -> Result<Self, ApiError> {
        if let Some(c) = parts.extensions.get::<Caller>() {
            return Ok(c.clone());
        }
        let mcp = parts.extensions.get::<ViaMcp>().copied();
        let mut write = mcp.is_some_and(|m| m.write);
        let mut principal = if let Some(token) = bearer(&parts.headers).map(str::to_owned) {
            if token.starts_with(veyra_auth::TOKEN_PREFIX) {
                veyra_auth::token_principal(app.db(), &token).await?
            } else if token.starts_with(veyra_auth::ORGANIZATION_TOKEN_PREFIX) {
                veyra_auth::organization_principal(app.db(), &token).await?
            } else if token.starts_with(veyra_auth::CONNECTION_PREFIX) {
                // Given for the MCP server, so it opens nothing else.
                mcp.ok_or(Error::Unauthorized)?;
                let (principal, may_write) = veyra_auth::connection_principal(app.db(), &token).await?;
                write &= may_write;
                principal
            } else if token.starts_with(veyra_auth::POLICY_TOKEN_PREFIX) {
                // `guard` puts the caller in place once the policy agreed. Where it does not run, nothing is allowed.
                return Err(Error::Unauthorized.into());
            } else {
                veyra_auth::ci_principal(app.db(), &token).await?
            }
        } else {
            let session = cookie(&parts.headers, &app.cookie_name("session")).ok_or(Error::Unauthorized)?;
            // Previews may share this site's domain, where SameSite does not help.
            let safe = matches!(parts.method, Method::GET | Method::HEAD);
            let origin = parts.headers.get(header::ORIGIN).and_then(|v| v.to_str().ok());
            if !safe && origin != Some(&app.public_url) {
                return Err(Error::forbidden("cross-origin request refused").into());
            }
            veyra_auth::user_principal(app.db(), &session).await?
        };
        if mcp.is_some() {
            veyra_auth::limit_agent(app.db(), &mut principal.grants, write).await?;
        }
        Ok(Self::remember(parts, app, principal))
    }
}

impl Caller {
    /// For whatever handles the request next.
    pub fn remember(parts: &mut Parts, app: &App, principal: Principal) -> Self {
        let request_id = parts.extensions.get::<RequestId>().map_or_else(Uuid::new_v4, |r| r.0);
        let caller = Caller { principal, request_id, mfa_required: app.cluster_admin_mfa };
        parts.extensions.insert(caller.clone());
        caller
    }
}
