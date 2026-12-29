use super::InOrganization;
use crate::{App, error::Result, extract::Caller};
use axum::{
    Json,
    extract::{Path, Query, State},
    http::StatusCode,
};
use chrono::{DateTime, Utc};
use eph_core::Error;
use eph_database::audit;
use eph_rbac::{self as rbac, Target};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{FromRow, PgConnection};
use utoipa::ToSchema;
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;

pub fn router() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(permissions))
        .routes(routes!(list, create))
        .routes(routes!(update, remove))
        .routes(routes!(assignments, assign))
        .routes(routes!(unassign))
}

/// A scope inside `organization`; fails if the scope belongs to another one.
pub async fn target(db: &mut PgConnection, organization: Uuid, scope_type: &str, id: Uuid) -> Result<Target> {
    let t = match scope_type {
        "organization" => Target::organization(id),
        "project" => super::project(db, id).await?.1,
        "application" => super::application(db, id).await?.1,
        "environment" => super::environment(db, id).await?.1,
        _ => return Err(Error::invalid("unknown scope_type").into()),
    };
    if t.organization != organization {
        return Err(Error::NotFound("scope").into());
    }
    Ok(t)
}

/// Run after removing something, before committing.
pub async fn keep_an_owner(db: &mut PgConnection, organization: Uuid) -> Result<()> {
    // The lock makes two owners removing each other take turns.
    sqlx::query("select 1 from organizations where id = $1 for update").bind(organization).execute(&mut *db).await?;
    let owned: bool = sqlx::query_scalar(
        "select exists (select 1 from role_assignments a join roles r on r.id = a.role_id
         where a.organization_id = $1 and a.scope_type = 'organization' and a.user_id is not null
           and r.builtin and r.name = $2)",
    )
    .bind(organization)
    .bind(rbac::OWNER)
    .fetch_one(db)
    .await?;
    if owned { Ok(()) } else { Err(Error::conflict("an organization needs at least one owner").into()) }
}

#[utoipa::path(get, path = "/permissions", responses((status = 200, body = Vec<String>)))]
async fn permissions(_: Caller) -> Json<Vec<&'static str>> {
    Json(rbac::ALL.to_vec())
}

#[derive(FromRow, Serialize, ToSchema)]
struct Role {
    id: Uuid,
    organization_id: Uuid,
    name: String,
    description: String,
    builtin: bool,
    parent_role_id: Option<Uuid>,
    /// Its own permissions, without inherited ones.
    permissions: Vec<String>,
}

async fn role(db: &mut PgConnection, id: Uuid) -> Result<Role> {
    let role = sqlx::query_as(
        "select *, array(select permission from role_permissions where role_id = roles.id order by 1) as permissions
         from roles where id = $1 for update",
    )
    .bind(id)
    .fetch_optional(db)
    .await?;
    Ok(role.ok_or(Error::NotFound("resource"))?)
}

#[utoipa::path(get, path = "/roles", params(InOrganization), responses((status = 200, body = Vec<Role>)))]
async fn list(State(app): State<App>, caller: Caller, Query(q): Query<InOrganization>) -> Result<Json<Vec<Role>>> {
    caller.require(rbac::ROLES_MANAGE, &Target::organization(q.organization_id))?;
    let rows = sqlx::query_as(
        "select *, array(select permission from role_permissions where role_id = roles.id order by 1) as permissions
         from roles where organization_id = $1 order by builtin desc, name",
    )
    .bind(q.organization_id)
    .fetch_all(app.db())
    .await?;
    Ok(Json(rows))
}

#[derive(Deserialize, ToSchema)]
struct NewRole {
    organization_id: Uuid,
    name: String,
    #[serde(default)]
    description: String,
    permissions: Vec<String>,
    /// Inherit everything this role has.
    parent_role_id: Option<Uuid>,
}

async fn set_permissions(db: &mut PgConnection, role: Uuid, permissions: &[String]) -> Result<()> {
    sqlx::query("delete from role_permissions where role_id = $1").bind(role).execute(&mut *db).await?;
    sqlx::query("insert into role_permissions (role_id, permission) select distinct $1::uuid, unnest($2::text[])")
        .bind(role)
        .bind(permissions)
        .execute(db)
        .await?;
    Ok(())
}

#[utoipa::path(post, path = "/roles", responses((status = 201, body = Role)))]
async fn create(State(app): State<App>, caller: Caller, Json(b): Json<NewRole>) -> Result<(StatusCode, Json<Role>)> {
    let org = Target::organization(b.organization_id);
    caller.require(rbac::ROLES_MANAGE, &org)?;
    caller.require(rbac::PERMISSIONS_MANAGE, &org)?;
    rbac::validate(&b.permissions, rbac::ALL)?;
    let mut tx = app.db().begin().await?;
    let id: Uuid = sqlx::query_scalar(
        "insert into roles (organization_id, name, description, parent_role_id) values ($1, $2, $3, $4) returning id",
    )
    .bind(b.organization_id)
    .bind(&b.name)
    .bind(&b.description)
    .bind(b.parent_role_id)
    .fetch_one(&mut *tx)
    .await?;
    set_permissions(&mut tx, id, &b.permissions).await?;
    caller.grants.require_all(&rbac::effective_permissions(&mut tx, id).await?, &org)?;
    audit(&mut tx, b.organization_id, &caller.name, "role.create", ("role", id),
        json!({"name": b.name, "permissions": b.permissions, "parent": b.parent_role_id})).await?;
    let created = role(&mut tx, id).await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(created)))
}

#[derive(Deserialize, ToSchema)]
struct RolePatch {
    name: Option<String>,
    description: Option<String>,
    permissions: Option<Vec<String>>,
    /// Absent leaves the parent alone, `null` removes it.
    #[serde(default, deserialize_with = "present")]
    #[schema(value_type = Option<Uuid>)]
    parent_role_id: Option<Option<Uuid>>,
}

fn present<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Option<Uuid>>, D::Error> {
    Option::deserialize(d).map(Some)
}

/// Changes take effect at once for everyone holding the role. The Owner role is fixed.
#[utoipa::path(patch, path = "/roles/{id}", responses((status = 200, body = Role)))]
async fn update(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>, Json(b): Json<RolePatch>) -> Result<Json<Role>> {
    let mut tx = app.db().begin().await?;
    let old = role(&mut tx, id).await?;
    let org = Target::organization(old.organization_id);
    caller.require(rbac::ROLES_MANAGE, &org)?;
    if old.builtin && old.name == rbac::OWNER {
        return Err(Error::forbidden("the Owner role cannot be changed").into());
    }
    if old.builtin && b.name.as_ref().is_some_and(|n| *n != old.name) {
        return Err(Error::forbidden("default roles cannot be renamed").into());
    }
    // Covers what the role had as well as what it gets.
    caller.grants.require_all(&rbac::effective_permissions(&mut tx, id).await?, &org)?;
    let parent = b.parent_role_id.unwrap_or(old.parent_role_id);
    sqlx::query(
        "update roles set name = coalesce($2, name), description = coalesce($3, description), parent_role_id = $4 where id = $1",
    )
    .bind(id)
    .bind(&b.name)
    .bind(&b.description)
    .bind(parent)
    .execute(&mut *tx)
    .await?;
    if b.permissions.is_some() || b.parent_role_id.is_some() {
        caller.require(rbac::PERMISSIONS_MANAGE, &org)?;
    }
    if let Some(p) = &b.permissions {
        rbac::validate(p, rbac::ALL)?;
        set_permissions(&mut tx, id, p).await?;
    }
    let cycle: bool = sqlx::query_scalar(
        "with recursive up (id) as (
             select $2::uuid union select r.parent_role_id from up join roles r on r.id = up.id where r.parent_role_id is not null
         ) select coalesce(bool_or(id = $1), false) from up",
    )
    .bind(id)
    .bind(parent)
    .fetch_one(&mut *tx)
    .await?;
    if cycle {
        return Err(Error::invalid("a role cannot inherit from itself").into());
    }
    caller.grants.require_all(&rbac::effective_permissions(&mut tx, id).await?, &org)?;
    audit(&mut tx, old.organization_id, &caller.name, "role.update", ("role", id),
        json!({"name": b.name, "permissions": b.permissions, "parent": parent})).await?;
    let updated = role(&mut tx, id).await?;
    tx.commit().await?;
    Ok(Json(updated))
}

/// Deletes a custom role and its assignments.
#[utoipa::path(delete, path = "/roles/{id}", responses((status = 204)))]
async fn remove(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>) -> Result<StatusCode> {
    let mut tx = app.db().begin().await?;
    let old = role(&mut tx, id).await?;
    let org = Target::organization(old.organization_id);
    caller.require(rbac::ROLES_MANAGE, &org)?;
    if old.builtin {
        return Err(Error::forbidden("default roles cannot be deleted").into());
    }
    caller.grants.require_all(&rbac::effective_permissions(&mut tx, id).await?, &org)?;
    sqlx::query("delete from roles where id = $1").bind(id).execute(&mut *tx).await?;
    audit(&mut tx, old.organization_id, &caller.name, "role.delete", ("role", id), json!({"name": old.name})).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(FromRow, Serialize, ToSchema)]
struct Assignment {
    id: Uuid,
    organization_id: Uuid,
    role_id: Uuid,
    user_id: Option<Uuid>,
    team_id: Option<Uuid>,
    scope_type: String,
    scope_id: Uuid,
    created_at: DateTime<Utc>,
}

#[utoipa::path(get, path = "/role-assignments", params(InOrganization), responses((status = 200, body = Vec<Assignment>)))]
async fn assignments(State(app): State<App>, caller: Caller, Query(q): Query<InOrganization>) -> Result<Json<Vec<Assignment>>> {
    caller.require(rbac::ROLES_MANAGE, &Target::organization(q.organization_id))?;
    let rows = sqlx::query_as("select * from role_assignments where organization_id = $1 order by created_at")
        .bind(q.organization_id)
        .fetch_all(app.db())
        .await?;
    Ok(Json(rows))
}

#[derive(Deserialize, ToSchema)]
struct NewAssignment {
    organization_id: Uuid,
    role_id: Uuid,
    /// Exactly one of `user_id` and `team_id`.
    user_id: Option<Uuid>,
    team_id: Option<Uuid>,
    /// `organization`, `project`, `application` or `environment`.
    scope_type: String,
    scope_id: Uuid,
}

/// Gives a user or team a role at a scope and everything below it.
#[utoipa::path(post, path = "/role-assignments", responses((status = 201, body = Assignment)))]
async fn assign(State(app): State<App>, caller: Caller, Json(b): Json<NewAssignment>) -> Result<(StatusCode, Json<Assignment>)> {
    if b.user_id.is_some() == b.team_id.is_some() {
        return Err(Error::invalid("give exactly one of user_id and team_id").into());
    }
    let mut tx = app.db().begin().await?;
    let target = target(&mut tx, b.organization_id, &b.scope_type, b.scope_id).await?;
    caller.require(rbac::ROLES_MANAGE, &target)?;
    // Locked, so the role cannot gain permissions between this check and the commit.
    let role = role(&mut tx, b.role_id).await?;
    if role.organization_id != b.organization_id {
        return Err(Error::NotFound("role").into());
    }
    caller.grants.require_all(&rbac::effective_permissions(&mut tx, b.role_id).await?, &target)?;
    let a: Assignment = sqlx::query_as(
        "insert into role_assignments (organization_id, role_id, user_id, team_id, scope_type, scope_id)
         values ($1, $2, $3, $4, $5, $6) returning *",
    )
    .bind(b.organization_id)
    .bind(b.role_id)
    .bind(b.user_id)
    .bind(b.team_id)
    .bind(&b.scope_type)
    .bind(b.scope_id)
    .fetch_one(&mut *tx)
    .await?;
    audit(&mut tx, b.organization_id, &caller.name, "role.assign", ("role_assignment", a.id),
        json!({"role": role.name, "user": b.user_id, "team": b.team_id, "scope": b.scope_type, "scope_id": b.scope_id})).await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(a)))
}

#[utoipa::path(delete, path = "/role-assignments/{id}", responses((status = 204)))]
async fn unassign(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>) -> Result<StatusCode> {
    let mut tx = app.db().begin().await?;
    let a: Option<Assignment> =
        sqlx::query_as("select * from role_assignments where id = $1 for update").bind(id).fetch_optional(&mut *tx).await?;
    let a = a.ok_or(Error::NotFound("resource"))?;
    // The scope itself may be gone; then only the organization can speak for it.
    let target = match target(&mut tx, a.organization_id, &a.scope_type, a.scope_id).await {
        Ok(t) => t,
        Err(_) => Target::organization(a.organization_id),
    };
    caller.require(rbac::ROLES_MANAGE, &target)?;
    caller.grants.require_all(&rbac::effective_permissions(&mut tx, a.role_id).await?, &target)?;
    sqlx::query("delete from role_assignments where id = $1").bind(id).execute(&mut *tx).await?;
    keep_an_owner(&mut tx, a.organization_id).await?;
    audit(&mut tx, a.organization_id, &caller.name, "role.unassign", ("role_assignment", id),
        json!({"role": a.role_id, "user": a.user_id, "team": a.team_id})).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}
