//! Variables that every application of an organization or a project gets.
use super::{project, projects::{Variable, VariableValue}};
use crate::{App, error::Result, extract::Caller};
use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use veyra_database::audit;
use veyra_rbac::{self as rbac, Target};
use serde_json::json;
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;

pub fn router() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(organization_variables))
        .routes(routes!(set_organization_variable, remove_organization_variable))
        .routes(routes!(project_variables))
        .routes(routes!(set_project_variable, remove_project_variable))
}

async fn of_project(app: &App, caller: &Caller, id: Uuid) -> Result<Target> {
    let (_, t) = project(&mut *app.db().acquire().await?, id).await?;
    caller.require(rbac::PROJECT_UPDATE, &t)?;
    Ok(t)
}
fn of_organization(caller: &Caller, id: Uuid) -> Result<Target> {
    let t = Target::organization(id);
    caller.require(rbac::ORG_UPDATE, &t)?;
    Ok(t)
}

async fn list(app: &App, t: &Target) -> Result<Json<Vec<Variable>>> {
    let rows: Vec<(String, String, bool)> =
        sqlx::query_as("select key, value_encrypted, secret from shared_variables where organization_id = $1 and project_id is not distinct from $2 order by key")
            .bind(t.organization)
            .bind(t.project)
            .fetch_all(app.db())
            .await?;
    let open = |(key, sealed, secret): (String, String, bool)| -> Result<Variable> {
        let value = if secret { None } else { Some(app.engine.cipher.open(&veyra_environment::shared_context(t.organization, t.project, &key), &sealed)?) };
        Ok(Variable { key, value, secret })
    };
    Ok(Json(rows.into_iter().map(open).collect::<Result<_>>()?))
}

async fn change(app: &App, caller: &Caller, t: &Target, key: &str, to: Option<VariableValue>) -> Result<StatusCode> {
    let mut tx = app.db().begin().await?;
    let resource = t.project.map_or(("organization", t.organization), |p| ("project", p));
    match &to {
        Some(v) => app.engine.share_variable(&mut tx, t.organization, t.project, key, &v.value, v.secret).await?,
        None => {
            sqlx::query("delete from shared_variables where organization_id = $1 and project_id is not distinct from $2 and key = $3")
                .bind(t.organization)
                .bind(t.project)
                .bind(key)
                .execute(&mut *tx)
                .await?;
        }
    }
    let (action, about) = match to {
        Some(v) => ("variable.set", json!({"key": key, "secret": v.secret})),
        None => ("variable.delete", json!({"key": key})),
    };
    audit(&mut tx, t.organization, &caller.name, action, resource, about).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(get, path = "/organizations/{id}/variables", responses((status = 200, body = Vec<Variable>)))]
async fn organization_variables(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>) -> Result<Json<Vec<Variable>>> {
    list(&app, &of_organization(&caller, id)?).await
}

/// Takes effect on the next deployment of each environment.
#[utoipa::path(put, path = "/organizations/{id}/variables/{key}", responses((status = 204)))]
async fn set_organization_variable(State(app): State<App>, caller: Caller, Path((id, key)): Path<(Uuid, String)>, Json(b): Json<VariableValue>) -> Result<StatusCode> {
    change(&app, &caller, &of_organization(&caller, id)?, &key, Some(b)).await
}

#[utoipa::path(delete, path = "/organizations/{id}/variables/{key}", responses((status = 204)))]
async fn remove_organization_variable(State(app): State<App>, caller: Caller, Path((id, key)): Path<(Uuid, String)>) -> Result<StatusCode> {
    change(&app, &caller, &of_organization(&caller, id)?, &key, None).await
}

#[utoipa::path(get, path = "/projects/{id}/variables", responses((status = 200, body = Vec<Variable>)))]
async fn project_variables(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>) -> Result<Json<Vec<Variable>>> {
    list(&app, &of_project(&app, &caller, id).await?).await
}

/// Replaces the organization's variable of the same name for this project.
#[utoipa::path(put, path = "/projects/{id}/variables/{key}", responses((status = 204)))]
async fn set_project_variable(State(app): State<App>, caller: Caller, Path((id, key)): Path<(Uuid, String)>, Json(b): Json<VariableValue>) -> Result<StatusCode> {
    change(&app, &caller, &of_project(&app, &caller, id).await?, &key, Some(b)).await
}

#[utoipa::path(delete, path = "/projects/{id}/variables/{key}", responses((status = 204)))]
async fn remove_project_variable(State(app): State<App>, caller: Caller, Path((id, key)): Path<(Uuid, String)>) -> Result<StatusCode> {
    change(&app, &caller, &of_project(&app, &caller, id).await?, &key, None).await
}
