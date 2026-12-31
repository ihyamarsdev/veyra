pub mod agents;
pub mod auth;
pub mod blueprints;
pub mod ci;
pub mod clusters;
pub mod devices;
pub mod environments;
pub mod integrations;
pub mod notifications;
pub mod oauth;
pub mod organizations;
pub mod password;
pub mod policies;
pub mod presets;
pub mod projects;
pub mod rbac;
pub mod security;
pub fn cluster_admin(app: &App, caller: &Caller, organization: uuid::Uuid, permission: &str) -> Result<()> {
    caller.require(permission, &veyra_rbac::Target::organization(organization))?;
    caller.user_id()?;
    if app.cluster_admin_mfa && !caller.mfa {
        return Err(veyra_core::Error::forbidden("managing clusters takes a second factor: turn it on under Security, or sign in through single sign-on that asks for one").into());
    }
    Ok(())
}
pub mod shared;
pub mod tokens;

use crate::{App, error::Result, extract::Caller};
use axum::extract::State;
use veyra_core::Error;
use veyra_database::{Application, Environment, Project, fetch};
use veyra_rbac::Target;
use serde::Deserialize;
use sqlx::PgConnection;
use utoipa::IntoParams;
use uuid::Uuid;

pub async fn ready(State(app): State<App>) -> Result<&'static str> {
    sqlx::query("select 1").execute(app.db()).await?;
    Ok("ok")
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct InOrganization {
    pub organization_id: Uuid,
}

pub fn project_target(p: &Project) -> Target {
    Target { organization: p.organization_id, project: Some(p.id), ..Default::default() }
}

pub fn application_target(a: &Application) -> Target {
    Target {
        organization: a.organization_id,
        project: Some(a.project_id),
        application: Some(a.id),
        ..Default::default()
    }
}

pub fn environment_target(e: &Environment) -> Target {
    Target {
        organization: e.organization_id,
        project: Some(e.project_id),
        application: Some(e.application_id),
        environment: Some(e.id),
    }
}

pub async fn project(db: &mut PgConnection, id: Uuid) -> Result<(Project, Target)> {
    let p = fetch!(db, Project, "projects", id).await?.filter(|p| p.archived_at.is_none());
    let p = p.ok_or(Error::NotFound("resource"))?;
    let t = project_target(&p);
    Ok((p, t))
}

pub async fn application(db: &mut PgConnection, id: Uuid) -> Result<(Application, Target)> {
    let a = fetch!(db, Application, "applications", id).await?.filter(|a| a.deleted_at.is_none());
    let a = a.ok_or(Error::NotFound("resource"))?;
    let t = application_target(&a);
    Ok((a, t))
}

pub async fn environment(db: &mut PgConnection, id: Uuid) -> Result<(Environment, Target)> {
    let e = fetch!(db, Environment, "environments", id).await?.ok_or(Error::NotFound("resource"))?;
    let t = environment_target(&e);
    Ok((e, t))
}

pub fn check_slug(slug: &str) -> Result<()> {
    if !veyra_core::naming::is_slug(slug) {
        return Err(Error::invalid("slug must be 1 to 40 lowercase letters, digits and single dashes").into());
    }
    Ok(())
}

/// Deploying to a cluster behind an agent also needs `cluster.use`.
pub async fn check_use(app: &App, caller: &crate::extract::Caller, application: Uuid, target: &Target) -> Result<()> {
    let mut tx = app.db().begin().await?;
    let scope = veyra_environment::Scope::load(&mut tx, application).await?;
    if scope.cluster(&mut tx).await?.mode == "agent" {
        caller.require(veyra_rbac::CLUSTER_USE, target)?;
    }
    Ok(())
}
