use super::{InOrganization, application, environment, environment_target};
use crate::{App, error::Result, extract::Caller};
use axum::{
    Json,
    extract::{Path, Query, State},
    http::StatusCode,
};
use chrono::{DateTime, Utc};
use veyra_core::{
    Error,
    policy::{Policy, Resources, Ttl},
};
use veyra_database::{Cluster, Deployment, Environment, EnvironmentEvent, fetch};
use veyra_environment::{DeployRequest, Source, Trigger};
use veyra_kubernetes::kube::Client;
use veyra_rbac::{self as rbac};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::FromRow;
use std::collections::BTreeMap;
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;

pub fn router() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(list))
        .routes(routes!(of_application, create))
        .routes(routes!(get, remove))
        .routes(routes!(deploy))
        .routes(routes!(restart))
        .routes(routes!(stop))
        .routes(routes!(start))
        .routes(routes!(extend))
        .routes(routes!(events))
        .routes(routes!(deployments))
        .routes(routes!(build_log))
        .routes(routes!(logs))
        .routes(routes!(usage))
        .routes(routes!(services))
        .routes(routes!(steps))
        .routes(routes!(cancel))
        .routes(routes!(retry))
        .routes(routes!(run_job))
        .routes(routes!(jobs))
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
struct Deleted {
    /// Also return the 200 most recently created environments that are gone.
    #[serde(default)]
    include_deleted: bool,
}

/// Every environment in the organization the caller can read.
#[utoipa::path(get, path = "/environments", params(InOrganization, Deleted), responses((status = 200, body = Vec<Environment>)))]
async fn list(State(app): State<App>, caller: Caller, Query(q): Query<InOrganization>, Query(d): Query<Deleted>) -> Result<Json<Vec<Environment>>> {
    let mut rows: Vec<Environment> = sqlx::query_as(
        "(select * from environments where organization_id = $1 and deleted_at is null)
         union all
         (select * from environments where $2 and organization_id = $1 and deleted_at is not null order by created_at desc limit 200)
         order by created_at desc",
    )
    .bind(q.organization_id)
    .bind(d.include_deleted)
    .fetch_all(app.db())
    .await?;
    rows.retain(|e| caller.grants.allows(rbac::ENV_READ, &environment_target(e)));
    Ok(Json(rows))
}

#[utoipa::path(get, path = "/applications/{id}/environments", responses((status = 200, body = Vec<Environment>)))]
async fn of_application(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>) -> Result<Json<Vec<Environment>>> {
    let mut rows: Vec<Environment> = sqlx::query_as(
        "select * from environments where application_id = $1 and deleted_at is null order by created_at desc",
    )
    .bind(id)
    .fetch_all(app.db())
    .await?;
    rows.retain(|e| caller.grants.allows(rbac::ENV_READ, &environment_target(e)));
    Ok(Json(rows))
}

#[derive(Deserialize, ToSchema)]
struct NewEnvironment {
    name: String,
    /// Defaults to the application's default branch.
    branch: Option<String>,
    /// Defaults to the head of the branch.
    commit_sha: Option<String>,
    ttl: Option<Ttl>,
    #[serde(default)]
    variables: BTreeMap<String, NewVariable>,
    #[serde(default)]
    resources: Resources,
}

#[derive(Deserialize, ToSchema)]
struct NewVariable {
    value: String,
    #[serde(default)]
    secret: bool,
}

/// Creates a manual environment.
#[utoipa::path(post, path = "/applications/{id}/environments", responses((status = 201, body = Environment)))]
async fn create(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>, Json(b): Json<NewEnvironment>) -> Result<(StatusCode, Json<Environment>)> {
    let (a, t) = application(&mut *app.db().acquire().await?, id).await?;
    caller.require(rbac::ENV_CREATE, &t)?;
    // CI identities are bound to branches and runs, which only their own endpoints enforce.
    caller.unbound()?;
    super::check_slug(&b.name)?;
    super::check_use(&app, &caller, id, &t).await?;
    let request = DeployRequest {
        source: Source::Manual(b.name),
        branch: b.branch.unwrap_or(a.default_branch),
        verify_commit: b.commit_sha.is_some(),
        digest: None,
        commit: b.commit_sha,
        trigger: Trigger::Manual,
        ttl: b.ttl,
        max_ttl: None,
        policy: Policy { resources: b.resources, ..Default::default() },
        blueprint: None,
        overrides: Default::default(),
        variables: b.variables.into_iter().map(|(k, v)| (k, (v.value, v.secret))).collect(),
        actor: caller.name.clone(),
        at: None,
        run: None,
        correlation_id: caller.request_id,
    };
    Ok((StatusCode::CREATED, Json(app.engine.deploy(id, request).await?)))
}

async fn load(app: &App, caller: &Caller, id: Uuid, permission: &str) -> Result<Environment> {
    let (e, t) = environment(&mut *app.db().acquire().await?, id).await?;
    caller.require(permission, &t)?;
    Ok(e)
}

#[utoipa::path(get, path = "/environments/{id}", responses((status = 200, body = Environment)))]
async fn get(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>) -> Result<Json<Environment>> {
    Ok(Json(load(&app, &caller, id, rbac::ENV_READ).await?))
}

/// Starts teardown; repeating it is harmless.
#[utoipa::path(delete, path = "/environments/{id}", responses((status = 202)))]
async fn remove(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>) -> Result<StatusCode> {
    load(&app, &caller, id, rbac::ENV_DELETE).await?;
    caller.unbound()?;
    app.engine.delete(id, "deleted by a user", &caller.name, caller.request_id).await?;
    Ok(StatusCode::ACCEPTED)
}

#[derive(Deserialize, ToSchema)]
struct Redeploy {
    /// Defaults to the commit already deployed.
    commit_sha: Option<String>,
}

#[utoipa::path(post, path = "/environments/{id}/deploy", responses((status = 202, body = Deployment)))]
async fn deploy(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>, Json(b): Json<Redeploy>) -> Result<(StatusCode, Json<Deployment>)> {
    let e = load(&app, &caller, id, rbac::ENV_DEPLOY).await?;
    caller.unbound()?;
    super::check_use(&app, &caller, e.application_id, &environment_target(&e)).await?;
    let d = app.engine.redeploy(id, b.commit_sha.as_deref(), "redeploy", &caller.name, caller.request_id).await?;
    Ok((StatusCode::ACCEPTED, Json(d)))
}

#[utoipa::path(post, path = "/environments/{id}/restart", responses((status = 202)))]
async fn restart(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>) -> Result<StatusCode> {
    load(&app, &caller, id, rbac::ENV_RESTART).await?;
    app.engine.restart(id, &caller.name, caller.request_id).await?;
    Ok(StatusCode::ACCEPTED)
}

/// Removes the pods and keeps the data. The time left keeps running.
#[utoipa::path(post, path = "/environments/{id}/stop", responses((status = 202)))]
async fn stop(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>) -> Result<StatusCode> {
    load(&app, &caller, id, rbac::ENV_STOP).await?;
    caller.unbound()?;
    app.engine.stop(id, &caller.name, caller.request_id).await?;
    Ok(StatusCode::ACCEPTED)
}

#[utoipa::path(post, path = "/environments/{id}/start", responses((status = 202)))]
async fn start(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>) -> Result<StatusCode> {
    load(&app, &caller, id, rbac::ENV_START).await?;
    caller.unbound()?;
    app.engine.start(id, &caller.name, caller.request_id).await?;
    Ok(StatusCode::ACCEPTED)
}

#[derive(Deserialize, ToSchema)]
struct Extend {
    ttl: Ttl,
}

/// Makes the environment expire `ttl` from now.
#[utoipa::path(post, path = "/environments/{id}/extend-ttl", responses((status = 200, body = Environment)))]
async fn extend(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>, Json(b): Json<Extend>) -> Result<Json<Environment>> {
    load(&app, &caller, id, rbac::ENV_TTL).await?;
    caller.unbound()?;
    Ok(Json(app.engine.extend(id, b.ttl, None, &caller.name, caller.request_id).await?))
}

/// Newest first, at most 500.
#[utoipa::path(get, path = "/environments/{id}/events", responses((status = 200, body = Vec<EnvironmentEvent>)))]
async fn events(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>) -> Result<Json<Vec<EnvironmentEvent>>> {
    load(&app, &caller, id, rbac::ENV_EVENTS).await?;
    let rows = sqlx::query_as("select * from environment_events where environment_id = $1 order by id desc limit 500")
        .bind(id)
        .fetch_all(app.db())
        .await?;
    Ok(Json(rows))
}

#[utoipa::path(get, path = "/environments/{id}/deployments", responses((status = 200, body = Vec<Deployment>)))]
async fn deployments(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>) -> Result<Json<Vec<Deployment>>> {
    load(&app, &caller, id, rbac::ENV_READ).await?;
    let rows = sqlx::query_as("select * from deployments where environment_id = $1 order by number desc limit 200")
        .bind(id)
        .fetch_all(app.db())
        .await?;
    Ok(Json(rows))
}

/// Output of the image build, once it has finished.
#[utoipa::path(get, path = "/deployments/{id}/logs", responses((status = 200, body = String)))]
async fn build_log(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>) -> Result<String> {
    let d = fetch!(app.db(), Deployment, "deployments", id).await?.ok_or(Error::NotFound("resource"))?;
    load(&app, &caller, d.environment_id, rbac::ENV_LOGS).await?;
    let log = sqlx::query_scalar("select content from deployment_logs where deployment_id = $1").bind(id);
    Ok(log.fetch_optional(app.db()).await?.unwrap_or_default())
}

#[derive(Serialize, Deserialize, ToSchema)]
struct PodLog {
    pod: String,
    log: String,
}

async fn cluster(app: &App, e: &Environment) -> Result<Client> {
    if e.deleted_at.is_some() {
        return Err(Error::conflict("the environment is deleted").into());
    }
    let c = fetch!(app.db(), Cluster, "clusters", e.cluster_id).await?.ok_or(Error::NotFound("cluster"))?;
    Ok(app.engine.cluster_client(&c)?)
}

async fn behind_agent(app: &App, e: &Environment) -> Result<Option<Cluster>> {
    if e.deleted_at.is_some() {
        return Err(Error::conflict("the environment is deleted").into());
    }
    Ok(Some(app.engine.cluster_of(e).await?).filter(|c| c.mode == "agent"))
}

fn unreachable(e: anyhow::Error) -> Error {
    tracing::warn!("cluster request failed: {e:#}");
    Error::conflict("the cluster did not answer")
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
struct OfService {
    /// One service or job of an environment made from a blueprint.
    service: Option<String>,
}

/// Last 1000 lines of each running pod.
#[utoipa::path(get, path = "/environments/{id}/logs", params(OfService), responses((status = 200, body = Vec<PodLog>)))]
async fn logs(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>, Query(q): Query<OfService>) -> Result<Json<Vec<PodLog>>> {
    let e = load(&app, &caller, id, rbac::ENV_LOGS).await?;
    if let Some(c) = behind_agent(&app, &e).await? {
        let pods = app.engine.ask(&c, &e, Some((1000, q.service))).await?;
        return Ok(Json(serde_json::from_value(pods).map_err(anyhow::Error::from)?));
    }
    let logs = veyra_kubernetes::logs(&cluster(&app, &e).await?, &e.namespace, "app=app", 1000, 1 << 20).await.map_err(unreachable)?;
    Ok(Json(logs.into_iter().map(|(pod, log)| PodLog { pod, log }).collect()))
}

/// Requested resources against the environment's quota.
#[utoipa::path(get, path = "/environments/{id}/usage", responses((status = 200, body = Object)))]
async fn usage(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>) -> Result<Json<Value>> {
    let e = load(&app, &caller, id, rbac::ENV_READ).await?;
    if let Some(c) = behind_agent(&app, &e).await? {
        return Ok(Json(app.engine.ask(&c, &e, None).await?["usage"].clone()));
    }
    Ok(Json(veyra_kubernetes::usage(&cluster(&app, &e).await?, &e.namespace).await.map_err(unreachable)?))
}

/// State of each service of an environment made from a blueprint, as its cluster sees it now.
#[utoipa::path(get, path = "/environments/{id}/services", responses((status = 200, body = Object)))]
async fn services(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>) -> Result<Json<Value>> {
    let e = load(&app, &caller, id, rbac::ENV_READ).await?;
    match behind_agent(&app, &e).await?.filter(|_| e.spec.is_some()) {
        Some(c) => Ok(Json(app.engine.ask(&c, &e, None).await?["services"].clone())),
        None => Err(Error::conflict("the environment has a single service").into()),
    }
}

/// What a deployment did, step by step, while it runs and afterwards. Empty for single services.
#[utoipa::path(get, path = "/deployments/{id}/steps", responses((status = 200, body = Vec<Object>)))]
async fn steps(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>) -> Result<Json<Value>> {
    let d = fetch!(app.db(), Deployment, "deployments", id).await?.ok_or(Error::NotFound("resource"))?;
    load(&app, &caller, d.environment_id, rbac::ENV_READ).await?;
    let steps: Option<Option<Value>> = sqlx::query_scalar(
        "select progress from agent_operations where environment_id = $1 and correlation_id = $2 and action in ('apply', 'start') order by created_at desc limit 1",
    )
    .bind(d.environment_id)
    .bind(d.correlation_id)
    .fetch_optional(app.db())
    .await?;
    let mut steps = steps.flatten().unwrap_or(Value::Array(Vec::new()));
    // Nobody reports the end of steps that were given up.
    if matches!(d.status.as_str(), "cancelled" | "superseded") {
        for s in steps.as_array_mut().into_iter().flatten().filter(|s| s["status"] == "running" || s["status"] == "pending") {
            s["status"] = "cancelled".into();
        }
    }
    Ok(Json(steps))
}

/// Goes on after a deployment that failed or was given up, without the jobs it had finished.
#[utoipa::path(post, path = "/environments/{id}/retry", responses((status = 202, body = Deployment)))]
async fn retry(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>) -> Result<(StatusCode, Json<Deployment>)> {
    let e = load(&app, &caller, id, rbac::ENV_DEPLOY).await?;
    caller.unbound()?;
    super::check_use(&app, &caller, e.application_id, &environment_target(&e)).await?;
    Ok((StatusCode::ACCEPTED, Json(app.engine.retry(id, Default::default(), &caller.name, caller.request_id).await?)))
}

/// Runs one job of the environment again, while everything else goes on.
#[utoipa::path(post, path = "/environments/{id}/jobs/{job}/run", responses((status = 202)))]
async fn run_job(State(app): State<App>, caller: Caller, Path((id, job)): Path<(Uuid, String)>) -> Result<StatusCode> {
    let e = load(&app, &caller, id, rbac::ENV_DEPLOY).await?;
    caller.unbound()?;
    super::check_use(&app, &caller, e.application_id, &environment_target(&e)).await?;
    app.engine.run_job(id, &job, &caller.name, caller.request_id).await?;
    Ok(StatusCode::ACCEPTED)
}

#[derive(FromRow, Serialize, ToSchema)]
struct JobRun {
    job: String,
    /// `running`, `succeeded` or `failed`.
    status: String,
    /// Why it failed, with the end of its log.
    message: String,
    started_at: DateTime<Utc>,
    finished_at: Option<DateTime<Utc>>,
}

/// The last time each job was run on its own, outside a deployment.
#[utoipa::path(get, path = "/environments/{id}/jobs", responses((status = 200, body = Vec<JobRun>)))]
async fn jobs(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>) -> Result<Json<Vec<JobRun>>> {
    load(&app, &caller, id, rbac::ENV_READ).await?;
    let rows = sqlx::query_as(
        "select distinct on (1) payload ->> 'job' as job, created_at as started_at, finished_at,
             case when outcome ->> 'outcome' = 'done' then 'succeeded' when status in ('pending', 'sent', 'acknowledged') and deadline > now() then 'running' else 'failed' end as status,
             case when status = 'done' then coalesce(outcome ->> 'reason', '') when status = 'cancelled' or deadline <= now() then 'nobody knows how it ended, see its log' else '' end as message
         from agent_operations where environment_id = $1 and action = 'run_job' order by 1, created_at desc",
    )
    .bind(id)
    .fetch_all(app.db())
    .await?;
    Ok(Json(rows))
}

#[derive(Deserialize, ToSchema)]
struct Cancel {
    /// Also ends a migration in progress, which can leave the database half changed.
    #[serde(default)]
    force: bool,
}

/// Gives up a deployment that has not ended. What ran before it keeps running.
#[utoipa::path(post, path = "/deployments/{id}/cancel", responses((status = 202)))]
async fn cancel(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>, Json(b): Json<Cancel>) -> Result<StatusCode> {
    let d = fetch!(app.db(), Deployment, "deployments", id).await?.ok_or(Error::NotFound("resource"))?;
    load(&app, &caller, d.environment_id, rbac::ENV_DEPLOY).await?;
    caller.unbound()?;
    app.engine.cancel(id, b.force, &caller.name, caller.request_id).await?;
    Ok(StatusCode::ACCEPTED)
}
