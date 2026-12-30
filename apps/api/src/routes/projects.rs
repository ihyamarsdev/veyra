use super::{InOrganization, application, application_target, check_slug, environment, organizations::no_environments, project};
use crate::{App, error::Result, extract::Caller};
use axum::{
    Json,
    extract::{Path, Query, State},
    http::StatusCode,
};
use veyra_core::{
    Error,
    naming::{is_branch, is_hostname, is_repository},
    policy::{Policy, check_child},
};
use veyra_database::{Application, Build, Deploy, Organization, Project, audit, fetch};
use veyra_environment::Registry;
use veyra_rbac::{self as rbac, Target};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{FromRow, types::Json as Db};
use utoipa::ToSchema;
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;

pub fn router() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(list, create))
        .routes(routes!(get, update, archive))
        .routes(routes!(list_applications, create_application))
        .routes(routes!(get_application, update_application, remove_application))
        .routes(routes!(application_variables))
        .routes(routes!(set_application_variable, remove_application_variable))
        .routes(routes!(environment_variables))
        .routes(routes!(set_environment_variable, remove_environment_variable))
}

/// Projects the caller can read.
#[utoipa::path(get, path = "/projects", params(InOrganization), responses((status = 200, body = Vec<Project>)))]
async fn list(State(app): State<App>, caller: Caller, Query(q): Query<InOrganization>) -> Result<Json<Vec<Project>>> {
    let mut rows: Vec<Project> =
        sqlx::query_as("select * from projects where organization_id = $1 and archived_at is null order by name")
            .bind(q.organization_id)
            .fetch_all(app.db())
            .await?;
    rows.retain(|p| caller.grants.allows(rbac::PROJECT_READ, &super::project_target(p)));
    Ok(Json(rows))
}

#[derive(Deserialize, ToSchema)]
struct NewProject {
    organization_id: Uuid,
    slug: String,
    name: String,
    cluster_id: Option<Uuid>,
    #[serde(default)]
    policy: Policy,
}

async fn organization(app: &App, id: Uuid) -> Result<Organization> {
    Ok(fetch!(app.db(), Organization, "organizations", id).await?.ok_or(Error::NotFound("resource"))?)
}

/// A removed cluster still satisfies the foreign key, so check it here.
async fn check_cluster(app: &App, organization: Uuid, project: Option<Uuid>, id: Option<Uuid>) -> Result<()> {
    let Some(id) = id else { return Ok(()) };
    let ok: bool = sqlx::query_scalar(
        "select exists (select 1 from clusters where id = $1 and organization_id = $2 and deleted_at is null
             and (mode = 'direct' or exists (select 1 from cluster_assignments where cluster_id = $1 and project_id = $3)))",
    )
    .bind(id)
    .bind(organization)
    .bind(project)
    .fetch_one(app.db())
    .await?;
    if ok { Ok(()) } else { Err(Error::NotFound("cluster").into()) }
}

#[utoipa::path(post, path = "/projects", responses((status = 201, body = Project)))]
async fn create(State(app): State<App>, caller: Caller, Json(b): Json<NewProject>) -> Result<(StatusCode, Json<Project>)> {
    caller.require(rbac::PROJECT_CREATE, &Target::organization(b.organization_id))?;
    check_slug(&b.slug)?;
    check_child(&[&organization(&app, b.organization_id).await?.policy], &b.policy)?;
    check_cluster(&app, b.organization_id, None, b.cluster_id).await?;
    let mut tx = app.db().begin().await?;
    let p: Project = sqlx::query_as(
        "insert into projects (organization_id, slug, name, cluster_id, policy) values ($1, $2, $3, $4, $5) returning *",
    )
    .bind(b.organization_id)
    .bind(&b.slug)
    .bind(&b.name)
    .bind(b.cluster_id)
    .bind(Db(&b.policy))
    .fetch_one(&mut *tx)
    .await?;
    audit(&mut tx, b.organization_id, &caller.name, "project.create", ("project", p.id), json!({"slug": b.slug})).await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(p)))
}

#[utoipa::path(get, path = "/projects/{id}", responses((status = 200, body = Project)))]
async fn get(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>) -> Result<Json<Project>> {
    let (p, t) = project(&mut *app.db().acquire().await?, id).await?;
    caller.require(rbac::PROJECT_READ, &t)?;
    Ok(Json(p))
}

#[derive(Deserialize, ToSchema)]
struct ProjectPatch {
    name: Option<String>,
    cluster_id: Option<Uuid>,
    policy: Option<Policy>,
}

#[utoipa::path(patch, path = "/projects/{id}", responses((status = 200, body = Project)))]
async fn update(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>, Json(b): Json<ProjectPatch>) -> Result<Json<Project>> {
    let mut tx = app.db().begin().await?;
    let (p, t) = project(&mut tx, id).await?;
    caller.require(rbac::PROJECT_UPDATE, &t)?;
    if let Some(policy) = &b.policy {
        check_child(&[&organization(&app, p.organization_id).await?.policy], policy)?;
    }
    check_cluster(&app, p.organization_id, Some(id), b.cluster_id).await?;
    let updated = sqlx::query_as(
        "update projects set name = coalesce($2, name), cluster_id = coalesce($3, cluster_id), policy = coalesce($4, policy)
         where id = $1 returning *",
    )
    .bind(id)
    .bind(&b.name)
    .bind(b.cluster_id)
    .bind(b.policy.as_ref().map(Db))
    .fetch_one(&mut *tx)
    .await?;
    audit(&mut tx, p.organization_id, &caller.name, "project.update", ("project", id),
        json!({"name": b.name, "cluster": b.cluster_id, "policy": b.policy})).await?;
    tx.commit().await?;
    Ok(Json(updated))
}

/// Archives a project. Refused while any environment still exists.
#[utoipa::path(delete, path = "/projects/{id}", responses((status = 204)))]
async fn archive(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>) -> Result<StatusCode> {
    let mut tx = app.db().begin().await?;
    let (p, t) = project(&mut tx, id).await?;
    caller.require(rbac::PROJECT_DELETE, &t)?;
    sqlx::query("select 1 from applications where project_id = $1 for update").bind(id).execute(&mut *tx).await?;
    no_environments(&mut tx, "project_id", id).await?;
    sqlx::query("update projects set archived_at = now() where id = $1").bind(id).execute(&mut *tx).await?;
    audit(&mut tx, p.organization_id, &caller.name, "project.archive", ("project", id), json!({"slug": p.slug})).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(get, path = "/projects/{id}/applications", responses((status = 200, body = Vec<Application>)))]
async fn list_applications(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>) -> Result<Json<Vec<Application>>> {
    let mut rows: Vec<Application> =
        sqlx::query_as("select * from applications where project_id = $1 and deleted_at is null order by name")
            .bind(id)
            .fetch_all(app.db())
            .await?;
    rows.retain(|a| caller.grants.allows(rbac::APP_READ, &application_target(a)));
    Ok(Json(rows))
}

#[derive(Deserialize, ToSchema)]
struct NewApplication {
    slug: String,
    name: String,
    /// `owner/name` on GitHub.
    repository: String,
    #[serde(default = "main")]
    default_branch: String,
    build: Build,
    deploy: Deploy,
    /// Used to push built images and to pull them. Never returned.
    registry: Option<Registry>,
    /// Must lie under the cluster's preview domain. Gives short names such as `pr-102.<domain>`.
    preview_domain: Option<String>,
    cluster_id: Option<Uuid>,
    #[serde(default)]
    policy: Policy,
}
fn main() -> String {
    "main".into()
}

/// These values end up in build arguments and manifests, so only plain characters pass.
fn check_build(b: &Build) -> Result<()> {
    let plain = |s: &str, extra: &str| {
        s.len() <= 300 && s.bytes().all(|c| c.is_ascii_alphanumeric() || b"._-/".contains(&c) || extra.as_bytes().contains(&c))
    };
    let inside = |p: &str| plain(p, "") && !p.starts_with('/') && p.split('/').all(|s| s != "..");
    let valid = match b {
        Build::Image { image } => !image.is_empty() && plain(&image.replace("{commit_sha}", ""), ":@"),
        Build::Dockerfile { dockerfile, context, image_repository, .. } => {
            !dockerfile.is_empty()
                && inside(dockerfile)
                && inside(context)
                && image_repository.contains('/')
                && plain(image_repository, ":")
        }
    };
    if valid { Ok(()) } else { Err(Error::invalid("invalid build configuration").into()) }
}

fn check_deploy(d: &Deploy) -> Result<()> {
    let valid = d.port > 0
        && (1..=50).contains(&d.replicas)
        && d.health_path.as_ref().is_none_or(|p| p.starts_with('/'))
        && d.run_as_user.is_none_or(|u| (1..=i64::from(i32::MAX)).contains(&u));
    if valid { Ok(()) } else { Err(Error::invalid("invalid deploy configuration").into()) }
}

fn check_source(repository: Option<&str>, branch: Option<&str>, domain: Option<&str>) -> Result<()> {
    if repository.is_some_and(|r| !is_repository(r)) {
        return Err(Error::invalid("repository must look like owner/name").into());
    }
    if branch.is_some_and(|b| !is_branch(b)) {
        return Err(Error::invalid("invalid default_branch").into());
    }
    if domain.is_some_and(|d| !is_hostname(d)) {
        return Err(Error::invalid("invalid preview_domain").into());
    }
    Ok(())
}

fn seal_registry(app: &App, id: Uuid, r: Option<&Registry>) -> Result<Option<String>> {
    let Some(r) = r else { return Ok(None) };
    let json = serde_json::to_string(r).map_err(anyhow::Error::from)?;
    Ok(Some(app.engine.cipher.seal(&format!("registry:{id}"), &json)?))
}

#[utoipa::path(post, path = "/projects/{id}/applications", responses((status = 201, body = Application)))]
async fn create_application(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>, Json(b): Json<NewApplication>) -> Result<(StatusCode, Json<Application>)> {
    let mut tx = app.db().begin().await?;
    let (p, t) = project(&mut tx, id).await?;
    caller.require(rbac::APP_CREATE, &t)?;
    check_slug(&b.slug)?;
    check_source(Some(&b.repository), Some(&b.default_branch), b.preview_domain.as_deref())?;
    check_build(&b.build)?;
    check_deploy(&b.deploy)?;
    check_child(&[&organization(&app, p.organization_id).await?.policy, &p.policy], &b.policy)?;
    check_cluster(&app, p.organization_id, Some(id), b.cluster_id).await?;
    let new = Uuid::new_v4();
    let a: Application = sqlx::query_as(
        "insert into applications (id, organization_id, project_id, slug, name, repository, default_branch, build, deploy,
             registry_encrypted, preview_domain, cluster_id, policy)
         values ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13) returning *",
    )
    .bind(new)
    .bind(p.organization_id)
    .bind(id)
    .bind(&b.slug)
    .bind(&b.name)
    .bind(&b.repository)
    .bind(&b.default_branch)
    .bind(Db(&b.build))
    .bind(Db(&b.deploy))
    .bind(seal_registry(&app, new, b.registry.as_ref())?)
    .bind(&b.preview_domain)
    .bind(b.cluster_id)
    .bind(Db(&b.policy))
    .fetch_one(&mut *tx)
    .await?;
    audit(&mut tx, p.organization_id, &caller.name, "application.create", ("application", new),
        json!({"slug": b.slug, "repository": b.repository})).await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(a)))
}

#[utoipa::path(get, path = "/applications/{id}", responses((status = 200, body = Application)))]
async fn get_application(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>) -> Result<Json<Application>> {
    let (a, t) = application(&mut *app.db().acquire().await?, id).await?;
    caller.require(rbac::APP_READ, &t)?;
    Ok(Json(a))
}

#[derive(Deserialize, ToSchema)]
struct ApplicationPatch {
    name: Option<String>,
    repository: Option<String>,
    default_branch: Option<String>,
    build: Option<Build>,
    deploy: Option<Deploy>,
    registry: Option<Registry>,
    preview_domain: Option<String>,
    cluster_id: Option<Uuid>,
    policy: Option<Policy>,
}

/// Applies to the next deployment of each environment.
#[utoipa::path(patch, path = "/applications/{id}", responses((status = 200, body = Application)))]
async fn update_application(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>, Json(b): Json<ApplicationPatch>) -> Result<Json<Application>> {
    let mut tx = app.db().begin().await?;
    let (a, t) = application(&mut tx, id).await?;
    caller.require(rbac::APP_UPDATE, &t)?;
    check_source(b.repository.as_deref(), b.default_branch.as_deref(), b.preview_domain.as_deref())?;
    b.build.as_ref().map(check_build).transpose()?;
    b.deploy.as_ref().map(check_deploy).transpose()?;
    if let Some(policy) = &b.policy {
        let (p, _) = project(&mut tx, a.project_id).await?;
        check_child(&[&organization(&app, a.organization_id).await?.policy, &p.policy], policy)?;
    }
    check_cluster(&app, a.organization_id, Some(a.project_id), b.cluster_id).await?;
    let updated = sqlx::query_as(
        "update applications set name = coalesce($2, name), default_branch = coalesce($4, default_branch),
             repository_id = case when lower(coalesce($3, repository)) = lower(repository) then repository_id end,
             repository = coalesce($3, repository), build = coalesce($5, build), deploy = coalesce($6, deploy),
             registry_encrypted = coalesce($7, registry_encrypted), preview_domain = coalesce($8, preview_domain),
             cluster_id = coalesce($9, cluster_id), policy = coalesce($10, policy)
         where id = $1 returning *",
    )
    .bind(id)
    .bind(&b.name)
    .bind(&b.repository)
    .bind(&b.default_branch)
    .bind(b.build.as_ref().map(Db))
    .bind(b.deploy.as_ref().map(Db))
    .bind(seal_registry(&app, id, b.registry.as_ref())?)
    .bind(&b.preview_domain)
    .bind(b.cluster_id)
    .bind(b.policy.as_ref().map(Db))
    .fetch_one(&mut *tx)
    .await?;
    audit(&mut tx, a.organization_id, &caller.name, "application.update", ("application", id),
        json!({"repository": b.repository, "build": b.build, "deploy": b.deploy, "policy": b.policy,
            "registry_changed": b.registry.is_some()})).await?;
    tx.commit().await?;
    Ok(Json(updated))
}

/// Refused while any environment still exists.
#[utoipa::path(delete, path = "/applications/{id}", responses((status = 204)))]
async fn remove_application(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>) -> Result<StatusCode> {
    let mut tx = app.db().begin().await?;
    let (a, t) = application(&mut tx, id).await?;
    caller.require(rbac::APP_DELETE, &t)?;
    sqlx::query("select 1 from applications where id = $1 for update").bind(id).execute(&mut *tx).await?;
    no_environments(&mut tx, "application_id", id).await?;
    let used: bool = sqlx::query_scalar("select exists (select 1 from blueprints where application_id = $1 and deleted_at is null)")
        .bind(id)
        .fetch_one(&mut *tx)
        .await?;
    if used {
        return Err(Error::conflict("a blueprint still uses this application").into());
    }
    for sql in [
        "update applications set deleted_at = now(), registry_encrypted = null where id = $1",
        "delete from variables where application_id = $1",
        "delete from ci_trust_policies where application_id = $1",
        "delete from api_credentials where application_id = $1",
    ] {
        sqlx::query(sql).bind(id).execute(&mut *tx).await?;
    }
    audit(&mut tx, a.organization_id, &caller.name, "application.delete", ("application", id), json!({"slug": a.slug})).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(FromRow)]
struct VariableRow {
    environment_id: Option<Uuid>,
    key: String,
    value_encrypted: String,
    secret: bool,
}

#[derive(Serialize, ToSchema)]
pub struct Variable {
    pub key: String,
    /// Absent for secrets, which can be replaced but not read.
    pub value: Option<String>,
    pub secret: bool,
}

async fn variables(app: &App, application: Uuid, environment: Option<Uuid>) -> Result<Json<Vec<Variable>>> {
    let rows: Vec<VariableRow> = sqlx::query_as(
        "select * from variables where application_id = $1 and environment_id is not distinct from $2 order by key",
    )
    .bind(application)
    .bind(environment)
    .fetch_all(app.db())
    .await?;
    let open = |r: VariableRow| -> Result<Variable> {
        let context = veyra_environment::variable_context(application, r.environment_id, &r.key);
        let value = if r.secret { None } else { Some(app.engine.cipher.open(&context, &r.value_encrypted)?) };
        Ok(Variable { key: r.key, value, secret: r.secret })
    };
    Ok(Json(rows.into_iter().map(open).collect::<Result<_>>()?))
}

#[derive(Deserialize, ToSchema)]
pub struct VariableValue {
    pub value: String,
    #[serde(default)]
    pub secret: bool,
}

async fn set(app: &App, caller: &Caller, t: &Target, key: &str, b: &VariableValue) -> Result<StatusCode> {
    let application = t.application.ok_or(Error::NotFound("resource"))?;
    let mut tx = app.db().begin().await?;
    app.engine.set_variable(&mut tx, application, t.environment, key, &b.value, b.secret).await?;
    let resource = t.environment.map_or(("application", application), |e| ("environment", e));
    audit(&mut tx, t.organization, &caller.name, "variable.set", resource, json!({"key": key, "secret": b.secret})).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn unset(app: &App, caller: &Caller, t: &Target, key: &str) -> Result<StatusCode> {
    let application = t.application.ok_or(Error::NotFound("resource"))?;
    let mut tx = app.db().begin().await?;
    sqlx::query("delete from variables where application_id = $1 and environment_id is not distinct from $2 and key = $3")
        .bind(application)
        .bind(t.environment)
        .bind(key)
        .execute(&mut *tx)
        .await?;
    let resource = t.environment.map_or(("application", application), |e| ("environment", e));
    audit(&mut tx, t.organization, &caller.name, "variable.delete", resource, json!({"key": key})).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(get, path = "/applications/{id}/variables", responses((status = 200, body = Vec<Variable>)))]
async fn application_variables(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>) -> Result<Json<Vec<Variable>>> {
    let (_, t) = application(&mut *app.db().acquire().await?, id).await?;
    caller.require(rbac::APP_UPDATE, &t)?;
    variables(&app, id, None).await
}

/// Takes effect on the next deployment.
#[utoipa::path(put, path = "/applications/{id}/variables/{key}", responses((status = 204)))]
async fn set_application_variable(State(app): State<App>, caller: Caller, Path((id, key)): Path<(Uuid, String)>, Json(b): Json<VariableValue>) -> Result<StatusCode> {
    let (_, t) = application(&mut *app.db().acquire().await?, id).await?;
    caller.require(rbac::APP_UPDATE, &t)?;
    set(&app, &caller, &t, &key, &b).await
}

#[utoipa::path(delete, path = "/applications/{id}/variables/{key}", responses((status = 204)))]
async fn remove_application_variable(State(app): State<App>, caller: Caller, Path((id, key)): Path<(Uuid, String)>) -> Result<StatusCode> {
    let (_, t) = application(&mut *app.db().acquire().await?, id).await?;
    caller.require(rbac::APP_UPDATE, &t)?;
    unset(&app, &caller, &t, &key).await
}

#[utoipa::path(get, path = "/environments/{id}/variables", responses((status = 200, body = Vec<Variable>)))]
async fn environment_variables(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>) -> Result<Json<Vec<Variable>>> {
    let (e, t) = environment(&mut *app.db().acquire().await?, id).await?;
    caller.require(rbac::ENV_UPDATE, &t)?;
    variables(&app, e.application_id, Some(id)).await
}

/// Overrides the application's variable of the same name from the next deployment on.
#[utoipa::path(put, path = "/environments/{id}/variables/{key}", responses((status = 204)))]
async fn set_environment_variable(State(app): State<App>, caller: Caller, Path((id, key)): Path<(Uuid, String)>, Json(b): Json<VariableValue>) -> Result<StatusCode> {
    let (_, t) = environment(&mut *app.db().acquire().await?, id).await?;
    caller.require(rbac::ENV_UPDATE, &t)?;
    set(&app, &caller, &t, &key, &b).await
}

#[utoipa::path(delete, path = "/environments/{id}/variables/{key}", responses((status = 204)))]
async fn remove_environment_variable(State(app): State<App>, caller: Caller, Path((id, key)): Path<(Uuid, String)>) -> Result<StatusCode> {
    let (_, t) = environment(&mut *app.db().acquire().await?, id).await?;
    caller.require(rbac::ENV_UPDATE, &t)?;
    unset(&app, &caller, &t, &key).await
}
