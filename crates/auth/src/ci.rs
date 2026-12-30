//! GitHub Actions OIDC: a workflow's signed identity is exchanged for a short session.
use crate::oidc::Issuer;
use veyra_core::{
    Error, Result,
    crypto::{random_token, sha256_hex},
    policy::glob_match,
};
use serde::{Deserialize, Deserializer, Serialize};
use sqlx::{FromRow, PgPool, types::Json};
use uuid::Uuid;

pub const SESSION_PREFIX: &str = "veyci_";
/// Long enough for `wait` to see a slow build through.
const SESSION_MINUTES: i32 = 30;

/// GitHub sends its numeric claims as strings.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Claims {
    pub repository: String,
    #[serde(deserialize_with = "number")]
    pub repository_id: i64,
    pub event_name: String,
    #[serde(rename = "ref")]
    pub git_ref: String,
    pub sha: String,
    #[serde(default)]
    pub head_ref: String,
    pub workflow_ref: String,
    #[serde(deserialize_with = "number")]
    pub run_id: i64,
    #[serde(deserialize_with = "number")]
    pub run_attempt: i64,
    #[serde(default)]
    pub actor: String,
}

fn number<'de, D: Deserializer<'de>>(d: D) -> Result<i64, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum N {
        I(i64),
        S(String),
    }
    match N::deserialize(d)? {
        N::I(n) => Ok(n),
        N::S(s) => s.parse().map_err(serde::de::Error::custom),
    }
}

impl Claims {
    /// `deploy.yml` out of `acme/shop/.github/workflows/deploy.yml@refs/heads/main`.
    pub fn workflow_file(&self) -> Option<&str> {
        self.workflow_ref.split_once(".github/workflows/")?.1.split('@').next()
    }

    /// The token proves which branch, commit or pull request started the run. A run may
    /// only deploy that; `false` means the claim says nothing and the caller must verify the
    /// commit with the provider.
    pub fn proves(&self, branch: &str, commit: Option<&str>, pull_request: Option<i64>) -> Result<bool> {
        let deny = |m: &str| Err(Error::forbidden(format!("this workflow run {m}")));
        match self.event_name.as_str() {
            "push" => {
                if pull_request.is_some() || self.git_ref != format!("refs/heads/{branch}") {
                    return deny("was started by a push to another ref");
                }
                if commit.is_some_and(|c| c != self.sha) {
                    return deny("was started by another commit");
                }
                Ok(true)
            }
            "pull_request" => {
                let own = self.git_ref.strip_prefix("refs/pull/").and_then(|r| r.split('/').next()?.parse().ok());
                if own != pull_request || own.is_none() {
                    return deny("belongs to another pull request");
                }
                if self.head_ref != branch {
                    return deny("belongs to another branch");
                }
                // `sha` is the merge commit here, never the head commit.
                Ok(false)
            }
            _ => Ok(self.git_ref == format!("refs/heads/{branch}") && commit.is_none_or(|c| c == self.sha)),
        }
    }
}

#[derive(FromRow)]
struct Candidate {
    id: Uuid,
    organization_id: Uuid,
    repository_id: Option<i64>,
    workflows: Vec<String>,
    events: Vec<String>,
}

/// The session token and its lifetime in seconds.
pub async fn exchange(
    db: &PgPool,
    issuer: &Issuer,
    audience: &str,
    token: &str,
    organization: Option<&str>,
    project: &str,
    application: Option<&str>,
) -> Result<(String, i32)> {
    let claims: Claims = issuer.verify(token, audience).await.map_err(|e| {
        tracing::warn!("rejected a workflow token: {e:#}");
        Error::Unauthorized
    })?;
    // Runs in the base repository's context on code an outsider wrote.
    if claims.event_name == "pull_request_target" {
        return Err(Error::forbidden("pull_request_target workflows cannot deploy"));
    }
    let candidates: Vec<Candidate> = sqlx::query_as(
        "select t.id, t.organization_id, t.repository_id, t.workflows, t.events
         from ci_trust_policies t
         join organizations o on o.id = t.organization_id
         join projects p on p.id = t.project_id and p.archived_at is null
         join applications a on a.project_id = p.id and a.deleted_at is null
         where lower(t.repository) = lower($1) and p.slug = $2
           and case when $3::text is null then a.id = primary_application(p.id) else a.slug = $3 end
           and (t.application_id is null or t.application_id = a.id)
           and ($4::text is null or o.slug = $4)
         order by t.application_id is null, t.created_at",
    )
    .bind(&claims.repository)
    .bind(project)
    .bind(application)
    .bind(organization)
    .fetch_all(db)
    .await
    .map_err(anyhow::Error::from)?;
    if candidates.iter().any(|c| c.organization_id != candidates[0].organization_id) {
        return Err(Error::conflict("several organizations match, set 'organization'"));
    }
    let workflow = claims.workflow_file().unwrap_or_default();
    let policy = candidates
        .iter()
        .find(|c| {
            c.repository_id.is_none_or(|id| id == claims.repository_id)
                && c.events.contains(&claims.event_name)
                && c.workflows.iter().any(|w| glob_match(w, workflow))
        })
        .ok_or_else(|| Error::forbidden("no trust policy accepts this repository, workflow and event"))?;
    // Pin the id on first use, so a re-registered repository name inherits nothing.
    sqlx::query("update ci_trust_policies set repository_id = $2 where id = $1 and repository_id is null")
        .bind(policy.id)
        .bind(claims.repository_id)
        .execute(db)
        .await
        .map_err(anyhow::Error::from)?;
    let session = random_token(SESSION_PREFIX);
    sqlx::query(
        "insert into ci_sessions (token_hash, trust_policy_id, claims, expires_at)
         values ($1, $2, $3, now() + make_interval(mins => $4))",
    )
    .bind(sha256_hex(&session))
    .bind(policy.id)
    .bind(Json(&claims))
    .bind(SESSION_MINUTES)
    .execute(db)
    .await
    .map_err(anyhow::Error::from)?;
    Ok((session, SESSION_MINUTES * 60))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn claims(event: &str, git_ref: &str, head_ref: &str) -> Claims {
        serde_json::from_value(json!({
            "repository": "acme/shop", "repository_id": "42", "event_name": event, "ref": git_ref, "sha": "c1",
            "head_ref": head_ref, "workflow_ref": "acme/shop/.github/workflows/deploy.yml@refs/heads/main",
            "run_id": "9", "run_attempt": "1", "actor": "dev"
        }))
        .unwrap()
    }

    #[test]
    fn a_run_deploys_only_what_started_it() {
        let push = claims("push", "refs/heads/feature/a", "");
        assert_eq!(push.workflow_file(), Some("deploy.yml"));
        assert!(push.proves("feature/a", Some("c1"), None).unwrap());
        assert!(push.proves("feature/b", Some("c1"), None).is_err());
        assert!(push.proves("feature/a", Some("c2"), None).is_err());
        assert!(push.proves("feature/a", None, Some(1)).is_err());
        let pr = claims("pull_request", "refs/pull/5/merge", "feature/a");
        assert!(!pr.proves("feature/a", Some("c2"), Some(5)).unwrap());
        assert!(pr.proves("feature/a", Some("c2"), Some(6)).is_err());
        assert!(pr.proves("feature/a", Some("c2"), None).is_err());
        assert!(pr.proves("main", Some("c2"), Some(5)).is_err());
        assert!(!claims("workflow_dispatch", "refs/heads/main", "").proves("feature/a", None, None).unwrap());
    }
}
