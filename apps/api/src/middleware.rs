use crate::{
    App,
    error::{ApiError, Denial, Result},
    extract::{Caller, RequestId},
};
use axum::{
    body::{Body, to_bytes},
    extract::{ConnectInfo, FromRequestParts, Request, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
};
use veyra_core::{Error, crypto::sha256_hex};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    net::{IpAddr, SocketAddr},
    sync::Mutex,
    time::Instant,
};
use tracing::{Instrument, info, info_span};
use uuid::Uuid;

/// Gives every request an id, a span and one log line.
pub async fn trace(mut request: Request, next: Next) -> Response {
    let id = Uuid::new_v4();
    request.extensions_mut().insert(RequestId(id));
    let (method, path) = (request.method().clone(), request.uri().path().to_owned());
    let span = info_span!("request", otel.name = %format!("{method} {path}"), %method, path, correlation_id = %id);
    async move {
        let started = Instant::now();
        let mut response = next.run(request).await;
        info!(status = response.status().as_u16(), ms = started.elapsed().as_millis() as u64, "handled");
        response.headers_mut().insert("x-request-id", HeaderValue::from_str(&id.to_string()).expect("uuid"));
        response
    }
    .instrument(span)
    .await
}

/// Fixed one-minute windows per client address.
// shortcut: counts per API replica, move to PostgreSQL or Redis if a global limit is needed.
pub struct Limiter {
    limit: u32,
    window: Mutex<(Instant, HashMap<IpAddr, u32>)>,
}

impl Limiter {
    pub fn new(limit: u32) -> Self {
        Self { limit, window: Mutex::new((Instant::now(), HashMap::new())) }
    }

    pub fn admit(&self, ip: IpAddr) -> bool {
        let mut w = self.window.lock().expect("limiter lock");
        if w.0.elapsed().as_secs() >= 60 {
            *w = (Instant::now(), HashMap::new());
        }
        let n = w.1.entry(ip).or_default();
        *n += 1;
        *n <= self.limit
    }
}

/// The caller's address: the peer, or what our own proxy says it is.
pub fn client(headers: &HeaderMap, peer: Option<IpAddr>, trust_proxy: bool) -> Option<IpAddr> {
    let forwarded = || {
        let header = headers.get_all("x-forwarded-for").iter().next_back()?;
        // Only the last entry was written by our own proxy.
        header.to_str().ok()?.rsplit(',').next()?.trim().parse().ok()
    };
    if trust_proxy { forwarded().or(peer) } else { peer }
}

pub async fn rate_limit(State(app): State<App>, request: Request, next: Next) -> Response {
    let peer = request.extensions().get::<ConnectInfo<SocketAddr>>().map(|c| c.0.ip());
    if client(request.headers(), peer, app.trust_proxy).is_some_and(|ip| !app.requests().admit(ip)) {
        let body = json!({"error": {"code": "rate_limited", "message": "too many requests"}});
        return (StatusCode::TOO_MANY_REQUESTS, [("retry-after", "60")], axum::Json(body)).into_response();
    }
    next.run(request).await
}

/// Records what was refused for lack of a permission. Repeats within the hour are left out, as a
/// page left open asks again every few seconds.
pub async fn denials(State(app): State<App>, request: Request, next: Next) -> Response {
    let what = format!("{} {}", request.method(), request.uri().path());
    let response = next.run(request).await;
    if let Some(d) = response.extensions().get::<Denial>() {
        let saved = sqlx::query(
            "insert into audit_logs (organization_id, actor, action, resource_type, resource_id, metadata)
             select $1, $2, 'access.refuse', 'request', $3, jsonb_build_object('reason', $4::text)
             where not exists (select 1 from audit_logs where organization_id = $1 and actor = $2 and action = 'access.refuse'
                 and resource_id = $3 and created_at > now() - interval '1 hour')",
        );
        if let Err(e) = saved.bind(d.organization).bind(&d.actor).bind(&what).bind(&d.message).execute(app.db()).await {
            tracing::error!("recording a refusal: {e:#}");
        }
    }
    response
}

/// With an `Idempotency-Key`, a repeated POST returns the first response instead of acting again.
pub async fn idempotency(State(app): State<App>, request: Request, next: Next) -> Result<Response> {
    let key = request.headers().get("idempotency-key").and_then(|v| v.to_str().ok()).map(str::to_owned);
    let Some(key) = key.filter(|_| request.method() == Method::POST) else {
        return Ok(next.run(request).await);
    };
    if key.is_empty() || key.len() > 200 {
        return Err(Error::invalid("Idempotency-Key must have 1 to 200 characters").into());
    }
    let (mut parts, body) = request.into_parts();
    let caller = Caller::from_request_parts(&mut parts, &app).await?;
    let body = to_bytes(body, 1 << 20).await.map_err(|_| Error::invalid("request body is too large"))?;
    let hash = sha256_hex(&format!("{}\n{}", parts.uri, String::from_utf8_lossy(&body)));
    let scope = caller.idempotency_scope();

    let fresh = sqlx::query(
        "insert into idempotency_keys (principal, key, request_hash) values ($1, $2, $3) on conflict do nothing",
    )
    .bind(&scope)
    .bind(&key)
    .bind(&hash)
    .execute(app.db())
    .await?
    .rows_affected()
        == 1;
    if !fresh {
        let (known, status, response): (String, Option<i32>, Option<Value>) = sqlx::query_as(
            "select request_hash, status, response from idempotency_keys where principal = $1 and key = $2",
        )
        .bind(&scope)
        .bind(&key)
        .fetch_one(app.db())
        .await?;
        if known != hash {
            return Err(Error::invalid("Idempotency-Key was used for a different request").into());
        }
        let status = status.and_then(|s| StatusCode::from_u16(s as u16).ok());
        let Some(status) = status else {
            return Err(Error::conflict("the first request with this Idempotency-Key is still running").into());
        };
        return Ok((status, axum::Json(response)).into_response());
    }

    // In a task of its own: if the client hangs up, the outcome is still recorded.
    let task = async move {
        let response = next.run(Request::from_parts(parts, Body::from(body))).await;
        let (parts, body) = response.into_parts();
        let body = to_bytes(body, usize::MAX).await.map_err(anyhow::Error::from)?;
        // Only success is remembered; anything else may be tried again with the same key.
        if parts.status.is_success() {
            sqlx::query("update idempotency_keys set status = $3, response = $4 where principal = $1 and key = $2")
                .bind(&scope)
                .bind(&key)
                .bind(i32::from(parts.status.as_u16()))
                .bind(serde_json::from_slice::<Value>(&body).ok())
        } else {
            sqlx::query("delete from idempotency_keys where principal = $1 and key = $2").bind(&scope).bind(&key)
        }
        .execute(app.db())
        .await?;
        Ok::<_, ApiError>(Response::from_parts(parts, Body::from(body)))
    };
    tokio::spawn(task.in_current_span()).await.map_err(anyhow::Error::from)?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limiter_counts_per_address() {
        let l = Limiter::new(2);
        let [a, b]: [IpAddr; 2] = ["10.0.0.1".parse().unwrap(), "10.0.0.2".parse().unwrap()];
        assert!(l.admit(a) && l.admit(a) && !l.admit(a) && l.admit(b));
    }
}
