//! Talks to Veyra's API: who is calling, repeating what is safe to repeat, and what an answer means.
use veyra_core::crypto::sha256_hex;
use reqwest::{Client, Method, StatusCode};
use serde_json::{Value, json};
use std::{env, fmt, fs, io::Write, os::unix::fs::OpenOptionsExt, path::PathBuf, sync::LazyLock, time::Duration};
use tokio::time::sleep;

/// Exit codes, so that a pipeline can tell what to do.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Unexpected = 1,
    Usage = 2,
    SignedOut = 3,
    Denied = 4,
    Conflict = 5,
    Failed = 6,
    TimedOut = 7,
    NoCapacity = 8,
    Unavailable = 9,
}

#[derive(Debug)]
pub struct Failure(pub Kind, pub String);
pub type Result<T, E = Failure> = std::result::Result<T, E>;

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(&self.1)
    }
}

pub fn fail<T>(kind: Kind, why: impl Into<String>) -> Result<T> {
    Err(Failure(kind, why.into()))
}

fn meaning(status: StatusCode) -> Kind {
    match status.as_u16() {
        401 => Kind::SignedOut,
        403 | 404 => Kind::Denied,
        409 => Kind::Conflict,
        422 | 400 => Kind::Usage,
        429 | 500.. => Kind::Unavailable,
        _ => Kind::Unexpected,
    }
}

fn config_file() -> PathBuf {
    let base = env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(env::var_os("HOME").unwrap_or_default()).join(".config"));
    base.join("veyra/config.json")
}

pub fn load() -> Value {
    fs::read_to_string(config_file()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_else(|| json!({}))
}

pub fn save(v: &Value) -> Result<()> {
    let path = config_file();
    let write = || -> std::io::Result<()> {
        fs::create_dir_all(path.parent().expect("has a folder"))?;
        // Written beside it first: a token file that exists already may be readable by others.
        let new = path.with_extension("new");
        let _ = fs::remove_file(&new);
        fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&new)?.write_all(v.to_string().as_bytes())?;
        fs::rename(new, &path)
    };
    write().map_err(|e| Failure(Kind::Unexpected, format!("cannot write {}: {e}", path.display())))
}

pub struct Api {
    pub url: String,
    pub project: Option<String>,
    pub application: Option<String>,
    pub organization: Option<String>,
    pub key: Option<String>,
    pub http: Client,
    token: Option<String>,
}

impl Api {
    pub fn new(url: Option<String>, key: Option<String>, project: Option<String>, application: Option<String>, organization: Option<String>) -> Result<Self> {
        let saved = load();
        let text = |k: &str| saved[k].as_str().map(str::to_owned);
        let Some(url) = url.or(text("api_url")) else { return fail(Kind::Usage, "set --api-url or VEYRA_API_URL") };
        let url = url.trim_end_matches('/').to_owned();
        // A saved token belongs to the address it came from, and is sent nowhere else.
        let token = env::var("VEYRA_TOKEN").ok().filter(|t| !t.is_empty()).or(text("token").filter(|_| text("api_url").as_deref() == Some(&url)));
        let http = Client::builder().timeout(Duration::from_secs(30)).build().map_err(|e| Failure(Kind::Unexpected, e.to_string()))?;
        Ok(Self { url, project, application, organization, key, http, token })
    }

    pub fn project(&self) -> Result<&str> {
        self.project.as_deref().ok_or(Failure(Kind::Usage, "set --project or VEYRA_PROJECT".into()))
    }

    pub fn signed_in(&self) -> bool {
        self.token.is_some()
    }

    pub fn keep(&mut self, token: String) -> Result<()> {
        save(&json!({"api_url": self.url, "token": token}))?;
        self.token = Some(token);
        Ok(())
    }

    async fn once(&self, method: Method, url: &str, body: Option<&Value>, token: Option<&str>) -> Result<Value> {
        let mut r = self.http.request(method, url);
        if let Some(t) = token {
            r = r.bearer_auth(t);
        }
        // Which skill an agent follows, for the organization's Activity.
        if let Some(skill) = env::var("VEYRA_SKILL").ok().filter(|s| veyra_core::skills::is_name(s) && url.starts_with(&self.url)) {
            r = r.header("x-veyra-skill", skill);
        }
        if let Some(b) = body {
            r = r.json(b).header("idempotency-key", self.idempotency(url, b));
        }
        let r = r.send().await.map_err(|e| Failure(Kind::Unavailable, format!("{} did not answer: {}", self.url, e.without_url())))?;
        let (status, text) = (r.status(), r.text().await.unwrap_or_default());
        let value = serde_json::from_str::<Value>(&text).unwrap_or(Value::String(text));
        if status.is_success() {
            return Ok(value);
        }
        let why = value["error"]["message"].as_str().map_or_else(|| format!("the server answered {status}"), str::to_owned);
        fail(meaning(status), why)
    }

    /// The same request from the same job is the same operation, however often it is sent. By hand,
    /// two equal commands are two operations.
    fn idempotency(&self, url: &str, body: &Value) -> String {
        let run = ["GITHUB_RUN_ID", "GITHUB_RUN_ATTEMPT", "GITHUB_JOB"].map(|k| env::var(k).unwrap_or_default());
        let own = self.key.clone().unwrap_or_else(|| if run[0].is_empty() { PROCESS.clone() } else { run.join("/") });
        sha256_hex(&format!("{own}\n{url}\n{body}"))
    }

    /// Repeats what the network or the server lost, and signs in again if a pipeline's session ended.
    pub async fn send(&mut self, method: Method, path: &str, body: Option<Value>) -> Result<Value> {
        let url = format!("{}/api/v1{path}", self.url);
        let (mut tries, mut renewed) = (0, false);
        loop {
            match self.once(method.clone(), &url, body.as_ref(), self.token.as_deref()).await {
                Err(Failure(Kind::Unavailable, _)) if tries < 4 => {
                    tries += 1;
                    sleep(pause(tries)).await;
                }
                Err(Failure(Kind::SignedOut, _)) if !renewed && in_github() && env::var_os("VEYRA_TOKEN").is_none_or(|t| t.is_empty()) => {
                    renewed = true;
                    self.github().await?;
                }
                Err(Failure(Kind::SignedOut, _)) => return fail(Kind::SignedOut, "not signed in, or the sign-in has ended; run: veyra auth login"),
                r => return r,
            }
        }
    }

    pub async fn get(&mut self, path: &str) -> Result<Value> {
        self.send(Method::GET, path, None).await
    }

    pub async fn post(&mut self, path: &str, body: Value) -> Result<Value> {
        self.send(Method::POST, path, Some(body)).await
    }

    /// Trades the workflow's own identity for a short session.
    pub async fn github(&mut self) -> Result<()> {
        let (Ok(url), Ok(request)) = (env::var("ACTIONS_ID_TOKEN_REQUEST_URL"), env::var("ACTIONS_ID_TOKEN_REQUEST_TOKEN")) else {
            return fail(Kind::SignedOut, "GitHub gives this job no identity; it needs \"permissions: id-token: write\", which forks never get");
        };
        let audience = env::var("VEYRA_AUDIENCE").unwrap_or_else(|_| self.url.clone());
        let id = self.once(Method::GET, &format!("{url}&audience={audience}"), None, Some(&request)).await?;
        let body = json!({"token": id["value"], "project": self.project()?, "application": self.application, "organization": self.organization});
        let session = self.once(Method::POST, &format!("{}/api/v1/auth/github/oidc", self.url), Some(&body), None).await?;
        let token = session["access_token"].as_str().unwrap_or_default().to_owned();
        println!("::add-mask::{token}");
        self.keep(token)
    }
}

/// Stands for this one run of the command, when nothing else does.
static PROCESS: LazyLock<String> = LazyLock::new(|| veyra_core::crypto::random_token(""));

pub fn in_github() -> bool {
    env::var_os("ACTIONS_ID_TOKEN_REQUEST_URL").is_some()
}

fn pause(tries: u32) -> Duration {
    let unit = env::var("VEYRA_RETRY_MS").ok().and_then(|v| v.parse().ok()).unwrap_or(2000);
    Duration::from_millis(unit * u64::from(tries))
}
