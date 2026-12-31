//! What AI agents ask of the API: judged by the policy of their token, and written down.
use crate::{
    App,
    error::{ApiError, Result},
    extract::{Caller, ViaMcp, bearer},
    routes::ci,
};
use axum::{
    body::{Body, to_bytes},
    extract::{FromRequestParts, Request, State},
    http::{HeaderMap, Method, StatusCode, header, request::Parts},
    middleware::Next,
    response::{IntoResponse, Response},
};
use serde::Serialize;
use serde_json::{Value, json};
use sqlx::FromRow;
use utoipa::ToSchema;
use uuid::Uuid;
use veyra_auth::{Agent, Kind, POLICY_TOKEN_PREFIX, Principal};
use veyra_core::Error;

/// By which a skill tells its name. It is taken at its word, so it describes and never permits.
const SKILL: &str = "x-veyra-skill";

/// What a request is about, looked up by the ids in it. Policies see it as `veyra_metadata`.
#[derive(FromRow, Serialize, ToSchema, Default, Debug)]
#[sqlx(default)]
pub struct About {
    pub organization_id: Option<Uuid>,
    pub project_id: Option<Uuid>,
    pub application_id: Option<Uuid>,
    pub environment_id: Option<Uuid>,
    pub environment_name: Option<String>,
    /// `pull_request`, `branch`, `workflow`, `manual` or `scheduled`.
    pub environment_source: Option<String>,
    pub environment_branch: Option<String>,
    pub blueprint_id: Option<Uuid>,
    pub cluster_id: Option<Uuid>,
}

/// The parts of the path, as the router will read them.
fn segments(path: &str) -> Result<Vec<String>> {
    path.trim_start_matches('/').split('/').map(|s| Ok(decode(s).ok_or_else(|| Error::invalid("the address is not readable"))?)).collect()
}

fn decode(s: &str) -> Option<String> {
    let (mut out, mut bytes) = (Vec::new(), s.bytes());
    while let Some(b) = bytes.next() {
        out.push(if b == b'%' {
            let hex = [bytes.next()?, bytes.next()?];
            u8::from_str_radix(std::str::from_utf8(&hex).ok().filter(|h| !h.starts_with('+'))?, 16).ok()?
        } else {
            b
        });
    }
    String::from_utf8(out).ok()
}

/// `None` if the ids lead nowhere, or to something no policy can be told about.
async fn about(app: &App, caller: &Caller, parts: &Parts, path: &[String], body: &Value) -> Result<Option<About>> {
    // A policy compares ids as text, so there may be only one way to write one.
    if path.iter().any(|s| Uuid::parse_str(s).is_ok_and(|id| id.to_string() != *s)) {
        return Ok(None);
    }
    let first = path.first().map_or("", String::as_str);
    if first == "ci" && path.get(1).is_some_and(|s| s == "environments") {
        let (a, e) = match ci::about(app, caller, parts, body).await {
            Ok(found) => found,
            Err(ApiError(Error::NotFound(_) | Error::Invalid(_) | Error::Conflict(_))) => return Ok(None),
            Err(e) => return Err(e),
        };
        let mut about = About { organization_id: Some(a.organization_id), project_id: Some(a.project_id), application_id: Some(a.id), ..Default::default() };
        if let Some(e) = e {
            about.environment_id = Some(e.id);
            about.environment_name = Some(e.name);
            about.environment_source = Some(e.source_type);
            about.environment_branch = Some(e.source_branch);
            about.cluster_id = Some(e.cluster_id);
        }
        return Ok(Some(about));
    }
    let Some(id) = path.get(1).and_then(|s| Uuid::parse_str(s).ok()) else {
        let named = |v: &str| Uuid::parse_str(v).ok();
        let query = parts.uri.query().unwrap_or_default().split('&').find_map(|p| p.strip_prefix("organization_id=")).and_then(named);
        let organization_id = query.or_else(|| body["organization_id"].as_str().and_then(named));
        return Ok(Some(About { organization_id, ..Default::default() }));
    };
    const ENVIRONMENT: &str = "e.organization_id, e.project_id, e.application_id, e.id as environment_id, e.name as environment_name,
        e.source_type as environment_source, e.source_branch as environment_branch, e.cluster_id";
    let sql = match first {
        "organizations" => "select id as organization_id from organizations where id = $1".to_owned(),
        "projects" => "select organization_id, id as project_id, cluster_id from projects where id = $1".into(),
        "applications" => "select organization_id, project_id, id as application_id from applications where id = $1".into(),
        "blueprints" => "select organization_id, project_id, application_id, id as blueprint_id from blueprints where id = $1".into(),
        "clusters" => "select organization_id, id as cluster_id from clusters where id = $1".into(),
        "environments" => format!("select {ENVIRONMENT} from environments e where e.id = $1"),
        "deployments" => format!("select {ENVIRONMENT} from deployments d join environments e on e.id = d.environment_id where d.id = $1"),
        _ => return Ok(None),
    };
    Ok(sqlx::query_as(sqlx::AssertSqlSafe(sql)).bind(id).fetch_optional(app.db()).await?)
}

/// Whether a policy lets a request pass, and what it was told about it.
pub async fn judge(app: &App, agent: &Agent, caller: &Caller, parts: &Parts, body: &Value) -> Result<(bool, About)> {
    let path = segments(parts.uri.path())?;
    let found = about(app, caller, parts, &path, body).await?;
    let Some(mut about) = found.filter(|a| a.organization_id.is_none_or(|o| o == agent.organization_id)) else {
        return Ok((false, About { organization_id: Some(agent.organization_id), ..Default::default() }));
    };
    about.organization_id = Some(agent.organization_id);
    let input = json!({
        "request": {"method": parts.method.as_str(), "path": path, "body": body},
        "veyra_metadata": about,
        "token": {"id": agent.id, "name": agent.name},
    });
    Ok((veyra_auth::policy::allows(agent.policy.clone(), input).await, about))
}

/// A request to try a policy on, before any token has it.
pub async fn rehearse(app: &App, agent: &Agent, method: Method, path: &str, body: Value) -> Result<(bool, About)> {
    let request = Request::builder().method(method).uri(path).body(()).map_err(|_| Error::invalid("path must look like /environments/<id>/deploy"))?;
    let mut parts = request.into_parts().0;
    let caller = Caller::remember(&mut parts, app, agent.principal.clone());
    judge(app, agent, &caller, &parts, &body).await
}

/// A skill's name, if the request came from one.
pub fn skill(headers: &HeaderMap) -> Option<String> {
    let name = headers.get(SKILL)?.to_str().ok()?;
    veyra_core::skills::is_name(name).then(|| name.to_owned())
}

pub struct Record<'a> {
    pub organization: Uuid,
    pub caller: &'a Principal,
    pub source: &'static str,
    pub skill: Option<String>,
    pub action: String,
    /// Looking is written down once a minute, as an agent that waits asks every few seconds.
    pub looks: bool,
    pub status: u16,
    pub message: String,
    pub about: About,
}

pub async fn record(app: &App, r: Record<'_>) {
    let (user, token) = match r.caller.kind {
        Kind::User(id) => (Some(id), None),
        Kind::Agent(id) => (None, Some(id)),
        _ => (None, None),
    };
    let denied = matches!(r.status, 401 | 403);
    let saved = sqlx::query(
        "insert into agent_activity (organization_id, actor, user_id, policy_token_id, source, skill, action, denied, status, message, project_id, environment_id, target)
         select $1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13
         where not $14 or not exists (select 1 from agent_activity where organization_id = $1 and actor = $2 and source = $5 and action = $7 and denied = $8
             and skill is not distinct from $6 and environment_id is not distinct from $12 and created_at > now() - interval '1 minute')",
    )
    .bind(r.organization)
    .bind(&r.caller.name)
    .bind(user)
    .bind(token)
    .bind(r.source)
    .bind(r.skill)
    .bind(r.action)
    .bind(denied)
    .bind(i32::from(r.status))
    .bind(r.message)
    .bind(r.about.project_id)
    .bind(r.about.environment_id)
    .bind(r.about.environment_name.unwrap_or_default())
    .bind(r.looks)
    .execute(app.db())
    .await;
    if let Err(e) = saved {
        tracing::error!("recording what an agent did: {e:#}");
    }
}

pub async fn guard(State(app): State<App>, request: Request, next: Next) -> Result<Response> {
    let token = bearer(request.headers()).filter(|t| t.starts_with(POLICY_TOKEN_PREFIX)).map(str::to_owned);
    let mcp = request.extensions().get::<ViaMcp>().copied();
    let skill = skill(request.headers());
    let source = match (&token, mcp, &skill) {
        (_, Some(_), _) => "mcp",
        (Some(_), None, _) => "policy",
        (None, None, Some(_)) => "skill",
        (None, None, None) => return Ok(next.run(request).await),
    };
    let (mut parts, body) = request.into_parts();
    let body = to_bytes(body, 1 << 20).await.map_err(|_| Error::invalid("request body is too large"))?;
    let read = if body.is_empty() { Some(Value::Null) } else { serde_json::from_slice(&body).ok() };

    let (caller, about, body) = match token {
        Some(token) => {
            let agent = veyra_auth::agent_principal(app.db(), &token).await?;
            let mut principal = agent.principal.clone();
            if let Some(m) = mcp {
                veyra_auth::limit_agent(app.db(), &mut principal.grants, m.write).await?;
            }
            let caller = Caller::remember(&mut parts, &app, principal);
            let (allowed, about) = match &read {
                Some(body) => judge(&app, &agent, &caller, &parts, body).await?,
                None => (false, About { organization_id: Some(agent.organization_id), ..Default::default() }),
            };
            if !allowed {
                let message = "the policy of this token does not allow this request".to_owned();
                let record_of = Record {
                    organization: agent.organization_id, caller: &caller, source, skill, action: action(&parts, mcp), looks: false,
                    status: 403, message: message.clone(), about,
                };
                record(&app, record_of).await;
                return Err(Error::Denied { message, organization: agent.organization_id, actor: caller.name.clone() }.into());
            }
            // Written anew, so that the handler cannot read something else than the policy did.
            let body = read.filter(|v| !v.is_null()).map_or_else(Body::empty, |v| Body::from(v.to_string()));
            parts.headers.remove(header::CONTENT_LENGTH);
            (caller, about, body)
        }
        None => {
            let caller = Caller::from_request_parts(&mut parts, &app).await?;
            let path = segments(parts.uri.path())?;
            let about = about(&app, &caller, &parts, &path, read.as_ref().unwrap_or(&Value::Null)).await?.unwrap_or_default();
            (caller, about, Body::from(body))
        }
    };
    let (action, looks) = (action(&parts, mcp), matches!(parts.method, Method::GET | Method::HEAD));
    // Loading a skill is recorded by its own endpoint, with what was loaded.
    let own = source == "skill" && action.contains("/skills");
    let response = next.run(Request::from_parts(parts, body)).await;
    let status = response.status();
    // Whoever has nothing there gets a 404, and leaves no trace in someone else's organization.
    if let Some(organization) = about.organization_id.filter(|_| !own && !matches!(status, StatusCode::NOT_FOUND | StatusCode::UNAUTHORIZED))
        && caller.grants.0.iter().any(|g| g.organization_id == organization)
    {
        let message = response.extensions().get::<crate::error::Denial>().map(|d| d.message.clone()).unwrap_or_default();
        record(&app, Record { organization, caller: &caller, source, skill, action, looks, status: status.as_u16(), message, about }).await;
    }
    Ok(response.into_response())
}

/// The tool's name, or the endpoint without its ids.
fn action(parts: &Parts, mcp: Option<ViaMcp>) -> String {
    if let Some(m) = mcp {
        return m.tool.into();
    }
    let path: Vec<&str> = parts.uri.path().split('/').map(|s| if Uuid::parse_str(s).is_ok() { "{id}" } else { s }).collect();
    format!("{} {}", parts.method, path.join("/")).chars().take(200).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_are_read_like_the_router_does() {
        assert_eq!(segments("/environments/%61b/deploy").unwrap(), ["environments", "ab", "deploy"]);
        assert_eq!(segments("/a//b").unwrap(), ["a", "", "b"]);
        assert!(segments("/a/%zz").is_err() && segments("/a/%f").is_err() && segments("/a/%+1").is_err() && segments("/a/%ff").is_err());
    }
}
