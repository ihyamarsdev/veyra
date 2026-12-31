//! GitHub App client and webhook parsing. Nothing GitHub-shaped leaves this crate.
use anyhow::{Context, Result, bail};
use chrono::{DateTime, Utc};
use veyra_core::{
    config::GitHubConfig,
    git::{Change, GitEvent},
};
use hmac::{Hmac, KeyInit, Mac};
use jsonwebtoken::{Algorithm, EncodingKey, Header};
use reqwest::{Method, RequestBuilder, StatusCode, Url};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::Sha256;

#[derive(Clone)]
pub struct GitHub {
    http: reqwest::Client,
    config: GitHubConfig,
}

#[derive(Deserialize)]
pub struct Installation {
    pub id: i64,
    pub account: Account,
}
#[derive(Deserialize)]
pub struct Account {
    pub login: String,
}

impl GitHub {
    pub fn new(config: GitHubConfig) -> Result<Self> {
        let http = reqwest::Client::builder()
            .user_agent("veyra")
            .timeout(std::time::Duration::from_secs(20))
            .build()?;
        Ok(Self { http, config })
    }

    pub fn has_app(&self) -> bool {
        self.config.app.is_some()
    }

    pub fn clone_url(&self, repository: &str) -> String {
        format!("{}/{repository}.git", self.config.web_url)
    }

    fn request(&self, method: Method, path: &[&str], token: Option<&str>) -> Result<RequestBuilder> {
        let mut url: Url = self.config.api_url.parse()?;
        url.path_segments_mut().ok().context("bad GITHUB_API_URL")?.pop_if_empty().extend(path);
        let r = self.http.request(method, url).header("accept", "application/vnd.github+json");
        Ok(match token {
            Some(t) => r.bearer_auth(t),
            None => r,
        })
    }

    fn repo(&self, method: Method, repository: &str, path: &[&str], token: Option<&str>) -> Result<RequestBuilder> {
        let (owner, name) = repository.split_once('/').context("bad repository name")?;
        self.request(method, &[&["repos", owner, name], path].concat(), token)
    }

    fn app_jwt(&self) -> Result<String> {
        let app = self.config.app.as_ref().context("no GitHub App is configured")?;
        let now = Utc::now().timestamp();
        let claims = json!({"iat": now - 60, "exp": now + 540, "iss": app.id});
        // Multi-line values are awkward in env files, so `\n` escapes are accepted.
        let key = EncodingKey::from_rsa_pem(app.private_key.replace("\\n", "\n").as_bytes())?;
        Ok(jsonwebtoken::encode(&Header::new(Algorithm::RS256), &claims, &key)?)
    }

    /// A one-hour token limited to a single repository and the given permissions.
    pub async fn installation_token(&self, installation: i64, repository: &str, permissions: Value) -> Result<String> {
        #[derive(Deserialize)]
        struct Token {
            token: String,
        }
        let name = repository.split_once('/').context("bad repository name")?.1;
        let r = self
            .request(
                Method::POST,
                &["app", "installations", &installation.to_string(), "access_tokens"],
                Some(&self.app_jwt()?),
            )?
            .json(&json!({"repositories": [name], "permissions": permissions}))
            .send()
            .await?;
        Ok(ok(r).await?.json::<Token>().await?.token)
    }

    pub async fn repository_id(&self, token: Option<&str>, repository: &str) -> Result<i64> {
        #[derive(Deserialize)]
        struct Repo {
            id: i64,
        }
        Ok(ok(self.repo(Method::GET, repository, &[], token)?.send().await?).await?.json::<Repo>().await?.id)
    }

    /// Commit at the head of a branch, or `None` if the branch does not exist.
    pub async fn branch_head(&self, token: Option<&str>, repository: &str, branch: &str) -> Result<Option<String>> {
        let r = self.repo(Method::GET, repository, &["branches", branch], token)?.send().await?;
        if r.status() == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        let v: Value = ok(r).await?.json().await?;
        Ok(v["commit"]["sha"].as_str().map(Into::into))
    }

    pub async fn branch_contains(&self, token: Option<&str>, repository: &str, branch: &str, commit: &str) -> Result<bool> {
        let range = format!("{branch}...{commit}");
        let r = self.repo(Method::GET, repository, &["compare", &range], token)?.send().await?;
        if r.status() == StatusCode::NOT_FOUND {
            return Ok(false);
        }
        let v: Value = ok(r).await?.json().await?;
        Ok(matches!(v["status"].as_str(), Some("identical" | "behind")))
    }

    pub async fn commit_status(&self, token: &str, repository: &str, commit: &str, body: &Value) -> Result<()> {
        let r = self.repo(Method::POST, repository, &["statuses", commit], Some(token))?.json(body).send().await?;
        ok(r).await.map(drop)
    }

    /// Edits the existing comment, or posts a new one if there is none any more.
    pub async fn upsert_comment(
        &self,
        token: &str,
        repository: &str,
        pull_request: i64,
        existing: Option<i64>,
        body: &str,
    ) -> Result<i64> {
        let body = json!({"body": body});
        if let Some(id) = existing {
            let path = ["issues", "comments", &id.to_string()];
            let r = self.repo(Method::PATCH, repository, &path, Some(token))?.json(&body).send().await?;
            if r.status() != StatusCode::NOT_FOUND {
                ok(r).await?;
                return Ok(id);
            }
        }
        let path = ["issues", &pull_request.to_string(), "comments"];
        let r = self.repo(Method::POST, repository, &path, Some(token))?.json(&body).send().await?;
        ok(r).await?.json::<Value>().await?["id"].as_i64().context("comment without id")
    }

    pub fn install_url(&self, state: &str) -> Result<String> {
        let app = self.config.app.as_ref().context("no GitHub App is configured")?;
        Ok(format!("{}/apps/{}/installations/new?state={state}", self.config.web_url, app.slug))
    }

    /// Installations the user behind an OAuth `code` can access. An installation id in a
    /// callback URL proves nothing by itself.
    pub async fn user_installations(&self, code: &str, client_secret: &str) -> Result<Vec<Installation>> {
        #[derive(Deserialize)]
        struct Page {
            installations: Vec<Installation>,
        }
        let app = self.config.app.as_ref().context("no GitHub App is configured")?;
        let r = self
            .http
            .post(format!("{}/login/oauth/access_token", self.config.web_url))
            .header("accept", "application/json")
            .form(&[("client_id", &*app.client_id), ("client_secret", client_secret), ("code", code)])
            .send()
            .await?;
        let v: Value = ok(r).await?.json().await?;
        let token = v["access_token"].as_str().context("GitHub refused the authorization code")?;
        let r = self.request(Method::GET, &["user", "installations"], Some(token))?.query(&[("per_page", "100")]);
        Ok(ok(r.send().await?).await?.json::<Page>().await?.installations)
    }
}

async fn ok(r: reqwest::Response) -> Result<reqwest::Response> {
    if r.status().is_success() {
        return Ok(r);
    }
    let (status, path) = (r.status(), r.url().path().to_owned());
    let body: String = r.text().await.unwrap_or_default().chars().take(300).collect();
    bail!("GitHub answered {status} for {path}: {body}")
}

pub fn verify_signature(secret: &str, body: &[u8], header: &str) -> bool {
    let Some(Ok(given)) = header.strip_prefix("sha256=").map(hex::decode) else { return false };
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).expect("any key length");
    mac.update(body);
    mac.verify_slice(&given).is_ok()
}

/// The installation that sent the event and what happened, or `None` if it does not matter here.
pub fn parse_event(name: &str, v: &Value) -> Result<Option<(i64, GitEvent)>> {
    let time = |v: &Value| match v {
        Value::Number(n) => n.as_i64().and_then(|s| DateTime::from_timestamp(s, 0)),
        v => v.as_str().and_then(|s| s.parse::<DateTime<Utc>>().ok()),
    };
    let text = |v: &Value| v.as_str().map(str::to_owned).context("missing field in webhook payload");
    let repo = &v["repository"];
    let mut at = time(&repo["pushed_at"]);
    let change = match name {
        "push" => {
            let Some(branch) = v["ref"].as_str().and_then(|r| r.strip_prefix("refs/heads/")) else { return Ok(None) };
            let branch = branch.to_owned();
            if v["deleted"] == true {
                Change::BranchDeleted { branch }
            } else {
                Change::Pushed { branch, commit: text(&v["after"])? }
            }
        }
        "delete" if v["ref_type"] == "branch" => Change::BranchDeleted { branch: text(&v["ref"])? },
        "pull_request" => {
            let pr = &v["pull_request"];
            let number = pr["number"].as_i64().context("pull request without number")?;
            at = time(&pr["updated_at"]);
            match v["action"].as_str() {
                Some("opened" | "synchronize" | "reopened") => Change::PullRequestUpdated {
                    number,
                    branch: text(&pr["head"]["ref"])?,
                    commit: text(&pr["head"]["sha"])?,
                    from_fork: pr["head"]["repo"]["id"] != repo["id"],
                },
                Some("closed") => Change::PullRequestClosed { number },
                _ => return Ok(None),
            }
        }
        _ => return Ok(None),
    };
    // Without an installation there is no organization to act for.
    let Some(installation) = v["installation"]["id"].as_i64() else { return Ok(None) };
    let event = GitEvent {
        repository: text(&repo["full_name"])?,
        repository_id: repo["id"].as_i64().context("repository without id")?,
        at: at.unwrap_or_else(Utc::now),
        change,
    };
    Ok(Some((installation, event)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signature() {
        // Vector from GitHub's webhook documentation.
        let sig = "sha256=757107ea0eb2509fc211221cce984b8a37570b6d7586c22c46f4379c8b043e17";
        assert!(verify_signature("It's a Secret to Everybody", b"Hello, World!", sig));
        assert!(!verify_signature("other", b"Hello, World!", sig));
        assert!(!verify_signature("It's a Secret to Everybody", b"Hello, World!", "sha256="));
    }

    #[test]
    fn events() {
        let base = json!({"installation": {"id": 7}, "repository": {"id": 1, "full_name": "a/b", "pushed_at": 1700000000}});
        let with = |extra: Value| {
            let mut v = base.clone();
            v.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            v
        };
        let change = |n: &str, v: Value| parse_event(n, &with(v)).unwrap().map(|e| e.1.change);
        assert_eq!(
            change("push", json!({"ref": "refs/heads/feature/x", "after": "c1"})),
            Some(Change::Pushed { branch: "feature/x".into(), commit: "c1".into() })
        );
        assert_eq!(
            change("push", json!({"ref": "refs/heads/x", "deleted": true, "after": "0"})),
            Some(Change::BranchDeleted { branch: "x".into() })
        );
        assert_eq!(change("push", json!({"ref": "refs/tags/v1", "after": "c1"})), None);
        assert_eq!(change("delete", json!({"ref": "v1", "ref_type": "tag"})), None);
        let pr = |head_repo: Value| {
            json!({"action": "opened", "pull_request": {"number": 5, "updated_at": "2026-01-01T00:00:00Z",
                "head": {"ref": "x", "sha": "c", "repo": head_repo}}})
        };
        for (repo, fork) in [(json!({"id": 1}), false), (json!({"id": 2}), true), (Value::Null, true)] {
            assert!(matches!(change("pull_request", pr(repo)),
                Some(Change::PullRequestUpdated { from_fork, .. }) if from_fork == fork));
        }
    }
}
