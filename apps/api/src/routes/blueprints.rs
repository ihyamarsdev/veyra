use super::{application, check_slug, project};
use crate::{App, error::Result, extract::Caller};
use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use veyra_core::{
    Error,
    policy::Ttl,
    spec::{Finding, Severity, Spec},
};
use veyra_database::{Blueprint, BlueprintVersion, Environment, audit, fetch};
use veyra_environment::{CloneRequest, ImageChoice, Overrides, SizeChoice, VariableChoice};
use veyra_rbac::{self as rbac, Target};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{PgConnection, types::Json as Db};
use std::collections::BTreeMap;
use utoipa::ToSchema;
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;

pub fn router() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(list, create))
        .routes(routes!(get, remove))
        .routes(routes!(save))
        .routes(routes!(validate))
        .routes(routes!(publish))
        .routes(routes!(versions))
        .routes(routes!(version))
        .routes(routes!(duplicate))
        .routes(routes!(set_default))
        .routes(routes!(clone))
        .routes(routes!(connections, connect))
        .routes(routes!(disconnect))
}

/// Locks the blueprint, so that saving, publishing and deleting take turns.
async fn blueprint(db: &mut PgConnection, id: Uuid) -> Result<(Blueprint, Target)> {
    let b: Option<Blueprint> = sqlx::query_as("select * from blueprints where id = $1 and deleted_at is null for update")
        .bind(id)
        .fetch_optional(&mut *db)
        .await?;
    let b = b.ok_or(Error::NotFound("resource"))?;
    let t = target(&b);
    Ok((b, t))
}

/// Taken before any blueprint by whatever may move the default, so two requests cannot deadlock.
async fn lock_project(db: &mut PgConnection, id: Uuid) -> Result<Option<Uuid>> {
    Ok(sqlx::query_scalar("select default_blueprint_id from projects where id = $1 for update").bind(id).fetch_one(db).await?)
}

/// A grant on the application covers its blueprints.
fn target(b: &Blueprint) -> Target {
    Target {
        organization: b.organization_id,
        project: Some(b.project_id),
        application: Some(b.application_id),
        ..Default::default()
    }
}

/// Parsed here rather than by the extractor, so a mistake is reported like every other error.
fn parse(spec: Value) -> Result<Spec> {
    Ok(serde_json::from_value(spec).map_err(|e| Error::invalid(format!("invalid blueprint: {e}")))?)
}

#[utoipa::path(get, path = "/projects/{id}/blueprints", responses((status = 200, body = Vec<Blueprint>)))]
async fn list(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>) -> Result<Json<Vec<Blueprint>>> {
    let mut rows: Vec<Blueprint> =
        sqlx::query_as("select * from blueprints where project_id = $1 and deleted_at is null order by name")
            .bind(id)
            .fetch_all(app.db())
            .await?;
    rows.retain(|b| caller.grants.allows(rbac::BLUEPRINT_READ, &target(b)));
    Ok(Json(rows))
}

#[derive(Deserialize, ToSchema)]
struct NewBlueprint {
    slug: String,
    name: String,
    /// The application whose branches and pull requests get these environments.
    application_id: Uuid,
    /// May be incomplete until it is published.
    #[schema(value_type = Option<Spec>)]
    spec: Option<Value>,
}

/// Creates a draft. The first blueprint of a project becomes its default.
#[utoipa::path(post, path = "/projects/{id}/blueprints", responses((status = 201, body = Blueprint)))]
async fn create(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>, Json(b): Json<NewBlueprint>) -> Result<(StatusCode, Json<Blueprint>)> {
    let mut tx = app.db().begin().await?;
    project(&mut tx, id).await?;
    let (a, t) = application(&mut tx, b.application_id).await?;
    if a.project_id != id {
        return Err(Error::NotFound("application").into());
    }
    caller.require(rbac::BLUEPRINT_CREATE, &t)?;
    let spec = b.spec.map(parse).transpose()?.unwrap_or_default();
    let new = insert(&mut tx, &caller, &t, a.id, &b.slug, &b.name, &spec, json!({})).await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(new)))
}

#[allow(clippy::too_many_arguments)] // the columns of one row
async fn insert(tx: &mut PgConnection, caller: &Caller, t: &Target, application: Uuid, slug: &str, name: &str, spec: &Spec, origin: Value) -> Result<Blueprint> {
    check_slug(slug)?;
    if name.trim().is_empty() {
        return Err(Error::invalid("name cannot be empty").into());
    }
    let project = t.project.ok_or(Error::NotFound("project"))?;
    lock_project(tx, project).await?;
    // The application may not go while something new starts to use it.
    let alive = sqlx::query("select 1 from applications where id = $1 and deleted_at is null for share").bind(application);
    alive.fetch_optional(&mut *tx).await?.ok_or(Error::NotFound("application"))?;
    let b: Blueprint = sqlx::query_as(
        "insert into blueprints (organization_id, project_id, application_id, slug, name, draft)
         values ($1, $2, $3, $4, $5, $6) returning *",
    )
    .bind(t.organization)
    .bind(project)
    .bind(application)
    .bind(slug)
    .bind(name.trim())
    .bind(Db(spec))
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query("update projects set default_blueprint_id = coalesce(default_blueprint_id, $2) where id = $1")
        .bind(project)
        .bind(b.id)
        .execute(&mut *tx)
        .await?;
    audit(tx, t.organization, &caller.name, "blueprint.create", ("blueprint", b.id), json!({"slug": slug, "from": origin})).await?;
    Ok(b)
}

#[utoipa::path(get, path = "/blueprints/{id}", responses((status = 200, body = Blueprint)))]
async fn get(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>) -> Result<Json<Blueprint>> {
    Ok(Json(read(&app, &caller, id).await?))
}

async fn read(app: &App, caller: &Caller, id: Uuid) -> Result<Blueprint> {
    let b = fetch!(app.db(), Blueprint, "blueprints", id).await?.filter(|b| b.deleted_at.is_none());
    let b = b.ok_or(Error::NotFound("resource"))?;
    caller.require(rbac::BLUEPRINT_READ, &target(&b))?;
    Ok(b)
}

#[derive(Deserialize, ToSchema)]
struct Draft {
    /// The revision this edit started from.
    draft_revision: i32,
    name: Option<String>,
    #[schema(value_type = Spec)]
    spec: Value,
}

/// Saves the draft, finished or not. Running environments and published versions stay as they are.
#[utoipa::path(put, path = "/blueprints/{id}/draft", responses((status = 200, body = Blueprint)))]
async fn save(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>, Json(d): Json<Draft>) -> Result<Json<Blueprint>> {
    let mut tx = app.db().begin().await?;
    let (b, t) = blueprint(&mut tx, id).await?;
    caller.require(rbac::BLUEPRINT_UPDATE, &t)?;
    let spec = parse(d.spec)?;
    if d.name.as_ref().is_some_and(|n| n.trim().is_empty()) {
        return Err(Error::invalid("name cannot be empty").into());
    }
    if d.draft_revision != b.draft_revision {
        return Err(Error::conflict("someone else saved this blueprint in the meantime; reload it and apply your change again").into());
    }
    let saved = sqlx::query_as(
        "update blueprints set draft = $2, name = coalesce($3, name), draft_revision = draft_revision + 1, updated_at = now()
         where id = $1 returning *",
    )
    .bind(id)
    .bind(Db(&spec))
    .bind(d.name.as_deref().map(str::trim))
    .fetch_one(&mut *tx)
    .await?;
    audit(&mut tx, t.organization, &caller.name, "blueprint.update", ("blueprint", id), json!({"revision": b.draft_revision + 1})).await?;
    tx.commit().await?;
    Ok(Json(saved))
}

#[derive(Deserialize, ToSchema)]
struct Candidate {
    /// The saved draft without it.
    #[schema(value_type = Option<Spec>)]
    spec: Option<Value>,
}

/// Lists what is wrong, without saving anything.
#[utoipa::path(post, path = "/blueprints/{id}/validate", responses((status = 200, body = Vec<Finding>)))]
async fn validate(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>, Json(c): Json<Candidate>) -> Result<Json<Vec<Finding>>> {
    let b = read(&app, &caller, id).await?;
    Ok(Json(c.spec.map(parse).transpose()?.unwrap_or(b.draft.0).check()))
}

#[derive(Deserialize, ToSchema)]
struct Publish {
    /// The draft the caller looked at.
    draft_revision: i32,
    #[serde(default)]
    note: String,
}

#[derive(Serialize, ToSchema)]
struct Published {
    version: i32,
    /// False if the draft equals the latest version, which is then returned.
    created: bool,
}

/// Turns the draft into a version that never changes. Refused while the draft has errors.
#[utoipa::path(post, path = "/blueprints/{id}/publish", responses((status = 200, body = Published)))]
async fn publish(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>, Json(p): Json<Publish>) -> Result<Json<Published>> {
    let mut tx = app.db().begin().await?;
    let (b, t) = blueprint(&mut tx, id).await?;
    caller.require(rbac::BLUEPRINT_UPDATE, &t)?;
    if p.draft_revision != b.draft_revision {
        return Err(Error::conflict("the draft changed in the meantime; reload it before publishing").into());
    }
    let errors: Vec<String> = b.draft.check().into_iter().filter(|f| f.severity == Severity::Error).map(|f| format!("{}: {}", f.path, f.message)).collect();
    if !errors.is_empty() {
        return Err(Error::invalid(format!("fix the draft first. {}", errors.join("; "))).into());
    }
    let same: bool = sqlx::query_scalar("select exists (select 1 from blueprint_versions where blueprint_id = $1 and version = $2 and spec = $3)")
        .bind(id)
        .bind(b.latest_version)
        .bind(&b.draft)
        .fetch_one(&mut *tx)
        .await?;
    if same {
        return Ok(Json(Published { version: b.latest_version, created: false }));
    }
    let version = b.latest_version + 1;
    sqlx::query("insert into blueprint_versions (blueprint_id, version, spec, note, created_by) values ($1, $2, $3, $4, $5)")
        .bind(id)
        .bind(version)
        .bind(&b.draft)
        .bind(&p.note)
        .bind(&caller.name)
        .execute(&mut *tx)
        .await?;
    sqlx::query("update blueprints set latest_version = $2, updated_at = now() where id = $1").bind(id).bind(version).execute(&mut *tx).await?;
    audit(&mut tx, t.organization, &caller.name, "blueprint.publish", ("blueprint", id), json!({"version": version})).await?;
    tx.commit().await?;
    Ok(Json(Published { version, created: true }))
}

/// Newest first.
#[utoipa::path(get, path = "/blueprints/{id}/versions", responses((status = 200, body = Vec<BlueprintVersion>)))]
async fn versions(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>) -> Result<Json<Vec<BlueprintVersion>>> {
    read(&app, &caller, id).await?;
    let rows = sqlx::query_as("select * from blueprint_versions where blueprint_id = $1 order by version desc limit 100").bind(id);
    Ok(Json(rows.fetch_all(app.db()).await?))
}

#[utoipa::path(get, path = "/blueprints/{id}/versions/{version}", responses((status = 200, body = BlueprintVersion)))]
async fn version(State(app): State<App>, caller: Caller, Path((id, version)): Path<(Uuid, i32)>) -> Result<Json<BlueprintVersion>> {
    read(&app, &caller, id).await?;
    let row = sqlx::query_as("select * from blueprint_versions where blueprint_id = $1 and version = $2").bind(id).bind(version);
    Ok(Json(row.fetch_optional(app.db()).await?.ok_or(Error::NotFound("version"))?))
}

#[derive(Deserialize, ToSchema)]
struct Copy {
    slug: String,
    name: String,
    /// Another application of the organization, whose project gets the copy. The same one without it.
    #[serde(default)]
    application_id: Option<Uuid>,
}

/// A new draft with the content of this one, here or for another application. Its history does not come along.
#[utoipa::path(post, path = "/blueprints/{id}/duplicate", responses((status = 201, body = Blueprint)))]
async fn duplicate(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>, Json(c): Json<Copy>) -> Result<(StatusCode, Json<Blueprint>)> {
    let mut tx = app.db().begin().await?;
    let b = read(&app, &caller, id).await?;
    let to = c.application_id.unwrap_or(b.application_id);
    let (_, t) = application(&mut tx, to).await?;
    caller.require(rbac::BLUEPRINT_CREATE, &t)?;
    if t.organization != b.organization_id {
        return Err(Error::invalid("a blueprint stays within its organization").into());
    }
    // Its policy was told about the application that has the blueprint, not about this one.
    if to != b.application_id && matches!(caller.kind, veyra_auth::Kind::Agent(_)) {
        return Err(Error::forbidden("an agent's token copies a blueprint only for the same application").into());
    }
    let new = insert(&mut tx, &caller, &t, to, &c.slug, &c.name, &b.draft, json!({"blueprint": id})).await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(new)))
}

#[derive(Deserialize, ToSchema)]
struct NewDefault {
    blueprint_id: Uuid,
}

/// Chooses the blueprint used when a request names none.
#[utoipa::path(put, path = "/projects/{id}/default-blueprint", responses((status = 204)))]
async fn set_default(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>, Json(d): Json<NewDefault>) -> Result<StatusCode> {
    let mut tx = app.db().begin().await?;
    let (_, t) = project(&mut tx, id).await?;
    caller.require(rbac::PROJECT_UPDATE, &t)?;
    lock_project(&mut tx, id).await?;
    let (b, _) = blueprint(&mut tx, d.blueprint_id).await?;
    if b.project_id != id {
        return Err(Error::NotFound("blueprint").into());
    }
    sqlx::query("update projects set default_blueprint_id = $2 where id = $1").bind(id).bind(b.id).execute(&mut *tx).await?;
    audit(&mut tx, t.organization, &caller.name, "project.default_blueprint", ("project", id), json!({"blueprint": b.id})).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Refused for the default while another blueprint could take its place.
#[utoipa::path(delete, path = "/blueprints/{id}", responses((status = 204)))]
async fn remove(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>) -> Result<StatusCode> {
    let mut tx = app.db().begin().await?;
    let project: Option<Uuid> = sqlx::query_scalar("select project_id from blueprints where id = $1").bind(id).fetch_optional(&mut *tx).await?;
    let default = lock_project(&mut tx, project.ok_or(Error::NotFound("resource"))?).await?;
    let (b, t) = blueprint(&mut tx, id).await?;
    caller.require(rbac::BLUEPRINT_DELETE, &t)?;
    if default == Some(id) {
        let others: bool = sqlx::query_scalar("select exists (select 1 from blueprints where project_id = $1 and id <> $2 and deleted_at is null)")
            .bind(b.project_id)
            .bind(id)
            .fetch_one(&mut *tx)
            .await?;
        if others {
            return Err(Error::conflict("this is the project's default; choose another default first").into());
        }
        sqlx::query("update projects set default_blueprint_id = null where id = $1").bind(b.project_id).execute(&mut *tx).await?;
    }
    sqlx::query("update blueprints set deleted_at = now() where id = $1").bind(id).execute(&mut *tx).await?;
    audit(&mut tx, t.organization, &caller.name, "blueprint.delete", ("blueprint", id), json!({"slug": b.slug})).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

fn yes() -> bool {
    true
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct NewClone {
    /// Defaults to the latest version.
    version: Option<i32>,
    name: String,
    branch: Option<String>,
    /// Defaults to the head of the branch, if the blueprint needs a commit at all.
    commit_sha: Option<String>,
    ttl: Option<Ttl>,
    /// One name under the cluster's preview domain, in place of the blueprint's template.
    domain: Option<String>,
    #[serde(default)]
    images: BTreeMap<String, ImageChoice>,
    #[serde(default)]
    variables: Vec<VariableChoice>,
    /// Values of the blueprint's parameters, by name. Kept for later deployments.
    #[serde(default)]
    parameters: BTreeMap<String, String>,
    /// Replicas and resources by service, instead of the blueprint's. Kept for later deployments.
    #[serde(default)]
    sizes: BTreeMap<String, SizeChoice>,
    /// Without it the environment waits, and holds no namespace, until its first deployment.
    #[serde(default = "yes")]
    deploy: bool,
}

/// Creates an environment with everything in a published version. Data, passwords and addresses are its own.
#[utoipa::path(post, path = "/blueprints/{id}/clone", responses((status = 201, body = Environment)))]
async fn clone(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>, Json(c): Json<NewClone>) -> Result<(StatusCode, Json<Environment>)> {
    let b = read(&app, &caller, id).await?;
    let t = target(&b);
    caller.require(rbac::BLUEPRINT_CLONE, &t)?;
    caller.require(rbac::ENV_CREATE, &t)?;
    caller.unbound()?;
    check_slug(&c.name)?;
    super::check_use(&app, &caller, b.application_id, &t).await?;
    let request = CloneRequest {
        version: c.version,
        name: c.name,
        branch: c.branch,
        commit: c.commit_sha,
        overrides: Overrides { images: c.images, variables: c.variables, parameters: c.parameters, sizes: c.sizes, domain: c.domain },
        ttl: c.ttl,
        deploy: c.deploy,
        actor: caller.name.clone(),
        correlation_id: caller.request_id,
    };
    Ok((StatusCode::CREATED, Json(app.engine.clone_blueprint(id, request).await?)))
}

#[derive(sqlx::FromRow, Serialize, ToSchema)]
struct SecretConnection {
    name: String,
    created_at: chrono::DateTime<chrono::Utc>,
}

/// Doppler configs whose secrets the project's blueprints may name. Tokens are never shown.
#[utoipa::path(get, path = "/projects/{id}/secret-connections", responses((status = 200, body = Vec<SecretConnection>)))]
async fn connections(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>) -> Result<Json<Vec<SecretConnection>>> {
    let (_, t) = project(&mut *app.db().acquire().await?, id).await?;
    caller.require(rbac::PROJECT_READ, &t)?;
    Ok(Json(sqlx::query_as("select name, created_at from secret_connections where project_id = $1 order by name").bind(id).fetch_all(app.db()).await?))
}

#[derive(Deserialize, ToSchema)]
struct NewConnection {
    name: String,
    /// A read-only Doppler service token of one config made for previews.
    token: String,
}

/// Adds a connection, or gives an existing one a new token. The token is tried first.
#[utoipa::path(post, path = "/projects/{id}/secret-connections", responses((status = 204)))]
async fn connect(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>, Json(c): Json<NewConnection>) -> Result<StatusCode> {
    let (_, t) = project(&mut *app.db().acquire().await?, id).await?;
    caller.require(rbac::PROJECT_UPDATE, &t)?;
    app.engine.connect_secrets(t.organization, id, &c.name, c.token.trim(), &caller.name).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Environments that still name it fail on their next deployment.
#[utoipa::path(delete, path = "/projects/{id}/secret-connections/{name}", responses((status = 204)))]
async fn disconnect(State(app): State<App>, caller: Caller, Path((id, name)): Path<(Uuid, String)>) -> Result<StatusCode> {
    let mut tx = app.db().begin().await?;
    let (_, t) = project(&mut tx, id).await?;
    caller.require(rbac::PROJECT_UPDATE, &t)?;
    let gone = sqlx::query("delete from secret_connections where project_id = $1 and name = $2").bind(id).bind(&name).execute(&mut *tx).await?;
    if gone.rows_affected() == 0 {
        return Err(Error::NotFound("resource").into());
    }
    audit(&mut tx, t.organization, &caller.name, "project.secret_connection.delete", ("project", id), json!({"name": name})).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}
