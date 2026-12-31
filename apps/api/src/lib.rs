pub mod error;
mod extract;
mod guard;
mod mcp;
mod metrics;
mod middleware;
mod routes;
mod skills;

use axum::{
    Router,
    extract::DefaultBodyLimit,
    http::{HeaderValue, header},
    middleware::{from_fn, from_fn_with_state},
    routing::get,
};
use veyra_auth::oidc::{Issuer, Login};
use veyra_environment::Engine;
use middleware::Limiter;
use sqlx::PgPool;
use std::sync::Arc;
use tower_http::{services::{ServeDir, ServeFile}, set_header::SetResponseHeaderLayer};
use utoipa_axum::router::OpenApiRouter;

pub struct Inner {
    pub engine: Engine,
    /// Single sign-on, if an identity provider is configured.
    pub login: Option<Login>,
    pub password_login: bool,
    /// Asked of whoever creates the first account.
    pub setup_code: String,
    /// Managing clusters needs a session that began with a second factor.
    pub cluster_admin_mfa: bool,
    /// Only the API exchanges the installer's OAuth code.
    pub github_client_secret: Option<String>,
    pub github_oidc: Issuer,
    /// Audience GitHub workflows must request.
    pub ci_audience: String,
    pub public_url: String,
    pub webhook_secret: Option<String>,
    /// Take the client address from the last `X-Forwarded-For` entry.
    pub trust_proxy: bool,
    pub requests_per_minute: u32,
    pub static_dir: Option<String>,
}

/// Password attempts per minute and client address.
const ATTEMPTS: u32 = 20;

struct Shared {
    inner: Inner,
    requests: Limiter,
    attempts: Limiter,
}

#[derive(Clone)]
pub struct App(Arc<Shared>);

impl std::ops::Deref for App {
    type Target = Inner;
    fn deref(&self) -> &Inner {
        &self.0.inner
    }
}

impl App {
    pub fn new(inner: Inner) -> Self {
        let requests = Limiter::new(inner.requests_per_minute);
        Self(Arc::new(Shared { inner, requests, attempts: Limiter::new(ATTEMPTS) }))
    }
    pub fn db(&self) -> &PgPool {
        &self.engine.db
    }
    fn requests(&self) -> &Limiter {
        &self.0.requests
    }
    fn attempts(&self) -> &Limiter {
        &self.0.attempts
    }
}

pub fn router(app: App) -> Router {
    let idempotent = OpenApiRouter::new()
        .merge(routes::blueprints::router())
        .merge(routes::environments::router())
        .merge(routes::ci::operations())
        .layer(from_fn_with_state(app.clone(), middleware::idempotency));
    let (api, openapi) = OpenApiRouter::new()
        .merge(idempotent)
        .merge(routes::auth::router())
        .merge(routes::password::router())
        .merge(routes::devices::router())
        .merge(routes::oauth::router())
        .merge(routes::security::router())
        .merge(routes::organizations::router())
        .merge(routes::notifications::router())
        .merge(routes::projects::router())
        .merge(routes::shared::router())
        .merge(routes::tokens::router())
        .merge(routes::policies::router())
        .merge(routes::presets::router())
        .merge(routes::clusters::router())
        .merge(routes::agents::router())
        .merge(routes::rbac::router())
        .merge(routes::ci::management())
        .merge(routes::integrations::router())
        .split_for_parts();
    let mut openapi = openapi;
    openapi.info.title = "Veyra".into();
    openapi.servers = Some(vec![utoipa::openapi::Server::new("/api/v1")]);

    let api = api
        .route("/openapi.json", get(move || async move { axum::Json(openapi) }))
        // Closest to the routes, so that what a policy refuses is recorded like any other refusal.
        .layer(from_fn_with_state(app.clone(), guard::guard))
        .layer(from_fn_with_state(app.clone(), middleware::denials))
        .layer(from_fn_with_state(app.clone(), middleware::rate_limit))
        // Outside the limiter: a dropped webhook is a lost environment.
        .merge(routes::integrations::webhooks())
        .merge(routes::agents::connection())
        .fallback(|| async { error::ApiError(veyra_core::Error::NotFound("route")) })
        .layer(SetResponseHeaderLayer::if_not_present(header::CACHE_CONTROL, HeaderValue::from_static("no-store")));

    let mut root = Router::new()
        .merge(mcp::router(app.clone(), api.clone().with_state(app.clone())))
        .merge(routes::oauth::standard())
        .merge(skills::router())
        .nest("/api/v1", api)
        .route("/healthz", get(|| async { "ok" }))
        .route("/readyz", get(routes::ready));
    if let Some(dir) = &app.static_dir {
        let index = ServeFile::new(format!("{dir}/index.html"));
        root = root.fallback_service(ServeDir::new(dir).fallback(index));
    }
    if app.public_url.starts_with("https://") {
        // Not for subdomains: previews may live there without HTTPS.
        root = root.layer(SetResponseHeaderLayer::overriding(header::STRICT_TRANSPORT_SECURITY, HeaderValue::from_static("max-age=31536000")));
    }
    let fixed = |name, value| SetResponseHeaderLayer::overriding(name, HeaderValue::from_static(value));
    root.layer(DefaultBodyLimit::max(1 << 20))
        .layer(from_fn(middleware::trace))
        .layer(fixed(header::X_CONTENT_TYPE_OPTIONS, "nosniff"))
        .layer(fixed(header::REFERRER_POLICY, "same-origin"))
        .layer(fixed(
            header::CONTENT_SECURITY_POLICY,
            "default-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; frame-ancestors 'none'; base-uri 'none'; form-action 'self'",
        ))
        .with_state(app)
}

/// Where a one-time password link leads. The token sits in the fragment, which browsers do not send,
/// so it stays out of access logs.
pub fn link_url(public_url: &str, token: &str) -> String {
    format!("{public_url}/welcome#{token}")
}

/// Served on its own port, away from the public API.
pub fn metrics_router(db: PgPool) -> Router {
    Router::new().route("/metrics", get(metrics::metrics)).with_state(db)
}
