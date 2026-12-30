//! Tokens for tools that manage an organization's projects, such as Terraform.
use crate::{App, error::Result, extract::Caller};
use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use chrono::{DateTime, Utc};
use veyra_core::{
    Error,
    crypto::{random_token, sha256_hex},
    policy::Ttl,
};
use veyra_database::audit;
use veyra_rbac::{self as rbac, Target};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::FromRow;
use utoipa::ToSchema;
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;

pub fn router() -> OpenApiRouter<App> {
    OpenApiRouter::new().routes(routes!(list, create)).routes(routes!(revoke))
}

#[derive(FromRow, Serialize, ToSchema)]
struct OrganizationToken {
    id: Uuid,
    organization_id: Uuid,
    name: String,
    permissions: Vec<String>,
    expires_at: DateTime<Utc>,
    revoked_at: Option<DateTime<Utc>>,
    last_used_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
}

#[utoipa::path(get, path = "/organizations/{id}/tokens", responses((status = 200, body = Vec<OrganizationToken>)))]
async fn list(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>) -> Result<Json<Vec<OrganizationToken>>> {
    caller.require(rbac::ROLES_MANAGE, &Target::organization(id))?;
    let rows = sqlx::query_as("select * from organization_tokens where organization_id = $1 order by created_at").bind(id);
    Ok(Json(rows.fetch_all(app.db()).await?))
}

#[derive(Deserialize, ToSchema)]
struct NewOrganizationToken {
    name: String,
    /// Those for projects, applications and blueprints, `organization.read` and `cluster.read`.
    permissions: Vec<String>,
    /// At most `8760h`.
    expires_in: Ttl,
}

#[derive(Serialize, ToSchema)]
struct CreatedOrganizationToken {
    #[serde(flatten)]
    details: OrganizationToken,
    /// Shown only now.
    token: String,
}

/// A bearer token that keeps working when the person who made it leaves.
#[utoipa::path(post, path = "/organizations/{id}/tokens", responses((status = 201, body = CreatedOrganizationToken)))]
async fn create(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>, Json(b): Json<NewOrganizationToken>) -> Result<(StatusCode, Json<CreatedOrganizationToken>)> {
    let target = Target::organization(id);
    caller.require(rbac::ROLES_MANAGE, &target)?;
    if b.name.trim().is_empty() {
        return Err(Error::invalid("name cannot be empty").into());
    }
    if b.expires_in > Ttl::hours(8760) {
        return Err(Error::invalid("expires_in cannot exceed 8760h").into());
    }
    if b.permissions.is_empty() {
        return Err(Error::invalid("permissions cannot be empty").into());
    }
    rbac::validate(&b.permissions, rbac::TOKEN_ALLOWED)?;
    caller.require_all(&b.permissions, &target)?;
    let token = random_token(veyra_auth::ORGANIZATION_TOKEN_PREFIX);
    let mut tx = app.db().begin().await?;
    let details: OrganizationToken = sqlx::query_as(
        "insert into organization_tokens (organization_id, name, token_hash, permissions, expires_at) values ($1, $2, $3, $4, $5) returning *",
    )
    .bind(id)
    .bind(b.name.trim())
    .bind(sha256_hex(&token))
    .bind(&b.permissions)
    .bind(Utc::now() + b.expires_in.duration())
    .fetch_one(&mut *tx)
    .await?;
    audit(&mut tx, id, &caller.name, "organization_token.create", ("organization_token", details.id),
        json!({"name": details.name, "permissions": b.permissions})).await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(CreatedOrganizationToken { details, token })))
}

#[utoipa::path(delete, path = "/organization-tokens/{id}", responses((status = 204)))]
async fn revoke(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>) -> Result<StatusCode> {
    let mut tx = app.db().begin().await?;
    let organization: Option<Uuid> = sqlx::query_scalar(
        "update organization_tokens set revoked_at = coalesce(revoked_at, now()) where id = $1 returning organization_id",
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?;
    let organization = organization.ok_or(Error::NotFound("resource"))?;
    // Refusing drops the transaction, and the change with it.
    caller.require(rbac::ROLES_MANAGE, &Target::organization(organization))?;
    audit(&mut tx, organization, &caller.name, "organization_token.revoke", ("organization_token", id), json!({})).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}
