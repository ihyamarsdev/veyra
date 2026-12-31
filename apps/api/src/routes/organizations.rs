use super::{InOrganization, check_slug};
use crate::{App, error::Result, extract::Caller};
use axum::{
    Json,
    extract::{Path, Query, State},
    http::StatusCode,
};
use chrono::{DateTime, Utc};
use veyra_auth::{Kind, password};
use veyra_core::{
    Error,
    policy::{Policy, check_child},
};
use veyra_database::{Organization, audit, fetch};
use veyra_rbac::{self as rbac, Target};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{FromRow, PgConnection, types::Json as Db};
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;

pub fn router() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(list, create))
        .routes(routes!(get, update, remove))
        .routes(routes!(members, add_member))
        .routes(routes!(remove_member))
        .routes(routes!(teams, create_team))
        .routes(routes!(update_team, remove_team))
        .routes(routes!(team_members, add_team_member))
        .routes(routes!(remove_team_member))
        .routes(routes!(audit_logs))
}

/// Organizations the caller belongs to.
#[utoipa::path(get, path = "/organizations", responses((status = 200, body = Vec<Organization>)))]
async fn list(State(app): State<App>, caller: Caller) -> Result<Json<Vec<Organization>>> {
    if let Kind::Agent(_) = caller.kind {
        let own: Vec<Uuid> = caller.grants.0.iter().map(|g| g.organization_id).collect();
        return Ok(Json(sqlx::query_as("select * from organizations where id = any($1)").bind(own).fetch_all(app.db()).await?));
    }
    let rows = sqlx::query_as(
        "select o.* from organizations o join organization_members m on m.organization_id = o.id
         where m.user_id = $1 order by o.name",
    )
    .bind(caller.user_id()?)
    .fetch_all(app.db())
    .await?;
    Ok(Json(rows))
}

#[derive(Deserialize, ToSchema)]
struct NewOrganization {
    slug: String,
    name: String,
}

/// Creates an organization with the caller as its owner.
#[utoipa::path(post, path = "/organizations", responses((status = 201, body = Organization)))]
async fn create(State(app): State<App>, caller: Caller, Json(b): Json<NewOrganization>) -> Result<(StatusCode, Json<Organization>)> {
    let user = caller.user_id()?;
    check_slug(&b.slug)?;
    let mut tx = app.db().begin().await?;
    let org: Organization = sqlx::query_as("insert into organizations (slug, name) values ($1, $2) returning *")
        .bind(&b.slug)
        .bind(&b.name)
        .fetch_one(&mut *tx)
        .await?;
    let owner = rbac::seed_roles(&mut tx, org.id).await?;
    sqlx::query("insert into organization_members (organization_id, user_id) values ($1, $2)")
        .bind(org.id)
        .bind(user)
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "insert into role_assignments (organization_id, role_id, user_id, scope_type, scope_id)
         values ($1, $2, $3, 'organization', $1)",
    )
    .bind(org.id)
    .bind(owner)
    .bind(user)
    .execute(&mut *tx)
    .await?;
    audit(&mut tx, org.id, &caller.name, "organization.create", ("organization", org.id), json!({"slug": b.slug})).await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(org)))
}

#[utoipa::path(get, path = "/organizations/{id}", responses((status = 200, body = Organization)))]
async fn get(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>) -> Result<Json<Organization>> {
    caller.require(rbac::ORG_READ, &Target::organization(id))?;
    Ok(Json(fetch!(app.db(), Organization, "organizations", id).await?.ok_or(Error::NotFound("organization"))?))
}

#[derive(Deserialize, ToSchema)]
struct OrganizationPatch {
    name: Option<String>,
    policy: Option<Policy>,
    /// What agents may do here through the MCP server: `off`, `read` or `write`.
    agent_access: Option<String>,
}

#[utoipa::path(patch, path = "/organizations/{id}", responses((status = 200, body = Organization)))]
async fn update(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>, Json(b): Json<OrganizationPatch>) -> Result<Json<Organization>> {
    caller.require(rbac::ORG_UPDATE, &Target::organization(id))?;
    if let Some(p) = &b.policy {
        check_child(&[], p)?;
    }
    if b.agent_access.as_deref().is_some_and(|a| !["off", "read", "write"].contains(&a)) {
        return Err(Error::invalid("agent_access must be off, read or write").into());
    }
    let mut tx = app.db().begin().await?;
    let org = sqlx::query_as(
        "update organizations set name = coalesce($2, name), policy = coalesce($3, policy), agent_access = coalesce($4, agent_access) where id = $1 returning *",
    )
    .bind(id)
    .bind(&b.name)
    .bind(b.policy.as_ref().map(Db))
    .bind(&b.agent_access)
    .fetch_one(&mut *tx)
    .await?;
    audit(&mut tx, id, &caller.name, "organization.update", ("organization", id), json!({"policy": b.policy, "agent_access": b.agent_access})).await?;
    tx.commit().await?;
    Ok(Json(org))
}

/// Refused while any environment still exists.
#[utoipa::path(delete, path = "/organizations/{id}", responses((status = 204)))]
async fn remove(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>) -> Result<StatusCode> {
    caller.require(rbac::ORG_DELETE, &Target::organization(id))?;
    let mut tx = app.db().begin().await?;
    // Blocks new environments: creating one locks its application.
    sqlx::query("select 1 from applications where organization_id = $1 for update").bind(id).execute(&mut *tx).await?;
    no_environments(&mut tx, "organization_id", id).await?;
    sqlx::query("delete from organizations where id = $1").bind(id).execute(&mut *tx).await?;
    audit(&mut tx, id, &caller.name, "organization.delete", ("organization", id), json!({})).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `column` is one of the parent columns of `environments`.
pub async fn no_environments(db: &mut PgConnection, column: &'static str, id: Uuid) -> Result<()> {
    let sql = format!("select exists (select 1 from environments where {column} = $1 and deleted_at is null)");
    let any: bool = sqlx::query_scalar(sqlx::AssertSqlSafe(sql)).bind(id).fetch_one(db).await?;
    if any { Err(Error::conflict("delete its environments first").into()) } else { Ok(()) }
}

#[derive(FromRow, Serialize, ToSchema)]
struct Member {
    user_id: Uuid,
    email: String,
    name: String,
    /// False until an invited person has signed in.
    active: bool,
    second_factor: bool,
    created_at: DateTime<Utc>,
}

#[utoipa::path(get, path = "/organizations/{id}/members", responses((status = 200, body = Vec<Member>)))]
async fn members(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>) -> Result<Json<Vec<Member>>> {
    caller.require(rbac::ORG_READ, &Target::organization(id))?;
    let rows = sqlx::query_as(
        "select u.id as user_id, u.email, u.name, m.created_at, u.totp is not null as second_factor,
             u.password_hash is not null or exists (select 1 from user_identities i where i.user_id = u.id) as active
         from organization_members m join users u on u.id = m.user_id where m.organization_id = $1 order by u.email",
    )
    .bind(id)
    .fetch_all(app.db())
    .await?;
    Ok(Json(rows))
}

#[derive(Deserialize, ToSchema)]
struct NewMember {
    email: String,
}

#[derive(Serialize, ToSchema)]
struct AddedMember {
    user_id: Uuid,
    /// Give this to the person so they can choose a password. Absent if they can already sign in,
    /// have an invitation from another organization, or passwords are turned off.
    invitation: Option<String>,
}

/// Adds a person by email. They gain nothing until a role is assigned.
#[utoipa::path(post, path = "/organizations/{id}/members", responses((status = 201, body = AddedMember)))]
async fn add_member(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>, Json(b): Json<NewMember>) -> Result<(StatusCode, Json<AddedMember>)> {
    caller.require(rbac::MEMBERS_MANAGE, &Target::organization(id))?;
    let email = password::normalize_email(&b.email)?;
    let mut tx = app.db().begin().await?;
    let user: Uuid = sqlx::query_scalar(
        "insert into users (email) values ($1) on conflict (email) do update set email = excluded.email returning id",
    )
    .bind(&email)
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query("insert into organization_members (organization_id, user_id) values ($1, $2)")
        .bind(id)
        .bind(user)
        .execute(&mut *tx)
        .await?;
    // A link someone else made must not open what this organization is about to give.
    password::revoke_links(&mut tx, user).await?;
    let fresh: bool = sqlx::query_scalar(
        "select password_hash is null and not exists (select 1 from user_identities where user_id = $1)
             and (select count(*) from organization_members where user_id = $1) = 1
         from users where id = $1",
    )
    .bind(user)
    .fetch_one(&mut *tx)
    .await?;
    let invitation = match fresh && app.password_login {
        true => Some(crate::link_url(&app.public_url, &password::create_link(&mut tx, user).await?)),
        false => None,
    };
    audit(&mut tx, id, &caller.name, "member.add", ("user", user), json!({"email": email})).await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(AddedMember { user_id: user, invitation })))
}

/// Removes a person together with their roles and team memberships.
#[utoipa::path(delete, path = "/organizations/{id}/members/{user_id}", responses((status = 204)))]
async fn remove_member(State(app): State<App>, caller: Caller, Path((id, user)): Path<(Uuid, Uuid)>) -> Result<StatusCode> {
    let org = Target::organization(id);
    caller.require(rbac::MEMBERS_MANAGE, &org)?;
    let theirs = rbac::load_user(app.db(), user).await?;
    let theirs = theirs.0.iter().filter(|g| g.organization_id == id).flat_map(|g| &g.permissions);
    caller.require_all(theirs, &org)?;
    let mut tx = app.db().begin().await?;
    sqlx::query("delete from organization_members where organization_id = $1 and user_id = $2")
        .bind(id)
        .bind(user)
        .execute(&mut *tx)
        .await?;
    super::rbac::keep_an_owner(&mut tx, id).await?;
    audit(&mut tx, id, &caller.name, "member.remove", ("user", user), json!({})).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(FromRow, Serialize, ToSchema)]
struct Team {
    id: Uuid,
    organization_id: Uuid,
    name: String,
    created_at: DateTime<Utc>,
}

#[derive(Deserialize, ToSchema)]
struct TeamName {
    name: String,
}

#[utoipa::path(get, path = "/organizations/{id}/teams", responses((status = 200, body = Vec<Team>)))]
async fn teams(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>) -> Result<Json<Vec<Team>>> {
    caller.require(rbac::TEAM_READ, &Target::organization(id))?;
    let rows = sqlx::query_as("select * from teams where organization_id = $1 order by name").bind(id).fetch_all(app.db());
    Ok(Json(rows.await?))
}

#[utoipa::path(post, path = "/organizations/{id}/teams", responses((status = 201, body = Team)))]
async fn create_team(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>, Json(b): Json<TeamName>) -> Result<(StatusCode, Json<Team>)> {
    caller.require(rbac::TEAM_CREATE, &Target::organization(id))?;
    let mut tx = app.db().begin().await?;
    let team: Team = sqlx::query_as("insert into teams (organization_id, name) values ($1, $2) returning *")
        .bind(id)
        .bind(&b.name)
        .fetch_one(&mut *tx)
        .await?;
    audit(&mut tx, id, &caller.name, "team.create", ("team", team.id), json!({"name": b.name})).await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(team)))
}

/// Loads a team and checks the caller may do `permission` in its organization.
async fn team(app: &App, caller: &Caller, id: Uuid, permission: &str) -> Result<Team> {
    let team = fetch!(app.db(), Team, "teams", id).await?.ok_or(Error::NotFound("resource"))?;
    caller.require(permission, &Target::organization(team.organization_id))?;
    Ok(team)
}

#[utoipa::path(patch, path = "/teams/{id}", responses((status = 200, body = Team)))]
async fn update_team(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>, Json(b): Json<TeamName>) -> Result<Json<Team>> {
    let t = team(&app, &caller, id, rbac::TEAM_UPDATE).await?;
    let mut tx = app.db().begin().await?;
    let updated = sqlx::query_as("update teams set name = $2 where id = $1 returning *")
        .bind(id)
        .bind(&b.name)
        .fetch_one(&mut *tx)
        .await?;
    audit(&mut tx, t.organization_id, &caller.name, "team.update", ("team", id), json!({"name": b.name})).await?;
    tx.commit().await?;
    Ok(Json(updated))
}

#[utoipa::path(delete, path = "/teams/{id}", responses((status = 204)))]
async fn remove_team(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>) -> Result<StatusCode> {
    let t = team(&app, &caller, id, rbac::TEAM_DELETE).await?;
    let mut tx = app.db().begin().await?;
    sqlx::query("delete from teams where id = $1").bind(id).execute(&mut *tx).await?;
    audit(&mut tx, t.organization_id, &caller.name, "team.delete", ("team", id), json!({"name": t.name})).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(get, path = "/teams/{id}/members", responses((status = 200, body = Vec<Member>)))]
async fn team_members(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>) -> Result<Json<Vec<Member>>> {
    team(&app, &caller, id, rbac::TEAM_READ).await?;
    let rows = sqlx::query_as(
        "select u.id as user_id, u.email, u.name, u.created_at,
             u.password_hash is not null or exists (select 1 from user_identities i where i.user_id = u.id) as active
         from team_members m join users u on u.id = m.user_id where m.team_id = $1 order by u.email",
    )
    .bind(id)
    .fetch_all(app.db())
    .await?;
    Ok(Json(rows))
}

#[derive(Deserialize, ToSchema)]
struct NewTeamMember {
    user_id: Uuid,
}

#[utoipa::path(post, path = "/teams/{id}/members", responses((status = 204)))]
async fn add_team_member(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>, Json(b): Json<NewTeamMember>) -> Result<StatusCode> {
    let t = team(&app, &caller, id, rbac::TEAM_UPDATE).await?;
    let mut tx = app.db().begin().await?;
    // Joining a team hands out the team's roles, so the same rule applies as for assigning them.
    let held: Vec<(Uuid, String, Uuid)> =
        sqlx::query_as("select role_id, scope_type, scope_id from role_assignments where team_id = $1")
            .bind(id)
            .fetch_all(&mut *tx)
            .await?;
    for (role, scope_type, scope_id) in held {
        let target = super::rbac::target(&mut tx, t.organization_id, &scope_type, scope_id).await?;
        caller.require_all(&rbac::effective_permissions(&mut tx, role).await?, &target)?;
    }
    sqlx::query("insert into team_members (organization_id, team_id, user_id) values ($1, $2, $3) on conflict do nothing")
        .bind(t.organization_id)
        .bind(id)
        .bind(b.user_id)
        .execute(&mut *tx)
        .await?;
    audit(&mut tx, t.organization_id, &caller.name, "team.member.add", ("team", id), json!({"user": b.user_id})).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(delete, path = "/teams/{id}/members/{user_id}", responses((status = 204)))]
async fn remove_team_member(State(app): State<App>, caller: Caller, Path((id, user)): Path<(Uuid, Uuid)>) -> Result<StatusCode> {
    let t = team(&app, &caller, id, rbac::TEAM_UPDATE).await?;
    let mut tx = app.db().begin().await?;
    sqlx::query("delete from team_members where team_id = $1 and user_id = $2").bind(id).bind(user).execute(&mut *tx).await?;
    audit(&mut tx, t.organization_id, &caller.name, "team.member.remove", ("team", id), json!({"user": user})).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(FromRow, Serialize, ToSchema)]
struct AuditLog {
    id: i64,
    actor: String,
    action: String,
    resource_type: String,
    resource_id: String,
    metadata: Value,
    created_at: DateTime<Utc>,
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
struct Before {
    /// Return entries older than this id.
    before: Option<i64>,
}

/// Newest first, 100 at a time.
#[utoipa::path(get, path = "/audit-logs", params(InOrganization, Before), responses((status = 200, body = Vec<AuditLog>)))]
async fn audit_logs(State(app): State<App>, caller: Caller, Query(q): Query<InOrganization>, Query(p): Query<Before>) -> Result<Json<Vec<AuditLog>>> {
    caller.require(rbac::AUDIT_READ, &Target::organization(q.organization_id))?;
    let rows = sqlx::query_as(
        "select * from audit_logs where organization_id = $1 and ($2::bigint is null or id < $2) order by id desc limit 100",
    )
    .bind(q.organization_id)
    .bind(p.before)
    .fetch_all(app.db())
    .await?;
    Ok(Json(rows))
}
