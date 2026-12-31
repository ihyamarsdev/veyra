//! Deny by default. A grant at some scope covers that resource and everything below it.
use veyra_core::{Error, Result};
use sqlx::{FromRow, PgConnection, PgPool};
use std::collections::BTreeSet;
use uuid::Uuid;

macro_rules! permissions {
    ($($name:ident = $value:literal),* $(,)?) => {
        $(pub const $name: &str = $value;)*
        pub const ALL: &[&str] = &[$($value),*];
    };
}

permissions! {
    ORG_READ = "organization.read",
    ORG_UPDATE = "organization.update",
    ORG_DELETE = "organization.delete",
    MEMBERS_MANAGE = "organization.members.manage",
    TEAM_CREATE = "team.create",
    TEAM_READ = "team.read",
    TEAM_UPDATE = "team.update",
    TEAM_DELETE = "team.delete",
    PROJECT_CREATE = "project.create",
    PROJECT_READ = "project.read",
    PROJECT_UPDATE = "project.update",
    PROJECT_DELETE = "project.delete",
    APP_CREATE = "application.create",
    APP_READ = "application.read",
    APP_UPDATE = "application.update",
    APP_DELETE = "application.delete",
    BLUEPRINT_CREATE = "blueprint.create",
    BLUEPRINT_READ = "blueprint.read",
    BLUEPRINT_UPDATE = "blueprint.update",
    BLUEPRINT_DELETE = "blueprint.delete",
    BLUEPRINT_CLONE = "blueprint.clone",
    ENV_CREATE = "environment.create",
    ENV_READ = "environment.read",
    ENV_UPDATE = "environment.update",
    ENV_DELETE = "environment.delete",
    ENV_DEPLOY = "environment.deploy",
    ENV_RESTART = "environment.restart",
    ENV_START = "environment.start",
    ENV_STOP = "environment.stop",
    ENV_LOGS = "environment.logs.read",
    ENV_EVENTS = "environment.events.read",
    ENV_TTL = "environment.ttl.extend",
    CLUSTER_READ = "cluster.read",
    CLUSTER_MANAGE = "cluster.manage",
    CLUSTER_USE = "cluster.use",
    CLUSTER_REGISTER = "cluster.register",
    CLUSTER_PAIR = "cluster.pair",
    CLUSTER_CONNECT = "cluster.connect",
    CLUSTER_ASSIGN = "cluster.assign",
    CLUSTER_NAMESPACES = "cluster.namespaces.manage",
    CLUSTER_DISCONNECT = "cluster.disconnect",
    REGISTRY_VERIFY = "registry.verify",
    ROLES_MANAGE = "rbac.roles.manage",
    PERMISSIONS_MANAGE = "rbac.permissions.manage",
    AUDIT_READ = "audit_logs.read",
}

pub const OWNER: &str = "Owner";

/// What a CI identity may ever hold, whatever its trust policy asks for.
pub const CI_ALLOWED: &[&str] =
    &[ENV_CREATE, ENV_READ, ENV_DEPLOY, ENV_START, ENV_STOP, ENV_DELETE, ENV_TTL, ENV_LOGS, ENV_EVENTS, CLUSTER_USE];

/// What an organization's token may ever hold: enough to describe projects, not to manage people or other access.
pub const TOKEN_ALLOWED: &[&str] = &[
    ORG_READ, PROJECT_CREATE, PROJECT_READ, PROJECT_UPDATE, PROJECT_DELETE, APP_CREATE, APP_READ, APP_UPDATE, APP_DELETE,
    BLUEPRINT_CREATE, BLUEPRINT_READ, BLUEPRINT_UPDATE, BLUEPRINT_DELETE, CLUSTER_READ,
];
/// What a person needs a second factor for: the organization, who has access, clusters and registries.
/// Everyday work on projects and previews does not ask for one.
pub const MFA_REQUIRED: &[&str] = &[
    ORG_UPDATE, ORG_DELETE, MEMBERS_MANAGE, TEAM_CREATE, TEAM_UPDATE, TEAM_DELETE, PROJECT_DELETE,
    CLUSTER_MANAGE, CLUSTER_REGISTER, CLUSTER_PAIR, CLUSTER_CONNECT, CLUSTER_ASSIGN, CLUSTER_NAMESPACES, CLUSTER_DISCONNECT,
    REGISTRY_VERIFY, ROLES_MANAGE, PERMISSIONS_MANAGE,
];

fn default_roles() -> [(&'static str, Vec<&'static str>); 6] {
    let with = |prefixes: &[&str]| -> Vec<&'static str> {
        ALL.iter().copied().filter(|p| prefixes.iter().any(|x| p.starts_with(x))).collect()
    };
    let viewer = vec![PROJECT_READ, APP_READ, BLUEPRINT_READ, ENV_READ, ENV_EVENTS];
    [
        (OWNER, ALL.to_vec()),
        ("Admin", ALL.iter().copied().filter(|p| *p != ORG_DELETE).collect()),
        ("Platform Engineer", [
            with(&["project.", "application.", "blueprint.", "environment.", "cluster."]),
            vec![ORG_READ, TEAM_READ, AUDIT_READ, REGISTRY_VERIFY],
        ].concat()),
        ("Developer", [
            with(&["application.", "environment."]),
            vec![PROJECT_READ, CLUSTER_USE, BLUEPRINT_CREATE, BLUEPRINT_READ, BLUEPRINT_UPDATE, BLUEPRINT_CLONE],
        ].concat()),
        ("QA Engineer", [viewer.clone(), vec![ENV_LOGS]].concat()),
        ("Viewer", viewer),
    ]
}

/// Gives a new organization its own editable copy of the default roles; returns the Owner role.
pub async fn seed_roles(db: &mut PgConnection, organization: Uuid) -> sqlx::Result<Uuid> {
    let mut owner = Uuid::nil();
    for (name, permissions) in default_roles() {
        let id: Uuid = sqlx::query_scalar(
            "insert into roles (organization_id, name, builtin) values ($1, $2, true) returning id",
        )
        .bind(organization)
        .bind(name)
        .fetch_one(&mut *db)
        .await?;
        sqlx::query("insert into role_permissions (role_id, permission) select $1, unnest($2::text[])")
            .bind(id)
            .bind(permissions)
            .execute(&mut *db)
            .await?;
        if name == OWNER {
            owner = id;
        }
    }
    Ok(owner)
}

/// Where a resource sits. Unset fields mean the target is above that level.
#[derive(Clone, Copy, Debug, Default)]
pub struct Target {
    pub organization: Uuid,
    pub project: Option<Uuid>,
    pub application: Option<Uuid>,
    pub environment: Option<Uuid>,
}

impl Target {
    pub fn organization(organization: Uuid) -> Self {
        Self { organization, ..Default::default() }
    }
}

#[derive(Clone, Debug, FromRow)]
pub struct Grant {
    pub organization_id: Uuid,
    pub scope_type: String,
    pub scope_id: Uuid,
    pub permissions: Vec<String>,
}

impl Grant {
    fn covers(&self, t: &Target) -> bool {
        self.organization_id == t.organization
            && match self.scope_type.as_str() {
                "organization" => self.scope_id == t.organization,
                "project" => Some(self.scope_id) == t.project,
                "application" => Some(self.scope_id) == t.application,
                "environment" => Some(self.scope_id) == t.environment,
                _ => false,
            }
    }
}

/// Everything one principal may do, across all of its scopes.
#[derive(Clone, Debug, Default)]
pub struct Grants(pub Vec<Grant>);

impl Grants {
    pub fn allows(&self, permission: &str, target: &Target) -> bool {
        self.0.iter().any(|g| g.covers(target) && g.permissions.iter().any(|p| p == permission))
    }

    /// A principal with nothing on the target learns only that it does not exist.
    pub fn require(&self, permission: &str, target: &Target) -> Result<()> {
        if self.allows(permission, target) {
            Ok(())
        } else if self.0.iter().any(|g| g.covers(target)) {
            Err(Error::Forbidden(format!("missing permission {permission}")))
        } else {
            Err(Error::NotFound("resource"))
        }
    }

    /// Nobody may hand out a permission they do not hold themselves at that scope.
    pub fn require_all<'a>(&self, permissions: impl IntoIterator<Item = &'a String>, target: &Target) -> Result<()> {
        match permissions.into_iter().find(|p| !self.allows(p, target)) {
            Some(p) => Err(Error::Forbidden(format!("cannot grant {p}, which you do not hold here"))),
            None => Ok(()),
        }
    }
}

/// Grants of a user, direct and through teams, with inherited permissions resolved.
/// Assignments reference membership, so leaving an organization removes them.
pub async fn load_user(db: &PgPool, user: Uuid) -> sqlx::Result<Grants> {
    sqlx::query_as(
        "with recursive assigned as (
             select ra.* from role_assignments ra where ra.user_id = $1
             union
             select ra.* from role_assignments ra join team_members tm on tm.team_id = ra.team_id where tm.user_id = $1
         ), lineage (assignment_id, role_id) as (
             select id, role_id from assigned
             union
             select l.assignment_id, r.parent_role_id from lineage l join roles r on r.id = l.role_id
             where r.parent_role_id is not null
         )
         select a.organization_id, a.scope_type, a.scope_id, array_agg(distinct rp.permission) as permissions
         from assigned a join lineage l on l.assignment_id = a.id join role_permissions rp on rp.role_id = l.role_id
         group by a.id, a.organization_id, a.scope_type, a.scope_id",
    )
    .bind(user)
    .fetch_all(db)
    .await
    .map(Grants)
}

/// A role's own permissions plus those of its ancestors.
pub async fn effective_permissions(db: &mut PgConnection, role: Uuid) -> sqlx::Result<Vec<String>> {
    sqlx::query_scalar(
        "with recursive lineage (id) as (
             select $1::uuid union
             select r.parent_role_id from lineage l join roles r on r.id = l.id where r.parent_role_id is not null
         ) select distinct permission from role_permissions where role_id in (select id from lineage) order by 1",
    )
    .bind(role)
    .fetch_all(db)
    .await
}

pub fn validate(permissions: &[String], allowed: &[&str]) -> Result<()> {
    let allowed: BTreeSet<_> = allowed.iter().copied().collect();
    match permissions.iter().find(|p| !allowed.contains(p.as_str())) {
        Some(p) => Err(Error::Invalid(format!("permission '{p}' is unknown or not allowed here"))),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scope_is_inherited_downwards_only() {
        let [org, project, app, env, other] = std::array::from_fn(|_| Uuid::new_v4());
        let grants = |scope_type: &str, scope_id| {
            Grants(vec![Grant {
                organization_id: org,
                scope_type: scope_type.into(),
                scope_id,
                permissions: vec![ENV_READ.into()],
            }])
        };
        let t = Target { organization: org, project: Some(project), application: Some(app), environment: Some(env) };
        for (s, id) in [("organization", org), ("project", project), ("application", app), ("environment", env)] {
            assert!(grants(s, id).allows(ENV_READ, &t));
            assert!(!grants(s, other).allows(ENV_READ, &t));
            assert!(!grants(s, id).allows(ENV_DELETE, &t));
            assert!(!grants(s, id).allows(ENV_READ, &Target { organization: other, ..t }));
        }
        assert!(!grants("project", project).allows(ENV_READ, &Target::organization(org)));
        assert!(matches!(grants("project", project).require(ENV_DELETE, &t), Err(Error::Forbidden(_))));
        assert!(matches!(Grants::default().require(ENV_READ, &t), Err(Error::NotFound(_))));
    }

    #[test]
    fn built_in_roles_get_what_they_should() {
        // In this order: Owner, Admin, Platform Engineer, Developer, QA, Viewer.
        let rows = [
            (ORG_UPDATE, [1, 1, 0, 0, 0, 0]),
            (MEMBERS_MANAGE, [1, 1, 0, 0, 0, 0]),
            (PROJECT_CREATE, [1, 1, 1, 0, 0, 0]),
            (APP_CREATE, [1, 1, 1, 1, 0, 0]),
            (BLUEPRINT_CREATE, [1, 1, 1, 1, 0, 0]),
            (BLUEPRINT_UPDATE, [1, 1, 1, 1, 0, 0]),
            (BLUEPRINT_CLONE, [1, 1, 1, 1, 0, 0]),
            (BLUEPRINT_DELETE, [1, 1, 1, 0, 0, 0]),
            (BLUEPRINT_READ, [1, 1, 1, 1, 1, 1]),
            (ENV_CREATE, [1, 1, 1, 1, 0, 0]),
            (ENV_DEPLOY, [1, 1, 1, 1, 0, 0]),
            (ENV_DELETE, [1, 1, 1, 1, 0, 0]),
            (ENV_READ, [1, 1, 1, 1, 1, 1]),
            (ENV_LOGS, [1, 1, 1, 1, 1, 0]),
            (CLUSTER_MANAGE, [1, 1, 1, 0, 0, 0]),
            (CLUSTER_REGISTER, [1, 1, 1, 0, 0, 0]),
            (REGISTRY_VERIFY, [1, 1, 1, 0, 0, 0]),
            (CLUSTER_USE, [1, 1, 1, 1, 0, 0]),
            (ROLES_MANAGE, [1, 1, 0, 0, 0, 0]),
            (AUDIT_READ, [1, 1, 1, 0, 0, 0]),
        ];
        for (permission, expected) in rows {
            let got = default_roles().map(|(_, p)| u8::from(p.contains(&permission)));
            assert_eq!(got, expected, "{permission}");
        }
    }
}
