//! Tokens for agents that belong to nobody in particular. A role bounds each, and a policy judges every request.
use crate::{App, error::Result, extract::Caller, guard};
use axum::{
    Json,
    extract::{Path, State},
    http::{Method, StatusCode},
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::FromRow;
use utoipa::ToSchema;
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;
use veyra_auth::{POLICY_TOKEN_PREFIX, policy};
use veyra_core::{
    Error,
    crypto::{random_token, sha256_hex},
    policy::Ttl,
};
use veyra_database::audit;
use veyra_rbac::{self as rbac, Target};

pub fn router() -> OpenApiRouter<App> {
    OpenApiRouter::new().routes(routes!(list, create)).routes(routes!(check)).routes(routes!(revoke))
}

#[derive(FromRow, Serialize, ToSchema)]
struct PolicyToken {
    id: Uuid,
    organization_id: Uuid,
    role_id: Uuid,
    name: String,
    description: String,
    /// Rego, without a package line.
    policy: String,
    created_by: String,
    expires_at: DateTime<Utc>,
    last_used_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
}

#[utoipa::path(get, path = "/organizations/{id}/policy-tokens", responses((status = 200, body = Vec<PolicyToken>)))]
async fn list(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>) -> Result<Json<Vec<PolicyToken>>> {
    caller.require(rbac::ROLES_MANAGE, &Target::organization(id))?;
    let rows = sqlx::query_as("select * from policy_tokens where organization_id = $1 order by created_at").bind(id);
    Ok(Json(rows.fetch_all(app.db()).await?))
}

#[derive(Deserialize, ToSchema)]
struct NewPolicyToken {
    name: String,
    #[serde(default)]
    description: String,
    /// The most it can ever do. What needs a second factor is left out.
    role_id: Uuid,
    /// Rego that defines `allow`. It cannot be changed later.
    policy: String,
    /// Defaults to `2160h`, and is at most `8760h`.
    expires_in: Option<Ttl>,
}

#[derive(Serialize, ToSchema)]
struct CreatedPolicyToken {
    #[serde(flatten)]
    details: PolicyToken,
    /// Shown only now.
    token: String,
}

/// A role that the caller may hand to an agent.
async fn role(app: &App, caller: &Caller, organization: Uuid, role: Uuid) -> Result<String> {
    let target = Target::organization(organization);
    caller.require(rbac::ROLES_MANAGE, &target)?;
    let name: Option<String> = sqlx::query_scalar("select name from roles where id = $1 and organization_id = $2").bind(role).bind(organization).fetch_optional(app.db()).await?;
    let name = name.ok_or(Error::NotFound("role"))?;
    if name == rbac::OWNER {
        return Err(Error::invalid("an agent cannot be an Owner").into());
    }
    let permissions = rbac::effective_permissions(&mut *app.db().acquire().await?, role).await?;
    caller.require_all(&permissions, &target)?;
    Ok(name)
}

#[utoipa::path(post, path = "/organizations/{id}/policy-tokens", responses((status = 201, body = CreatedPolicyToken)))]
async fn create(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>, Json(b): Json<NewPolicyToken>) -> Result<(StatusCode, Json<CreatedPolicyToken>)> {
    let role = role(&app, &caller, id, b.role_id).await?;
    let name = b.name.trim();
    if name.is_empty() || name.chars().count() > 100 || name.chars().any(char::is_control) {
        return Err(Error::invalid("name must have 1 to 100 characters").into());
    }
    if b.description.chars().count() > 1024 {
        return Err(Error::invalid("description cannot be longer than 1024 characters").into());
    }
    let expires_in = b.expires_in.unwrap_or(Ttl::hours(2160));
    if expires_in > Ttl::hours(8760) {
        return Err(Error::invalid("expires_in cannot exceed 8760h").into());
    }
    policy::check(&b.policy)?;
    let token = random_token(POLICY_TOKEN_PREFIX);
    let mut tx = app.db().begin().await?;
    let details: PolicyToken = sqlx::query_as(
        "insert into policy_tokens (organization_id, role_id, name, description, policy, token_hash, created_by, expires_at) values ($1, $2, $3, $4, $5, $6, $7, $8) returning *",
    )
    .bind(id)
    .bind(b.role_id)
    .bind(name)
    .bind(b.description.trim())
    .bind(&b.policy)
    .bind(sha256_hex(&token))
    .bind(&caller.name)
    .bind(Utc::now() + expires_in.duration())
    .fetch_one(&mut *tx)
    .await?;
    audit(&mut tx, id, &caller.name, "policy_token.create", ("policy_token", details.id), json!({"name": name, "role": role, "policy": b.policy})).await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(CreatedPolicyToken { details, token })))
}

#[utoipa::path(delete, path = "/policy-tokens/{id}", responses((status = 204)))]
async fn revoke(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>) -> Result<StatusCode> {
    let mut tx = app.db().begin().await?;
    let gone: Option<(Uuid, String)> = sqlx::query_as("delete from policy_tokens where id = $1 returning organization_id, name").bind(id).fetch_optional(&mut *tx).await?;
    let (organization, name) = gone.ok_or(Error::NotFound("resource"))?;
    // Refusing drops the transaction, and the change with it.
    caller.require(rbac::ROLES_MANAGE, &Target::organization(organization))?;
    audit(&mut tx, organization, &caller.name, "policy_token.revoke", ("policy_token", id), json!({"name": name})).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize, ToSchema)]
struct Rehearsal {
    policy: String,
    role_id: Uuid,
    /// Such as `POST`.
    method: String,
    /// Below `/api/v1`, such as `/environments/{id}/deploy`.
    path: String,
    #[serde(default)]
    #[schema(value_type = Object)]
    body: Value,
}

#[derive(Serialize, ToSchema)]
struct Verdict {
    /// What the policy says. The role must allow it too.
    allowed: bool,
    /// What the policy was told in `input.veyra_metadata`.
    veyra_metadata: guard::About,
}

/// Tries a policy on a request without sending it.
#[utoipa::path(post, path = "/organizations/{id}/policy-tokens/check", responses((status = 200, body = Verdict)))]
async fn check(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>, Json(b): Json<Rehearsal>) -> Result<Json<Verdict>> {
    role(&app, &caller, id, b.role_id).await?;
    policy::check(&b.policy)?;
    let method = Method::from_bytes(b.method.to_uppercase().as_bytes()).map_err(|_| Error::invalid("method must be one such as GET or POST"))?;
    let agent = veyra_auth::agent(app.db(), Uuid::nil(), id, "check".into(), b.policy, b.role_id).await?;
    let (allowed, veyra_metadata) = guard::rehearse(&app, &agent, method, b.path.trim_start_matches("/api/v1"), b.body).await?;
    Ok(Json(Verdict { allowed, veyra_metadata }))
}
