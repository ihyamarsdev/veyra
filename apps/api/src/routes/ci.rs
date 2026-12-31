use super::{application, environment_target, project};
use crate::{App, error::Result, extract::Caller};
use axum::{
    Json,
    extract::{Path, Query, State},
    http::StatusCode,
};
use chrono::{DateTime, Utc};
use veyra_auth::{CiIdentity, Kind};
use veyra_core::{
    Error,
    crypto::{random_token, sha256_hex},
    naming::is_repository,
    policy::{Policy, Ttl, glob_match, validate_glob},
};
use veyra_database::{Application, Environment, audit};
use veyra_environment::{DeployRequest, ImageChoice, Overrides, SizeChoice, Source, Trigger, VariableChoice};
use veyra_rbac::{self as rbac, Target};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::FromRow;
use std::collections::BTreeMap;
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;

/// What pipelines call.
pub fn operations() -> OpenApiRouter<App> {
    OpenApiRouter::new().routes(routes!(deploy)).routes(routes!(cleanup)).routes(routes!(status)).routes(routes!(extend)).routes(routes!(redeploy)).routes(routes!(stop)).routes(routes!(start)).routes(routes!(cancel)).routes(routes!(run_job))
}

/// How administrators decide what pipelines may do.
pub fn management() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(list_policies, create_policy))
        .routes(routes!(remove_policy))
        .routes(routes!(list_credentials, create_credential))
        .routes(routes!(revoke_credential))
}

#[derive(Serialize, ToSchema)]
struct CiEnvironment {
    id: Uuid,
    name: String,
    status: String,
    message: Option<String>,
    /// Set once the environment is ready.
    preview_url: Option<String>,
    expires_at: DateTime<Utc>,
    /// The newest one.
    deployment: Option<CiDeployment>,
    /// Absent if it runs the application alone.
    blueprint: Option<CiBlueprint>,
}

#[derive(FromRow, Serialize, ToSchema)]
struct CiDeployment {
    id: Uuid,
    number: i32,
    status: String,
    error: Option<String>,
}

#[derive(FromRow, Serialize, ToSchema)]
struct CiBlueprint {
    slug: String,
    version: i32,
}

async fn view(app: &App, e: Environment) -> Result<CiEnvironment> {
    let deployment = sqlx::query_as("select id, number, status, error from deployments where environment_id = $1 order by number desc limit 1")
        .bind(e.id).fetch_optional(app.db()).await?;
    let blueprint = sqlx::query_as("select b.slug, v.version from blueprint_versions v join blueprints b on b.id = v.blueprint_id where v.id = $1")
        .bind(e.blueprint_version_id).fetch_optional(app.db()).await?;
    Ok(CiEnvironment {
        id: e.id,
        name: e.name,
        preview_url: Some(e.preview_url).filter(|u| e.status == "ready" && !u.is_empty()),
        status: e.status,
        message: e.status_message,
        expires_at: e.expires_at,
        deployment,
        blueprint,
    })
}

/// The limits of a pipeline. A person has none beyond their roles.
fn pipeline(caller: &Caller) -> Option<&CiIdentity> {
    match &caller.kind {
        Kind::Ci(ci) => Some(ci),
        Kind::User(_) | Kind::Token(_) | Kind::Agent(_) => None,
    }
}

/// By slug, and only what the caller may see. A pipeline sees its own project.
async fn find_application(app: &App, caller: &Caller, organization: Option<&str>, project: &str, application: Option<&str>) -> Result<Application> {
    let mut found: Vec<Application> = sqlx::query_as(
        "select a.* from applications a join projects p on p.id = a.project_id join organizations o on o.id = a.organization_id
         where p.slug = $1 and a.deleted_at is null and p.archived_at is null
           and case when $2::text is null then a.id = primary_application(p.id) else a.slug = $2 end
           and ($3::text is null or o.slug = $3) and ($4::uuid is null or p.id = $4)",
    )
    .bind(project)
    .bind(application.filter(|a| !a.is_empty()))
    .bind(organization.filter(|o| !o.is_empty()))
    .bind(pipeline(caller).map(|ci| ci.project_id))
    .fetch_all(app.db())
    .await?;
    if pipeline(caller).is_none() {
        found.retain(|a| caller.grants.allows(rbac::ENV_READ, &super::application_target(a)));
    }
    if found.len() > 1 {
        return Err(Error::conflict("several organizations have this project, so name one").into());
    }
    Ok(found.pop().ok_or(Error::NotFound("application"))?)
}

fn check_branch(caller: &Caller, branch: &str) -> Result<()> {
    if pipeline(caller).is_none_or(|ci| ci.branches.iter().any(|g| glob_match(g, branch))) {
        return Ok(());
    }
    Err(Error::forbidden(format!("the trust policy does not cover branch '{branch}'")).into())
}

#[derive(Deserialize, ToSchema)]
struct DeployBody {
    /// Slug; needed only if several organizations have this project.
    organization: Option<String>,
    project: String,
    /// Defaults to the one of the project's default blueprint, or its only one.
    application: Option<String>,
    source: SourceBody,
    ttl: Option<Ttl>,
    /// `sha256:...` of the image the pipeline pushed. Without it the tag is looked up.
    image_digest: Option<String>,
    /// Slug, used when the environment is made. Defaults to the project's default blueprint.
    blueprint: Option<String>,
    /// One name under the cluster's preview domain, used when the environment is made.
    domain: Option<String>,
    /// Kept for later deployments, like the variables.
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
}

#[derive(Deserialize, ToSchema)]
struct SourceBody {
    /// `branch`, `pull_request`, `workflow` or `manual`.
    r#type: String,
    branch: String,
    /// Defaults to the commit that started the run, or the head of the branch.
    commit_sha: Option<String>,
    pull_request_number: Option<i64>,
    /// Of a `manual` environment, which any number of runs may share.
    name: Option<String>,
}

impl DeployBody {
    /// What the environment belongs to, and the branch it runs.
    fn source(&self, a: &Application) -> Result<(Source, String)> {
        let branch = if self.source.branch.is_empty() { &a.default_branch } else { &self.source.branch };
        let source = match (self.source.r#type.as_str(), self.source.pull_request_number, &self.source.name) {
            ("branch", None, None) => Source::Branch,
            ("workflow", None, None) => Source::Workflow,
            ("pull_request", Some(n), None) => Source::PullRequest(n),
            ("manual", None, Some(name)) => {
                super::check_slug(name)?;
                Source::Manual(name.clone())
            }
            _ => return Err(Error::invalid("source.type does not match pull_request_number and name").into()),
        };
        Ok((source, branch.clone()))
    }
}

async fn existing(app: &App, application: Uuid, source: &Source, branch: &str) -> Result<Option<Environment>> {
    Ok(match source {
        Source::Manual(name) => app.engine.find_named(application, name).await?,
        Source::PullRequest(n) => app.engine.find(application, Some(branch), Some(*n)).await?,
        _ => app.engine.find(application, Some(branch), None).await?,
    })
}

/// What a request to one of these endpoints is about, found the way the endpoint itself will find it.
pub async fn about(app: &App, caller: &Caller, request: &axum::http::request::Parts, body: &serde_json::Value) -> Result<(Application, Option<Environment>)> {
    fn read<T: serde::de::DeserializeOwned>(body: &serde_json::Value) -> Result<T> {
        Ok(serde_json::from_value(body.clone()).map_err(|e| Error::invalid(e.to_string()))?)
    }
    if request.uri.path().ends_with("/deploy") && !request.uri.path().ends_with("/redeploy") {
        let b: DeployBody = read(body)?;
        let a = find_application(app, caller, b.organization.as_deref(), &b.project, b.application.as_deref()).await?;
        let (source, branch) = b.source(&a)?;
        let e = existing(app, a.id, &source, &branch).await?;
        return Ok((a, e));
    }
    let s: Selector = match request.method {
        axum::http::Method::GET => Query::try_from_uri(&request.uri).map_err(|e| Error::invalid(e.to_string()))?.0,
        _ => read(body)?,
    };
    let a = find_application(app, caller, s.organization.as_deref(), &s.project, s.application.as_deref()).await?;
    let e = lookup(app, &a, &s).await?;
    Ok((a, e))
}

/// Creates or updates the environment of a branch, a pull request or a name.
#[utoipa::path(post, path = "/ci/environments/deploy", responses((status = 202, body = CiEnvironment)))]
async fn deploy(State(app): State<App>, caller: Caller, Json(b): Json<DeployBody>) -> Result<(StatusCode, Json<CiEnvironment>)> {
    let a = find_application(&app, &caller, b.organization.as_deref(), &b.project, b.application.as_deref()).await?;
    let (source, branch) = b.source(&a)?;
    let number = b.source.pull_request_number;
    let target = super::application_target(&a);
    caller.require(rbac::ENV_DEPLOY, &target)?;
    match &existing(&app, a.id, &source, &branch).await? {
        None => caller.require(rbac::ENV_CREATE, &target)?,
        // A name may stand for another branch by now; both have to be the caller's.
        Some(e) => own(&caller, e)?,
    }
    super::check_use(&app, &caller, a.id, &target).await?;
    check_branch(&caller, &branch)?;
    let mut commit = b.source.commit_sha.filter(|c| !c.is_empty());
    let mut verify_commit = commit.is_some();
    let ci = pipeline(&caller);
    let claims = ci.and_then(|c| c.claims.as_ref());
    if let Some(claims) = claims
        && claims.proves(&branch, commit.as_deref(), number)?
    {
        commit = Some(claims.sha.clone());
        verify_commit = false;
    }
    let request = DeployRequest {
        source,
        branch,
        commit,
        verify_commit,
        digest: b.image_digest.filter(|d| !d.is_empty()),
        trigger: if ci.is_some() { Trigger::Ci } else { Trigger::Cli },
        ttl: b.ttl,
        max_ttl: ci.and_then(|c| c.max_ttl),
        policy: Policy::default(),
        blueprint: b.blueprint.filter(|s| !s.is_empty()),
        overrides: Overrides { images: b.images, variables: b.variables, parameters: b.parameters, sizes: b.sizes, domain: b.domain.filter(|d| !d.is_empty()) },
        variables: BTreeMap::new(),
        actor: caller.name.clone(),
        at: None,
        run: claims.map(|c| (c.run_id, c.run_attempt as i32)),
        correlation_id: caller.request_id,
    };
    let env = app.engine.deploy(a.id, request).await?;
    Ok((StatusCode::ACCEPTED, Json(view(&app, env).await?)))
}

#[derive(Deserialize, ToSchema, IntoParams)]
#[into_params(parameter_in = Query)]
struct Selector {
    organization: Option<String>,
    project: String,
    application: Option<String>,
    /// One of the following four.
    environment_id: Option<Uuid>,
    pull_request_number: Option<i64>,
    branch: Option<String>,
    name: Option<String>,
}

async fn lookup(app: &App, a: &Application, s: &Selector) -> Result<Option<Environment>> {
    Ok(match (s.environment_id, &s.name) {
        (Some(id), _) => {
            let e = super::environment(&mut *app.db().acquire().await?, id).await?.0;
            Some(e).filter(|e| e.application_id == a.id)
        }
        (None, Some(name)) => app.engine.find_named(a.id, name).await?,
        (None, None) if s.branch.is_none() && s.pull_request_number.is_none() => {
            return Err(Error::invalid("give environment_id, name, pull_request_number or branch").into());
        }
        (None, None) => app.engine.find(a.id, s.branch.as_deref(), s.pull_request_number).await?,
    })
}

async fn select(app: &App, caller: &Caller, s: &Selector, permission: &str) -> Result<Option<Environment>> {
    let a = find_application(app, caller, s.organization.as_deref(), &s.project, s.application.as_deref()).await?;
    caller.require(permission, &super::application_target(&a))?;
    let env = lookup(app, &a, s).await?;
    if let Some(e) = &env {
        caller.require(permission, &environment_target(e))?;
        check_branch(caller, &e.source_branch)?;
    }
    Ok(env)
}

/// Runs started by a push or pull request may change only their own environment.
fn own(caller: &Caller, e: &Environment) -> Result<()> {
    if let Some(c) = pipeline(caller).and_then(|ci| ci.claims.as_ref()) {
        let number = e.pull_request_number.filter(|_| c.event_name == "pull_request");
        c.proves(&e.source_branch, None, number)?;
    }
    Ok(())
}

/// An environment that exists and that the caller may change.
async fn mine(app: &App, caller: &Caller, s: &Selector, permission: &str) -> Result<Environment> {
    let env = select(app, caller, s, permission).await?.ok_or(Error::NotFound("environment"))?;
    own(caller, &env)?;
    Ok(env)
}

async fn again(app: &App, id: Uuid) -> Result<Json<CiEnvironment>> {
    let env = super::environment(&mut *app.db().acquire().await?, id).await?.0;
    Ok(Json(view(app, env).await?))
}

#[utoipa::path(get, path = "/ci/environments/status", params(Selector), responses((status = 200, body = CiEnvironment)))]
async fn status(State(app): State<App>, caller: Caller, Query(s): Query<Selector>) -> Result<Json<CiEnvironment>> {
    let env = select(&app, &caller, &s, rbac::ENV_READ).await?.ok_or(Error::NotFound("environment"))?;
    Ok(Json(view(&app, env).await?))
}

#[derive(Serialize, ToSchema)]
struct Cleanup {
    /// Absent if there was nothing to delete.
    id: Option<Uuid>,
    status: &'static str,
}

/// Deletes an environment. Succeeds if it is already gone.
#[utoipa::path(post, path = "/ci/environments/cleanup", responses((status = 202, body = Cleanup)))]
async fn cleanup(State(app): State<App>, caller: Caller, Json(s): Json<Selector>) -> Result<(StatusCode, Json<Cleanup>)> {
    let env = select(&app, &caller, &s, rbac::ENV_DELETE).await?.filter(|e| e.deleted_at.is_none());
    let Some(env) = env else {
        return Ok((StatusCode::ACCEPTED, Json(Cleanup { id: None, status: "deleted" })));
    };
    own(&caller, &env)?;
    // The run may have waited in a queue while the branch was pushed again.
    let claims = pipeline(&caller).and_then(|ci| ci.claims.as_ref());
    if claims.is_some_and(|c| c.event_name == "delete") && app.engine.branch_exists(env.application_id, &env.source_branch).await? {
        return Err(Error::conflict(format!("branch '{}' exists again", env.source_branch)).into());
    }
    app.engine.delete(env.id, "requested by a workflow", &caller.name, caller.request_id).await?;
    Ok((StatusCode::ACCEPTED, Json(Cleanup { id: Some(env.id), status: "deleting" })))
}

#[derive(Deserialize, ToSchema)]
struct ExtendBody {
    #[serde(flatten)]
    selector: Selector,
    ttl: Ttl,
}

#[utoipa::path(post, path = "/ci/environments/extend", responses((status = 200, body = CiEnvironment)))]
async fn extend(State(app): State<App>, caller: Caller, Json(b): Json<ExtendBody>) -> Result<Json<CiEnvironment>> {
    let env = mine(&app, &caller, &b.selector, rbac::ENV_TTL).await?;
    let limit = pipeline(&caller).and_then(|ci| ci.max_ttl);
    let env = app.engine.extend(env.id, b.ttl, limit, &caller.name, caller.request_id).await?;
    Ok(Json(view(&app, env).await?))
}

#[derive(Deserialize, ToSchema)]
struct RedeployBody {
    #[serde(flatten)]
    selector: Selector,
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
    /// After a failure or a cancel: without the jobs that had already succeeded.
    #[serde(default)]
    retry: bool,
}

/// Runs the commit it already has again, with other images, variables or parameters if any are given.
#[utoipa::path(post, path = "/ci/environments/redeploy", responses((status = 202, body = CiEnvironment)))]
async fn redeploy(State(app): State<App>, caller: Caller, Json(b): Json<RedeployBody>) -> Result<(StatusCode, Json<CiEnvironment>)> {
    let env = mine(&app, &caller, &b.selector, rbac::ENV_DEPLOY).await?;
    super::check_use(&app, &caller, env.application_id, &environment_target(&env)).await?;
    let overrides = Overrides { images: b.images, variables: b.variables, parameters: b.parameters, sizes: b.sizes, domain: None };
    if b.retry {
        app.engine.retry(env.id, overrides, &caller.name, caller.request_id).await?;
    } else {
        app.engine.redeploy_with(env.id, None, overrides, if pipeline(&caller).is_some() { "ci" } else { "cli" }, &caller.name, caller.request_id).await?;
    }
    Ok((StatusCode::ACCEPTED, again(&app, env.id).await?))
}

/// Removes the pods and keeps the data.
#[utoipa::path(post, path = "/ci/environments/stop", responses((status = 202, body = CiEnvironment)))]
async fn stop(State(app): State<App>, caller: Caller, Json(s): Json<Selector>) -> Result<(StatusCode, Json<CiEnvironment>)> {
    let env = mine(&app, &caller, &s, rbac::ENV_STOP).await?;
    app.engine.stop(env.id, &caller.name, caller.request_id).await?;
    Ok((StatusCode::ACCEPTED, again(&app, env.id).await?))
}

#[utoipa::path(post, path = "/ci/environments/start", responses((status = 202, body = CiEnvironment)))]
async fn start(State(app): State<App>, caller: Caller, Json(s): Json<Selector>) -> Result<(StatusCode, Json<CiEnvironment>)> {
    let env = mine(&app, &caller, &s, rbac::ENV_START).await?;
    app.engine.start(env.id, &caller.name, caller.request_id).await?;
    Ok((StatusCode::ACCEPTED, again(&app, env.id).await?))
}

#[derive(Deserialize, ToSchema)]
struct RunJobBody {
    #[serde(flatten)]
    selector: Selector,
    job: String,
}

/// Runs one job again, while everything else goes on. `/environments/{id}/jobs` tells how it went.
#[utoipa::path(post, path = "/ci/environments/run-job", responses((status = 202, body = CiEnvironment)))]
async fn run_job(State(app): State<App>, caller: Caller, Json(b): Json<RunJobBody>) -> Result<(StatusCode, Json<CiEnvironment>)> {
    let env = mine(&app, &caller, &b.selector, rbac::ENV_DEPLOY).await?;
    super::check_use(&app, &caller, env.application_id, &environment_target(&env)).await?;
    app.engine.run_job(env.id, &b.job, &caller.name, caller.request_id).await?;
    Ok((StatusCode::ACCEPTED, again(&app, env.id).await?))
}

#[derive(Deserialize, ToSchema)]
struct CancelBody {
    #[serde(flatten)]
    selector: Selector,
    /// Also ends a migration in progress, which can leave the database half changed.
    #[serde(default)]
    force: bool,
}

/// Gives up the deployment in progress. What ran before it keeps running.
#[utoipa::path(post, path = "/ci/environments/cancel", responses((status = 202, body = CiEnvironment)))]
async fn cancel(State(app): State<App>, caller: Caller, Json(b): Json<CancelBody>) -> Result<(StatusCode, Json<CiEnvironment>)> {
    let env = mine(&app, &caller, &b.selector, rbac::ENV_DEPLOY).await?;
    let id = env.id;
    let latest = view(&app, env).await?.deployment.ok_or(Error::NotFound("deployment"))?;
    app.engine.cancel(latest.id, b.force, &caller.name, caller.request_id).await?;
    Ok((StatusCode::ACCEPTED, again(&app, id).await?))
}

#[derive(FromRow, Serialize, ToSchema)]
struct TrustPolicy {
    id: Uuid,
    project_id: Uuid,
    /// Absent: every application in the project.
    application_id: Option<Uuid>,
    repository: String,
    /// Pinned by the first accepted token if not given.
    repository_id: Option<i64>,
    branches: Vec<String>,
    workflows: Vec<String>,
    events: Vec<String>,
    permissions: Vec<String>,
    max_ttl: Option<String>,
    created_at: DateTime<Utc>,
}

/// Permission to manage CI identities at a project or one of its applications.
async fn manage(app: &App, caller: &Caller, project_id: Uuid, application_id: Option<Uuid>) -> Result<Target> {
    let mut db = app.db().acquire().await?;
    let target = match application_id {
        None => project(&mut db, project_id).await?.1,
        Some(id) => application(&mut db, id).await?.1,
    };
    if target.project != Some(project_id) {
        return Err(Error::NotFound("application").into());
    }
    caller.require(rbac::ROLES_MANAGE, &target)?;
    Ok(target)
}

#[utoipa::path(get, path = "/projects/{id}/ci-policies", responses((status = 200, body = Vec<TrustPolicy>)))]
async fn list_policies(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>) -> Result<Json<Vec<TrustPolicy>>> {
    manage(&app, &caller, id, None).await?;
    let rows = sqlx::query_as("select * from ci_trust_policies where project_id = $1 order by created_at").bind(id);
    Ok(Json(rows.fetch_all(app.db()).await?))
}

#[derive(Deserialize, ToSchema)]
struct NewTrustPolicy {
    application_id: Option<Uuid>,
    repository: String,
    repository_id: Option<i64>,
    /// Globs of branches that may be deployed.
    branches: Vec<String>,
    /// Globs of workflow file names, for example `preview.yml`.
    workflows: Vec<String>,
    #[serde(default = "events")]
    events: Vec<String>,
    permissions: Vec<String>,
    max_ttl: Option<Ttl>,
}
fn events() -> Vec<String> {
    ["push", "pull_request", "delete", "workflow_dispatch"].map(Into::into).into()
}

/// Lets workflows of one repository act on this project, within the given limits.
#[utoipa::path(post, path = "/projects/{id}/ci-policies", responses((status = 201, body = TrustPolicy)))]
async fn create_policy(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>, Json(b): Json<NewTrustPolicy>) -> Result<(StatusCode, Json<TrustPolicy>)> {
    let target = manage(&app, &caller, id, b.application_id).await?;
    if !is_repository(&b.repository) {
        return Err(Error::invalid("repository must look like owner/name").into());
    }
    if b.branches.is_empty() || b.workflows.is_empty() || b.permissions.is_empty() || b.events.is_empty() {
        return Err(Error::invalid("branches, workflows, events and permissions cannot be empty").into());
    }
    if b.events.iter().any(|e| e == "pull_request_target") {
        return Err(Error::invalid("pull_request_target is never accepted").into());
    }
    b.branches.iter().chain(&b.workflows).try_for_each(|g| validate_glob(g))?;
    rbac::validate(&b.permissions, rbac::CI_ALLOWED)?;
    caller.require_all(&b.permissions, &target)?;
    let mut tx = app.db().begin().await?;
    let policy: TrustPolicy = sqlx::query_as(
        "insert into ci_trust_policies (organization_id, project_id, application_id, repository, repository_id, branches,
             workflows, events, permissions, max_ttl)
         values ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10) returning *",
    )
    .bind(target.organization)
    .bind(id)
    .bind(b.application_id)
    .bind(&b.repository)
    .bind(b.repository_id)
    .bind(&b.branches)
    .bind(&b.workflows)
    .bind(&b.events)
    .bind(&b.permissions)
    .bind(b.max_ttl.map(String::from))
    .fetch_one(&mut *tx)
    .await?;
    audit(&mut tx, target.organization, &caller.name, "ci_policy.create", ("ci_policy", policy.id),
        json!({"repository": b.repository, "branches": b.branches, "workflows": b.workflows, "permissions": b.permissions})).await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(policy)))
}

#[derive(FromRow)]
struct Owned {
    project_id: Uuid,
    application_id: Option<Uuid>,
}

/// Also ends every session issued under it.
#[utoipa::path(delete, path = "/ci-policies/{id}", responses((status = 204)))]
async fn remove_policy(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>) -> Result<StatusCode> {
    let o: Option<Owned> =
        sqlx::query_as("select * from ci_trust_policies where id = $1").bind(id).fetch_optional(app.db()).await?;
    let o = o.ok_or(Error::NotFound("resource"))?;
    let target = manage(&app, &caller, o.project_id, o.application_id).await?;
    let mut tx = app.db().begin().await?;
    sqlx::query("delete from ci_trust_policies where id = $1").bind(id).execute(&mut *tx).await?;
    audit(&mut tx, target.organization, &caller.name, "ci_policy.delete", ("ci_policy", id), json!({})).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(FromRow, Serialize, ToSchema)]
struct Credential {
    id: Uuid,
    project_id: Uuid,
    application_id: Option<Uuid>,
    name: String,
    permissions: Vec<String>,
    expires_at: DateTime<Utc>,
    revoked_at: Option<DateTime<Utc>>,
    last_used_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
}

#[utoipa::path(get, path = "/projects/{id}/api-credentials", responses((status = 200, body = Vec<Credential>)))]
async fn list_credentials(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>) -> Result<Json<Vec<Credential>>> {
    manage(&app, &caller, id, None).await?;
    let rows = sqlx::query_as("select * from api_credentials where project_id = $1 order by created_at").bind(id);
    Ok(Json(rows.fetch_all(app.db()).await?))
}

#[derive(Deserialize, ToSchema)]
struct NewCredential {
    name: String,
    application_id: Option<Uuid>,
    permissions: Vec<String>,
    /// At most `8760h`.
    expires_in: Ttl,
}

#[derive(Serialize, ToSchema)]
struct CreatedCredential {
    #[serde(flatten)]
    credential: Credential,
    /// Shown only now.
    token: String,
}

/// A bearer token for CI systems that cannot use OIDC.
#[utoipa::path(post, path = "/projects/{id}/api-credentials", responses((status = 201, body = CreatedCredential)))]
async fn create_credential(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>, Json(b): Json<NewCredential>) -> Result<(StatusCode, Json<CreatedCredential>)> {
    let target = manage(&app, &caller, id, b.application_id).await?;
    if b.expires_in > Ttl::hours(8760) {
        return Err(Error::invalid("expires_in cannot exceed 8760h").into());
    }
    if b.permissions.is_empty() {
        return Err(Error::invalid("permissions cannot be empty").into());
    }
    rbac::validate(&b.permissions, rbac::CI_ALLOWED)?;
    caller.require_all(&b.permissions, &target)?;
    let token = random_token("vey_");
    let mut tx = app.db().begin().await?;
    let credential: Credential = sqlx::query_as(
        "insert into api_credentials (organization_id, project_id, application_id, name, token_hash, permissions, expires_at)
         values ($1, $2, $3, $4, $5, $6, $7) returning *",
    )
    .bind(target.organization)
    .bind(id)
    .bind(b.application_id)
    .bind(&b.name)
    .bind(sha256_hex(&token))
    .bind(&b.permissions)
    .bind(Utc::now() + b.expires_in.duration())
    .fetch_one(&mut *tx)
    .await?;
    audit(&mut tx, target.organization, &caller.name, "api_credential.create", ("api_credential", credential.id),
        json!({"name": b.name, "permissions": b.permissions})).await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(CreatedCredential { credential, token })))
}

#[utoipa::path(delete, path = "/api-credentials/{id}", responses((status = 204)))]
async fn revoke_credential(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>) -> Result<StatusCode> {
    let o: Option<Owned> =
        sqlx::query_as("select * from api_credentials where id = $1").bind(id).fetch_optional(app.db()).await?;
    let o = o.ok_or(Error::NotFound("resource"))?;
    let target = manage(&app, &caller, o.project_id, o.application_id).await?;
    let mut tx = app.db().begin().await?;
    sqlx::query("update api_credentials set revoked_at = coalesce(revoked_at, now()) where id = $1").bind(id).execute(&mut *tx).await?;
    audit(&mut tx, target.organization, &caller.name, "api_credential.revoke", ("api_credential", id), json!({})).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}
