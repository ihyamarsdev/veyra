use anyhow::{Context, Result};
use std::env;

pub fn required(name: &str) -> Result<String> {
    optional(name).with_context(|| format!("{name} is not set"))
}

pub fn optional(name: &str) -> Option<String> {
    env::var(name).ok().filter(|v| !v.is_empty())
}

pub fn or(name: &str, default: &str) -> String {
    optional(name).unwrap_or_else(|| default.into())
}

/// A Secrets Store CSI mount and inline keys are mutually exclusive. Never fall
/// back to stale environment values when the external store is unavailable.
pub fn master_keys() -> Result<(String, Option<String>)> {
    let Some(dir) = optional("MASTER_KEY_DIR") else {
        return Ok((required("MASTER_KEY")?, optional("MASTER_KEY_PREVIOUS")));
    };
    anyhow::ensure!(optional("MASTER_KEY").is_none() && optional("MASTER_KEY_PREVIOUS").is_none(),
        "set MASTER_KEY_DIR or inline keys, not both");
    let dir = std::path::Path::new(&dir);
    let current = std::fs::read_to_string(dir.join("MASTER_KEY")).context("reading mounted MASTER_KEY")?;
    let previous = match std::fs::read_to_string(dir.join("MASTER_KEY_PREVIOUS")) {
        Ok(key) => Some(key),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e).context("reading mounted MASTER_KEY_PREVIOUS"),
    };
    Ok((current, previous))
}

/// Base URL without a trailing slash.
pub fn url(name: &str, default: &str) -> String {
    or(name, default).trim_end_matches('/').into()
}

#[derive(Clone)]
pub struct GitHubConfig {
    pub api_url: String,
    pub web_url: String,
    pub app: Option<GitHubAppConfig>,
}

#[derive(Clone)]
pub struct GitHubAppConfig {
    pub id: String,
    pub slug: String,
    pub private_key: String,
    pub client_id: String,
}

impl GitHubConfig {
    pub fn from_env() -> Result<Self> {
        let app = match optional("GITHUB_APP_ID") {
            None => None,
            Some(id) => Some(GitHubAppConfig {
                id,
                slug: required("GITHUB_APP_SLUG")?,
                private_key: required("GITHUB_APP_PRIVATE_KEY")?,
                client_id: required("GITHUB_APP_CLIENT_ID")?,
            }),
        };
        Ok(Self {
            api_url: url("GITHUB_API_URL", "https://api.github.com"),
            web_url: url("GITHUB_URL", "https://github.com"),
            app,
        })
    }
}
