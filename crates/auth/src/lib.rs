//! Who is calling: people by password or OIDC login, workflows through GitHub OIDC, other CI by credential.
pub mod ci;
pub mod oidc;
pub mod password;
pub mod policy;
pub mod second_factor;

use veyra_core::{
    Error, Result,
    crypto::{random_token, sha256_hex},
    policy::Ttl,
};
use veyra_rbac::{Grant, Grants, Target};
use sqlx::{FromRow, PgPool, types::Json};
use uuid::Uuid;

pub const SESSION_HOURS: i32 = 12;

#[derive(Clone, Debug)]
pub struct Principal {
    pub kind: Kind,
    /// Recorded in audit logs and as the creator of things.
    pub name: String,
    pub grants: Grants,
    /// This identity was approved with a second factor: at sign-in, or when a browser approved a device.
    pub mfa: bool,
}

#[derive(Clone, Debug)]
pub enum Kind {
    User(Uuid),
    /// A GitHub workflow run, or an external CI credential when `claims` is `None`.
    Ci(Box<CiIdentity>),
    /// A tool such as Terraform, by the id of its token.
    Token(Uuid),
    /// An AI agent of the organization, by the id of its policy token.
    Agent(Uuid),
}

#[derive(Clone, Debug)]
pub struct CiIdentity {
    pub organization_id: Uuid,
    pub project_id: Uuid,
    pub application_id: Option<Uuid>,
    /// Branch globs this identity may act on.
    pub branches: Vec<String>,
    pub max_ttl: Option<Ttl>,
    pub claims: Option<ci::Claims>,
}

impl Principal {
    pub fn user_id(&self) -> Result<Uuid> {
        match self.kind {
            Kind::User(id) => Ok(id),
            Kind::Ci(_) | Kind::Token(_) | Kind::Agent(_) => Err(Error::forbidden("this operation needs a signed-in user")),
        }
    }

    /// For environments by id. Pipelines are bound to branches and runs, which only their own endpoints enforce.
    pub fn unbound(&self) -> Result<()> {
        match self.kind {
            Kind::User(_) | Kind::Agent(_) => Ok(()),
            Kind::Ci(_) | Kind::Token(_) => Err(Error::forbidden("this operation needs a signed-in user")),
        }
    }

    pub fn require(&self, permission: &str, target: &Target) -> Result<()> {
        self.grants.require(permission, target).map_err(|e| self.denied(e, target))
    }

    /// Nobody may hand out a permission they do not hold themselves.
    pub fn require_all<'a>(&self, permissions: impl IntoIterator<Item = &'a String>, target: &Target) -> Result<()> {
        self.grants.require_all(permissions, target).map_err(|e| self.denied(e, target))
    }

    fn denied(&self, e: Error, target: &Target) -> Error {
        match e {
            Error::Forbidden(message) => Error::Denied { message, organization: target.organization, actor: self.name.clone() },
            e => e,
        }
    }
}

/// `address` and `agent` are only for the person to recognize the session by.
pub async fn create_session(db: &PgPool, user: Uuid, mfa: bool, address: &str, agent: &str) -> anyhow::Result<String> {
    let token = random_token("veyu_");
    sqlx::query("insert into user_sessions (token_hash, user_id, expires_at, mfa, address, user_agent) values ($1, $2, now() + make_interval(hours => $3), $4, $5, $6)")
        .bind(sha256_hex(&token))
        .bind(user)
        .bind(SESSION_HOURS)
        .bind(mfa)
        .bind(address)
        .bind(agent)
        .execute(db)
        .await?;
    Ok(token)
}

pub async fn delete_session(db: &PgPool, token: &str) -> anyhow::Result<()> {
    sqlx::query("delete from user_sessions where token_hash = $1").bind(sha256_hex(token)).execute(db).await?;
    Ok(())
}

pub async fn user_principal(db: &PgPool, session: &str) -> Result<Principal> {
    let user: Option<(Uuid, String, bool, bool)> = sqlx::query_as(
        "select u.id, u.email, s.mfa, s.last_used_at < now() - interval '5 minutes' from user_sessions s join users u on u.id = s.user_id
         where s.token_hash = $1 and s.expires_at > now()",
    )
    .bind(sha256_hex(session))
    .fetch_optional(db)
    .await
    .map_err(anyhow::Error::from)?;
    let (id, email, mfa, stale) = user.ok_or(Error::Unauthorized)?;
    if stale {
        sqlx::query("update user_sessions set last_used_at = now() where token_hash = $1").bind(sha256_hex(session)).execute(db).await.map_err(anyhow::Error::from)?;
    }
    let grants = veyra_rbac::load_user(db, id).await.map_err(anyhow::Error::from)?;
    Ok(Principal { kind: Kind::User(id), name: format!("user:{email}"), grants, mfa })
}

pub const TOKEN_PREFIX: &str = "veyp_";

/// A person's own token, for the command line. Privileged operations use the MFA assertion
/// recorded when its browser device request was approved.
pub async fn token_principal(db: &PgPool, token: &str) -> Result<Principal> {
    let user: Option<(Uuid, String, bool)> = sqlx::query_as(
        "update user_tokens t set last_used_at = now() from users u where u.id = t.user_id and t.token_hash = $1 and t.expires_at > now() returning u.id, u.email, t.mfa",
    )
    .bind(sha256_hex(token))
    .fetch_optional(db)
    .await
    .map_err(anyhow::Error::from)?;
    let (id, email, mfa) = user.ok_or(Error::Unauthorized)?;
    let grants = veyra_rbac::load_user(db, id).await.map_err(anyhow::Error::from)?;
    Ok(Principal { kind: Kind::User(id), name: format!("user:{email}"), grants, mfa })
}

pub const ORGANIZATION_TOKEN_PREFIX: &str = "veyo_";

/// A token of an organization, which belongs to no person.
pub async fn organization_principal(db: &PgPool, token: &str) -> Result<Principal> {
    let row: Option<(Uuid, Uuid, String, Vec<String>)> = sqlx::query_as(
        "update organization_tokens set last_used_at = now()
         where token_hash = $1 and expires_at > now() and revoked_at is null returning id, organization_id, name, permissions",
    )
    .bind(sha256_hex(token))
    .fetch_optional(db)
    .await
    .map_err(anyhow::Error::from)?;
    let (id, organization_id, name, permissions) = row.ok_or(Error::Unauthorized)?;
    let grant = Grant { organization_id, scope_type: "organization".into(), scope_id: organization_id, permissions };
    Ok(Principal { kind: Kind::Token(id), name: format!("token:{name}"), grants: Grants(vec![grant]), mfa: false })
}

pub const POLICY_TOKEN_PREFIX: &str = "veyg_";

/// An agent of an organization, and the policy that has yet to judge what it asks for.
#[derive(Clone, Debug)]
pub struct Agent {
    pub principal: Principal,
    pub id: Uuid,
    pub organization_id: Uuid,
    pub name: String,
    pub policy: String,
}

/// Its role is read on every request, so a change to the role reaches tokens that exist. What needs
/// a second factor is left out: nobody is there to give one.
pub async fn agent_principal(db: &PgPool, token: &str) -> Result<Agent> {
    let row: Option<(Uuid, Uuid, String, String, Uuid)> = sqlx::query_as(
        "update policy_tokens set last_used_at = now() where token_hash = $1 and expires_at > now() returning id, organization_id, name, policy, role_id",
    )
    .bind(sha256_hex(token))
    .fetch_optional(db)
    .await
    .map_err(anyhow::Error::from)?;
    let (id, organization_id, name, policy, role) = row.ok_or(Error::Unauthorized)?;
    agent(db, id, organization_id, name, policy, role).await
}

pub async fn agent(db: &PgPool, id: Uuid, organization_id: Uuid, name: String, policy: String, role: Uuid) -> Result<Agent> {
    let mut permissions = veyra_rbac::effective_permissions(&mut *db.acquire().await.map_err(anyhow::Error::from)?, role).await.map_err(anyhow::Error::from)?;
    permissions.retain(|p| !veyra_rbac::MFA_REQUIRED.contains(&p.as_str()));
    let grant = Grant { organization_id, scope_type: "organization".into(), scope_id: organization_id, permissions };
    let principal = Principal { kind: Kind::Agent(id), name: format!("agent:{name}"), grants: Grants(vec![grant]), mfa: false };
    Ok(Agent { principal, id, organization_id, name, policy })
}

pub const CONNECTION_PREFIX: &str = "veym_";

/// A person's agent, let in through OAuth, and whether it may change things. Good for the MCP server alone.
pub async fn connection_principal(db: &PgPool, token: &str) -> Result<(Principal, bool)> {
    let row: Option<(Uuid, String, bool)> = sqlx::query_as(
        "update oauth_grants g set last_used_at = now() from users u
         where u.id = g.user_id and g.access_hash = $1 and g.access_expires_at > now() and g.expires_at > now() returning u.id, u.email, g.write",
    )
    .bind(sha256_hex(token))
    .fetch_optional(db)
    .await
    .map_err(anyhow::Error::from)?;
    let (id, email, write) = row.ok_or(Error::Unauthorized)?;
    let grants = veyra_rbac::load_user(db, id).await.map_err(anyhow::Error::from)?;
    Ok((Principal { kind: Kind::User(id), name: format!("user:{email}"), grants, mfa: false }, write))
}

/// Leaves what an agent may do through the MCP server: nothing where the organization turned it off,
/// looking by default, and changes only if both the organization and the connection allow them.
pub async fn limit_agent(db: &PgPool, grants: &mut Grants, write: bool) -> Result<()> {
    let organizations: Vec<Uuid> = grants.0.iter().map(|g| g.organization_id).collect();
    let access: std::collections::HashMap<Uuid, String> = sqlx::query_as("select id, agent_access from organizations where id = any($1)")
        .bind(organizations)
        .fetch_all(db)
        .await
        .map_err(anyhow::Error::from)?
        .into_iter()
        .collect();
    grants.0.retain_mut(|g| {
        let access = access.get(&g.organization_id).map_or("off", String::as_str);
        g.permissions.retain(|p| p.ends_with(".read") || write && access == "write" && !veyra_rbac::MFA_REQUIRED.contains(&p.as_str()));
        access != "off"
    });
    Ok(())
}

#[derive(FromRow)]
struct CiRow {
    organization_id: Uuid,
    project_id: Uuid,
    application_id: Option<Uuid>,
    permissions: Vec<String>,
    branches: Vec<String>,
    max_ttl: Option<String>,
    claims: Option<Json<ci::Claims>>,
    name: String,
}

/// Resolves a bearer token. Policies are read on every request, so narrowing or
/// deleting one takes effect on sessions already issued.
pub async fn ci_principal(db: &PgPool, token: &str) -> Result<Principal> {
    let row: Option<CiRow> = if token.starts_with(ci::SESSION_PREFIX) {
        sqlx::query_as(
            "select p.organization_id, p.project_id, p.application_id, p.permissions, p.branches, p.max_ttl, s.claims,
                 p.repository as name
             from ci_sessions s join ci_trust_policies p on p.id = s.trust_policy_id
             where s.token_hash = $1 and s.expires_at > now()",
        )
    } else {
        sqlx::query_as(
            "update api_credentials set last_used_at = now()
             where token_hash = $1 and expires_at > now() and revoked_at is null
             returning organization_id, project_id, application_id, permissions, array['**'] as branches,
                 null as max_ttl, null::jsonb as claims, name",
        )
    }
    .bind(sha256_hex(token))
    .fetch_optional(db)
    .await
    .map_err(anyhow::Error::from)?;
    let r = row.ok_or(Error::Unauthorized)?;
    let name = match &r.claims {
        Some(c) => format!("workflow:{}@{} by {}", c.repository, c.workflow_file().unwrap_or("?"), c.actor),
        None => format!("credential:{}", r.name),
    };
    let (scope_type, scope_id) = match r.application_id {
        Some(id) => ("application", id),
        None => ("project", r.project_id),
    };
    Ok(Principal {
        mfa: false,
        name,
        grants: Grants(vec![Grant {
            organization_id: r.organization_id,
            scope_type: scope_type.into(),
            scope_id,
            permissions: r.permissions,
        }]),
        kind: Kind::Ci(Box::new(CiIdentity {
            organization_id: r.organization_id,
            project_id: r.project_id,
            application_id: r.application_id,
            branches: r.branches,
            max_ttl: r.max_ttl.and_then(|t| t.parse().ok()),
            claims: r.claims.map(|c| c.0),
        })),
    })
}
