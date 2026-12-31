//! `veyra`: the API from a terminal or a pipeline. What a program should read goes to stdout, what
//! a person reads while waiting goes to stderr.
mod api;

use api::{Api, Failure, Kind, Result, fail};
use clap::{Args, Parser, Subcommand, ValueEnum};
use reqwest::Method;
use serde_json::{Map, Value, json};
use std::{collections::HashSet, env, io::{IsTerminal, Write}, process::ExitCode, time::Duration};
use tokio::time::{Instant, sleep};

#[derive(Parser)]
#[command(name = "veyra", version, about = "Ephemeral environments from a terminal or a pipeline")]
struct Cli {
    /// Where Veyra is, such as https://veyra.example.com
    #[arg(long, global = true, env = "VEYRA_API_URL")]
    api_url: Option<String>,
    #[arg(long, global = true, env = "VEYRA_PROJECT")]
    project: Option<String>,
    /// Defaults to the application of the project's default blueprint
    #[arg(long, global = true, env = "VEYRA_APPLICATION")]
    application: Option<String>,
    /// Needed only if several organizations have the project
    #[arg(long, global = true, env = "VEYRA_ORGANIZATION")]
    organization: Option<String>,
    #[arg(long, global = true, env = "VEYRA_OUTPUT", value_enum, default_value = "human")]
    output: Output,
    /// Makes equal commands one operation. In GitHub Actions the run and job do that already
    #[arg(long, global = true)]
    idempotency_key: Option<String>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Clone, Copy, PartialEq, ValueEnum)]
enum Output {
    Human,
    Json,
}

#[derive(Subcommand)]
#[allow(clippy::large_enum_variant)] // parsed once per run
enum Command {
    /// Sign in and out
    #[command(subcommand)]
    Auth(Auth),
    #[command(subcommand)]
    Project(List),
    #[command(subcommand)]
    Cluster(Cluster),
    #[command(subcommand)]
    Blueprint(Blueprint),
    #[command(subcommand, visible_alias = "env")]
    Environment(Environment),
    /// Services of an environment made from a blueprint
    #[command(subcommand)]
    Service(Service),
    /// Jobs of an environment made from a blueprint, such as migrations
    #[command(subcommand)]
    Job(Job),
    /// What a coding agent should know, as your organization wants it
    #[command(subcommand)]
    Skill(Skill),
    /// Any request to the API, such as: veyra api /environments/ID/events
    Api {
        /// What follows /api/v1
        path: String,
        /// GET, or POST with --data, unless given
        #[arg(short = 'X', long)]
        method: Option<Method>,
        /// JSON to send, @FILE to read it from, or - for standard input
        #[arg(short, long)]
        data: Option<String>,
    },
}

#[derive(Subcommand)]
enum Skill {
    List,
    /// Print a skill for an agent to follow
    Show { name: String },
}

#[derive(Subcommand)]
enum Auth {
    /// In the browser, or in GitHub Actions with the workflow's identity
    Login {
        #[arg(long)]
        github_oidc: bool,
    },
    Logout,
    Status,
}

#[derive(Subcommand)]
enum List {
    List,
}

#[derive(Subcommand)]
enum Cluster {
    List,
    /// Record an existing EKS cluster and print the token its agent enrolls with, once
    Register {
        #[arg(long)]
        name: String,
        #[arg(long)]
        region: String,
        /// ARN of a verified ECR role
        #[arg(long)]
        registry: String,
        #[arg(long)]
        domain: String,
    },
}

#[derive(Subcommand)]
enum Blueprint {
    List,
    /// Create a draft from a YAML or JSON definition
    Create {
        #[arg(long)]
        name: String,
        #[arg(long)]
        slug: String,
        #[arg(long)]
        file: String,
    },
    /// List what is wrong with the draft, or with a file
    Validate {
        slug: String,
        #[arg(long)]
        file: Option<String>,
    },
    /// Turn the draft, or a file, into a new version
    Publish {
        slug: String,
        #[arg(long)]
        file: Option<String>,
        #[arg(long, default_value = "")]
        note: String,
    },
}

/// Which environment: one of these.
#[derive(Args, Clone)]
#[group(required = true, multiple = false)]
struct Which {
    #[arg(long)]
    id: Option<String>,
    #[arg(long)]
    name: Option<String>,
    /// Pull request number
    #[arg(long)]
    pr: Option<u64>,
    #[arg(long)]
    branch: Option<String>,
}

#[derive(Args, Default)]
struct Changes {
    /// SERVICE=TAG or SERVICE@sha256:... Can be repeated
    #[arg(long = "image", value_name = "SERVICE=TAG")]
    images: Vec<String>,
    /// [SERVICE:]KEY=VALUE
    #[arg(long = "var", value_name = "KEY=VALUE")]
    variables: Vec<String>,
    /// [SERVICE:]KEY=services.db.host, without the ${{ }} that GitHub would replace itself
    #[arg(long = "alias", value_name = "KEY=REFERENCE")]
    aliases: Vec<String>,
    /// [SERVICE:]KEY, whose value is read from the environment variable KEY and kept secret
    #[arg(long = "secret-from-env", value_name = "KEY")]
    secrets: Vec<String>,
    /// NAME=VALUE for one of the blueprint's parameters. Can be repeated
    #[arg(long = "param", value_name = "NAME=VALUE")]
    parameters: Vec<String>,
    /// NAME of a parameter whose value is read from the environment variable NAME, for secret ones
    #[arg(long = "param-from-env", value_name = "NAME")]
    parameters_from_env: Vec<String>,
    /// SERVICE=N replicas of a container, within what the cluster allows
    #[arg(long = "replicas", value_name = "SERVICE=N")]
    replicas: Vec<String>,
    /// SERVICE=REQUEST[/LIMIT] of CPU, such as web=250m/1. One value is both
    #[arg(long = "cpu", value_name = "SERVICE=AMOUNT")]
    cpu: Vec<String>,
    /// SERVICE=REQUEST[/LIMIT] of memory, such as web=256Mi/1Gi. One value is both
    #[arg(long = "memory", value_name = "SERVICE=AMOUNT")]
    memory: Vec<String>,
}

#[derive(Args)]
struct Waiting {
    /// Return when it is done, and fail if it does not work out
    #[arg(long)]
    wait: bool,
    /// How long to wait, such as 25m
    #[arg(long, default_value = "30m", value_parser = duration)]
    timeout: Duration,
}

#[derive(Args)]
struct New {
    #[arg(long)]
    blueprint: Option<String>,
    #[arg(long)]
    commit: Option<String>,
    /// How long it lives, such as 24h
    #[arg(long)]
    ttl: Option<String>,
    /// One name under the cluster's preview domain
    #[arg(long)]
    domain: Option<String>,
    #[command(flatten)]
    changes: Changes,
}

#[derive(Subcommand)]
enum Environment {
    List,
    /// Make a named environment from a blueprint
    Clone {
        #[arg(long)]
        name: String,
        #[arg(long)]
        branch: Option<String>,
        /// Also run it. Without this it takes no place in the cluster
        #[arg(long)]
        deploy: bool,
        #[command(flatten)]
        new: New,
        #[command(flatten)]
        waiting: Waiting,
    },
    /// Create or update the environment of a pull request, a branch or a name
    Deploy {
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        pr: Option<u64>,
        #[arg(long)]
        branch: Option<String>,
        /// Digest of the image just pushed, for the service people open
        #[arg(long)]
        image_digest: Option<String>,
        /// Run what it already has again, changed only by --image, --var, --alias, --secret-from-env, --param and the sizes
        #[arg(long, conflicts_with_all = ["commit", "blueprint", "ttl", "domain", "image_digest"])]
        redeploy: bool,
        #[command(flatten)]
        new: New,
        #[command(flatten)]
        waiting: Waiting,
    },
    Status {
        #[command(flatten)]
        which: Which,
    },
    /// Until it is ready, or stopped or deleted if that is where it is going
    Wait {
        #[command(flatten)]
        which: Which,
        #[arg(long, default_value = "30m", value_parser = duration)]
        timeout: Duration,
    },
    Start {
        #[command(flatten)]
        which: Which,
        #[command(flatten)]
        waiting: Waiting,
    },
    /// Go on after a failed or cancelled deployment, without the jobs that had succeeded
    Retry {
        #[command(flatten)]
        which: Which,
        #[command(flatten)]
        changes: Changes,
        #[command(flatten)]
        waiting: Waiting,
    },
    /// Give up the deployment in progress. What ran before keeps running
    Cancel {
        #[command(flatten)]
        which: Which,
        /// Also end a migration in progress, which can leave the database half changed
        #[arg(long)]
        force: bool,
    },
    /// Remove the pods and keep the data
    Stop {
        #[command(flatten)]
        which: Which,
        #[command(flatten)]
        waiting: Waiting,
    },
    /// Remove it with its data. Fine if it is already gone
    Delete {
        #[command(flatten)]
        which: Which,
        #[arg(long)]
        yes: bool,
        #[command(flatten)]
        waiting: Waiting,
    },
    ExtendTtl {
        #[command(flatten)]
        which: Which,
        /// From now
        #[arg(long)]
        ttl: String,
    },
}

#[derive(Subcommand)]
enum Job {
    /// Run one again while everything else goes on
    Run {
        job: String,
        #[command(flatten)]
        which: Which,
        #[command(flatten)]
        waiting: Waiting,
    },
}

#[derive(Subcommand)]
enum Service {
    List {
        #[command(flatten)]
        which: Which,
    },
    Logs {
        /// All of them without it
        service: Option<String>,
        #[command(flatten)]
        which: Which,
        #[arg(long)]
        follow: bool,
    },
    /// Deploy again with another image, which stays for later deployments
    UpdateImage {
        /// SERVICE=TAG or SERVICE@sha256:...
        image: String,
        #[command(flatten)]
        which: Which,
        #[command(flatten)]
        waiting: Waiting,
    },
}

fn duration(s: &str) -> Result<Duration, String> {
    s.parse::<veyra_core::policy::Ttl>().ok().and_then(|t| t.duration().to_std().ok()).ok_or_else(|| "expected for example 90s, 25m or 1h".into())
}

fn usage<T>(why: impl Into<String>) -> Result<T> {
    fail(Kind::Usage, why)
}

fn read(file: &str) -> Result<Value> {
    let text = std::fs::read_to_string(file).map_err(|e| Failure(Kind::Usage, format!("{file}: {e}")))?;
    // JSON is YAML too.
    serde_norway::from_str(&text).map_err(|e| Failure(Kind::Usage, format!("{file}: {e}")))
}

/// `images`, `variables` and `parameters` as the API takes them, to put into a request.
fn changes(c: &Changes) -> Result<Map<String, Value>> {
    let mut images = Map::new();
    for i in &c.images {
        let (service, choice) = match (i.split_once("@sha256:"), i.split_once('=')) {
            (Some((s, hex)), _) => (s, json!({"digest": format!("sha256:{hex}")})),
            (None, Some((s, tag))) if !tag.is_empty() => (s, json!({"tag": tag})),
            _ => return usage(format!("--image {i}: expected SERVICE=TAG or SERVICE@sha256:...")),
        };
        images.insert(service.into(), choice);
    }
    let mut variables = Vec::new();
    let place = |s: &str| match s.split_once(':') {
        Some((service, key)) => (service.to_owned(), key.to_owned()),
        None => (String::new(), s.to_owned()),
    };
    for (given, flag) in [(&c.variables, "--var"), (&c.aliases, "--alias")] {
        for g in given {
            let Some((key, value)) = g.split_once('=') else { return usage(format!("{flag} {g}: expected KEY=VALUE")) };
            let (service, key) = place(key);
            let value = if flag == "--alias" { format!("${{{{ {value} }}}}") } else { value.to_owned() };
            variables.push(json!({"service": service, "key": key, "value": value}));
        }
    }
    for s in &c.secrets {
        let (service, key) = place(s);
        let Ok(value) = env::var(&key) else { return usage(format!("--secret-from-env {key}: there is no such environment variable")) };
        variables.push(json!({"service": service, "key": key, "value": value, "secret": true}));
    }
    let mut parameters = Map::new();
    for g in &c.parameters {
        let Some((name, value)) = g.split_once('=').filter(|(n, _)| !n.is_empty()) else { return usage(format!("--param {g}: expected NAME=VALUE")) };
        parameters.insert(name.into(), value.into());
    }
    for name in &c.parameters_from_env {
        let Ok(value) = env::var(name) else { return usage(format!("--param-from-env {name}: there is no such environment variable")) };
        parameters.insert(name.into(), value.into());
    }
    let mut sizes = Map::new();
    for g in &c.replicas {
        let Some((service, n)) = g.split_once('=').and_then(|(s, n)| Some((s, n.parse::<u32>().ok()?))) else { return usage(format!("--replicas {g}: expected SERVICE=N")) };
        sizes.entry(service).or_insert_with(|| json!({}))["replicas"] = n.into();
    }
    for (given, flag, kind) in [(&c.cpu, "--cpu", "cpu"), (&c.memory, "--memory", "memory")] {
        for g in given {
            let Some((service, amounts)) = g.split_once('=').filter(|(s, a)| !s.is_empty() && !a.is_empty()) else { return usage(format!("{flag} {g}: expected SERVICE=REQUEST[/LIMIT]")) };
            let (request, limit) = amounts.split_once('/').unwrap_or((amounts, amounts));
            let size = sizes.entry(service).or_insert_with(|| json!({}));
            size["resources"]["requests"][kind] = request.into();
            size["resources"]["limits"][kind] = limit.into();
        }
    }
    let mut out = Map::from_iter([("images".into(), images.into()), ("variables".into(), variables.into())]);
    // Left out when empty, so that servers from before them still take the request.
    for (key, value) in [("parameters", parameters), ("sizes", sizes)] {
        if !value.is_empty() {
            out.insert(key.into(), value.into());
        }
    }
    Ok(out)
}

/// Puts what `changes` made into a request body.
fn with(mut body: Value, changes: Map<String, Value>) -> Value {
    if let Some(b) = body.as_object_mut() {
        b.extend(changes);
    }
    body
}

fn encode(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { char::from(b).to_string() } else { format!("%{b:02X}") }).collect()
}

struct Tool {
    api: Api,
    output: Output,
}

impl Tool {
    /// The answer for programs, or lines for people.
    fn show(&self, v: &Value, lines: impl FnOnce() -> String) {
        let text = if self.output == Output::Json { format!("{v}") } else { lines() };
        // A closed pipe, as `head` leaves behind, is not an error worth a panic.
        let _ = writeln!(std::io::stdout(), "{}", text.trim_end());
    }

    fn selector(&self, w: &Which) -> Result<Value> {
        let a = &self.api;
        let mut v = json!({"project": a.project()?});
        for (k, given) in [
            ("application", a.application.clone().map(Value::from)), ("organization", a.organization.clone().map(Value::from)), ("environment_id", w.id.clone().map(Value::from)),
            ("name", w.name.clone().map(Value::from)), ("pull_request_number", w.pr.map(Value::from)), ("branch", w.branch.clone().map(Value::from)),
        ] {
            if let Some(g) = given {
                v[k] = g;
            }
        }
        Ok(v)
    }

    async fn status(&mut self, selector: &Value) -> Result<Value> {
        let text = |v: &Value| v.as_str().map_or_else(|| v.to_string(), str::to_owned);
        let query: Vec<String> = selector.as_object().into_iter().flatten().map(|(k, v)| format!("{k}={}", encode(&text(v)))).collect();
        self.api.get(&format!("/ci/environments/status?{}", query.join("&"))).await
    }

    fn describe(&self, e: &Value) {
        self.show(e, || {
            let text = |k: &str| e[k].as_str().unwrap_or_default();
            let mut out = format!("{} {}", text("status"), text("name"));
            if let Some(b) = e["blueprint"].as_object() {
                out += &format!(", blueprint {} v{}", b["slug"].as_str().unwrap_or_default(), b["version"]);
            }
            for (label, k) in [("Problem", "message"), ("Address", "preview_url"), ("Ends   ", "expires_at")] {
                if !text(k).is_empty() {
                    out += &format!("\n{label} {}", text(k));
                }
            }
            out
        });
    }

    /// Follows one environment to where it is going, telling its steps on the way.
    async fn settle(&mut self, id: &str, deployment: Option<&str>, goal: &str, timeout: Duration) -> Result<Value> {
        let (started, by_id) = (Instant::now(), Which { id: Some(id.into()), name: None, pr: None, branch: None });
        let selector = self.selector(&by_id)?;
        let poll = Duration::from_millis(env::var("VEYRA_POLL_MS").ok().and_then(|v| v.parse().ok()).unwrap_or(4000));
        let (mut last, mut told) = (String::new(), HashSet::new());
        loop {
            let e = self.status(&selector).await?;
            let status = e["status"].as_str().unwrap_or_default().to_owned();
            if status != last {
                eprintln!("{} {status}", e["name"].as_str().unwrap_or_default());
                last.clone_from(&status);
            }
            if let Some(d) = deployment.filter(|_| goal == "ready") {
                // What happened to a deployment that was replaced says nothing about this one.
                if e["deployment"]["id"].as_str().is_some_and(|now| now != d) {
                    return fail(Kind::Conflict, "a newer deployment took over");
                }
                let steps = self.api.get(&format!("/deployments/{d}/steps")).await.unwrap_or_default();
                for (i, s) in steps.as_array().into_iter().flatten().enumerate() {
                    let text = |k: &str| s[k].as_str().unwrap_or_default();
                    if matches!(text("status"), "succeeded" | "failed" | "skipped") && told.insert(i) {
                        let service = if text("service").is_empty() { "tidying up" } else { text("service") };
                        eprintln!("  {:<16} {service:<24} {}", text("stage"), text("status"));
                        if text("status") == "failed" {
                            eprintln!("{}", text("message").lines().map(|l| format!("      {l}\n")).collect::<String>().trim_end());
                        }
                    }
                }
            }
            let why = || e["message"].as_str().unwrap_or("no details").to_owned();
            match status.as_str() {
                s if s == goal => return Ok(e),
                "cancelled" if goal == "ready" => return fail(Kind::Conflict, why()),
                s if s.ends_with("_failed") => return fail(Kind::Failed, format!("{s}: {}", why())),
                "expired" | "deleting" | "deleted" if goal != "deleted" => return fail(Kind::Conflict, format!("the environment is {status}")),
                "stopped" | "created" => return fail(Kind::Conflict, format!("the environment is {status}")),
                _ => {}
            }
            if started.elapsed() > timeout {
                return match status.as_str() {
                    "waiting_capacity" => fail(Kind::NoCapacity, "no place in the cluster became free in time"),
                    _ => fail(Kind::TimedOut, format!("still {status} after {} seconds; it goes on without this command", timeout.as_secs())),
                };
            }
            sleep(poll).await;
        }
    }

    /// Shows an environment that something was asked of, after waiting for it if so wished.
    async fn finish(&mut self, e: Value, goal: &str, w: &Waiting) -> Result<()> {
        let e = match (w.wait, e["id"].as_str()) {
            (true, Some(id)) => self.settle(id, e["deployment"]["id"].as_str(), goal, w.timeout).await?,
            _ => e,
        };
        self.describe(&e);
        Ok(())
    }

    async fn named(&mut self, path: &str, slug: &str, what: &str) -> Result<Value> {
        let all = self.api.get(path).await?;
        let found = all.as_array().into_iter().flatten().find(|x| x["slug"] == slug || x["name"] == slug).cloned();
        found.ok_or(Failure(Kind::Denied, format!("there is no {what} '{slug}' that you can see")))
    }

    async fn organizations(&mut self) -> Result<Vec<Value>> {
        let all = self.api.get("/organizations").await?;
        let wanted = self.api.organization.clone();
        Ok(all.as_array().into_iter().flatten().filter(|o| wanted.as_ref().is_none_or(|w| o["slug"] == **w)).cloned().collect())
    }

    async fn organization(&mut self) -> Result<Value> {
        match <[Value; 1]>::try_from(self.organizations().await?) {
            Ok([o]) => Ok(o),
            Err(all) if all.is_empty() => fail(Kind::Denied, "there is no such organization that you can see"),
            Err(_) => usage("you belong to several organizations; set --organization"),
        }
    }

    /// The only organization, or else that of the project.
    async fn home(&mut self) -> Result<String> {
        let all = self.organizations().await?;
        if all.len() > 1 && self.api.project.is_some() {
            return Ok(self.the_project().await?["organization_id"].as_str().unwrap_or_default().into());
        }
        self.organization().await.map(|o| id(&o).into())
    }

    async fn the_project(&mut self) -> Result<Value> {
        let slug = self.api.project()?.to_owned();
        let mut found = Vec::new();
        for o in self.organizations().await? {
            let all = self.api.get(&format!("/projects?organization_id={}", o["id"].as_str().unwrap_or_default())).await?;
            found.extend(all.as_array().into_iter().flatten().filter(|p| p["slug"] == *slug).cloned());
        }
        match <[Value; 1]>::try_from(found) {
            Ok([p]) => Ok(p),
            Err(all) if all.is_empty() => fail(Kind::Denied, format!("there is no project '{slug}' that you can see")),
            Err(_) => usage("several organizations have this project; set --organization"),
        }
    }

    async fn the_blueprint(&mut self, slug: &str) -> Result<Value> {
        let p = self.the_project().await?;
        self.named(&format!("/projects/{}/blueprints", id(&p)), slug, "blueprint").await
    }
}

fn id(v: &Value) -> &str {
    v["id"].as_str().unwrap_or_default()
}

fn table(rows: &Value, columns: &[&str]) -> String {
    let rows: Vec<Vec<String>> = rows.as_array().into_iter().flatten()
        .map(|r| columns.iter().map(|c| r[*c].as_str().map_or_else(|| if r[*c].is_null() { "-".into() } else { r[*c].to_string() }, str::to_owned)).collect()).collect();
    if rows.is_empty() {
        return "Nothing here".into();
    }
    let width = |i: usize| rows.iter().map(|r| r[i].chars().count()).max().unwrap_or(0);
    rows.iter().map(|r| r.iter().enumerate().map(|(i, c)| format!("{c:<w$}", w = width(i))).collect::<Vec<_>>().join("  ").trim_end().to_owned() + "\n").collect()
}

async fn sign_in(t: &mut Tool) -> Result<()> {
    let host = std::fs::read_to_string("/etc/hostname").or_else(|_| env::var("HOSTNAME")).unwrap_or_else(|_| "a computer".into());
    let begun = t.api.post("/auth/device", json!({"name": format!("veyra on {}", host.trim())})).await?;
    let text = |k: &str| begun[k].as_str().unwrap_or_default().to_owned();
    eprintln!("Open {}\nand check that it shows {}", text("verification_url"), text("user_code"));
    let deadline = Instant::now() + Duration::from_secs(begun["expires_in"].as_u64().unwrap_or(600));
    while Instant::now() < deadline {
        sleep(Duration::from_secs(begun["interval"].as_u64().unwrap_or(3))).await;
        let r = t.api.post("/auth/device/token", json!({"device_code": begun["device_code"]})).await?;
        if let Some(token) = r["access_token"].as_str() {
            t.api.keep(token.into())?;
            eprintln!("Signed in for 30 days");
            return Ok(());
        }
    }
    fail(Kind::SignedOut, "nobody approved the code in time")
}

async fn auth(t: &mut Tool, c: Auth) -> Result<()> {
    match c {
        Auth::Login { github_oidc: true } => {
            t.api.github().await?;
            eprintln!("Signed in as this workflow");
        }
        Auth::Login { .. } => sign_in(t).await?,
        Auth::Logout => {
            if t.api.signed_in() {
                // Ending it on the server is the point; without the server at least the file goes.
                if let Err(e) = t.api.post("/auth/logout", json!({})).await {
                    eprintln!("The server did not end the session: {e}");
                }
            }
            api::save(&json!({"api_url": t.api.url}))?;
            eprintln!("Signed out");
        }
        Auth::Status => {
            if !t.api.signed_in() {
                return fail(Kind::SignedOut, "not signed in; run: veyra auth login");
            }
            match t.api.get("/me").await {
                Ok(me) => t.show(&json!({"name": me["name"], "api_url": t.api.url}), || format!("{} at {}", me["name"].as_str().unwrap_or_default(), t.api.url)),
                // A pipeline has no person behind it.
                Err(Failure(Kind::Denied, _)) => t.show(&json!({"name": "pipeline", "api_url": t.api.url}), || format!("A pipeline at {}", t.api.url)),
                Err(e) => return Err(e),
            }
        }
    }
    Ok(())
}

async fn cluster(t: &mut Tool, c: Cluster) -> Result<()> {
    let o = t.organization().await?;
    match c {
        Cluster::List => {
            let all = t.api.get(&format!("/clusters?organization_id={}", id(&o))).await?;
            t.show(&all, || table(&all, &["name", "status", "region", "preview_domain", "id"]));
        }
        Cluster::Register { name, region, registry, domain } => {
            let all = t.api.get(&format!("/registries?organization_id={}", id(&o))).await?;
            let Some(r) = all.as_array().into_iter().flatten().find(|r| r["role_arn"] == *registry).cloned() else {
                return fail(Kind::Denied, format!("no ECR role {registry} is connected"));
            };
            let made = t.api.post("/clusters/register", json!({"organization_id": id(&o), "name": name, "region": region, "registry_id": id(&r), "preview_domain": domain})).await?;
            t.show(&made, || format!("Cluster {}\nToken   {}\nThe token is shown once. Give it to the agent, then run its verification.", id(&made["cluster"]), made["enrollment_token"].as_str().unwrap_or("shown at the first registration")));
        }
    }
    Ok(())
}

fn findings(found: &Value) -> String {
    let lines: String = found.as_array().into_iter().flatten().map(|f| format!("{} {}: {}\n", f["severity"].as_str().unwrap_or_default(), f["path"].as_str().unwrap_or_default(), f["message"].as_str().unwrap_or_default())).collect();
    if lines.is_empty() { "Everything checks out".into() } else { lines }
}

async fn blueprint(t: &mut Tool, c: Blueprint) -> Result<()> {
    match c {
        Blueprint::List => {
            let p = t.the_project().await?;
            let all = t.api.get(&format!("/projects/{}/blueprints", id(&p))).await?;
            t.show(&all, || table(&all, &["slug", "name", "latest_version"]));
        }
        Blueprint::Create { name, slug, file } => {
            let spec = read(&file)?;
            let p = t.the_project().await?;
            let apps = t.api.get(&format!("/projects/{}/applications", id(&p))).await?;
            let wanted = t.api.application.clone();
            let fitting: Vec<&Value> = apps.as_array().into_iter().flatten().filter(|a| wanted.as_ref().is_none_or(|w| a["slug"] == **w)).collect();
            let [app] = fitting[..] else { return usage("name the application it belongs to with --application") };
            let made = t.api.post(&format!("/projects/{}/blueprints", id(&p)), json!({"name": name, "slug": slug, "application_id": id(app), "spec": spec})).await?;
            t.show(&made, || format!("Draft {slug} created. Publish it with: veyra blueprint publish {slug}"));
        }
        Blueprint::Validate { slug, file } => {
            let spec = file.as_deref().map(read).transpose()?;
            let b = t.the_blueprint(&slug).await?;
            let found = t.api.post(&format!("/blueprints/{}/validate", id(&b)), json!({"spec": spec})).await?;
            t.show(&found, || findings(&found));
            if found.as_array().into_iter().flatten().any(|f| f["severity"] == "error") {
                return fail(Kind::Usage, "the definition has errors");
            }
        }
        Blueprint::Publish { slug, file, note } => {
            let spec = file.as_deref().map(read).transpose()?;
            let mut b = t.the_blueprint(&slug).await?;
            if let Some(spec) = spec {
                let path = format!("/blueprints/{}/draft", id(&b));
                b = t.api.send(Method::PUT, &path, Some(json!({"draft_revision": b["draft_revision"], "spec": spec}))).await?;
            }
            let done = t.api.post(&format!("/blueprints/{}/publish", id(&b)), json!({"draft_revision": b["draft_revision"], "note": note})).await?;
            t.show(&done, || format!("Version {}{}", done["version"], if done["created"] == true { " published" } else { " already has this content" }));
        }
    }
    Ok(())
}

async fn environment(t: &mut Tool, c: Environment) -> Result<()> {
    match c {
        Environment::List => {
            let p = t.the_project().await?;
            let all = t.api.get(&format!("/environments?organization_id={}", p["organization_id"].as_str().unwrap_or_default())).await?;
            let own: Value = all.as_array().into_iter().flatten().filter(|e| e["project_id"] == p["id"]).cloned().collect();
            t.show(&own, || table(&own, &["name", "status", "source_branch", "expires_at", "preview_url"]));
        }
        Environment::Clone { name, branch, deploy, new, waiting } => {
            let p = t.the_project().await?;
            let path = format!("/projects/{}/blueprints", id(&p));
            let b = match &new.blueprint {
                Some(slug) => t.named(&path, slug, "blueprint").await?,
                None => {
                    let all = t.api.get(&path).await?;
                    let default = all.as_array().into_iter().flatten().find(|b| b["id"] == p["default_blueprint_id"]).cloned();
                    default.ok_or(Failure(Kind::Usage, "the project has no default blueprint; set --blueprint".into()))?
                }
            };
            let made = t.api.post(&format!("/blueprints/{}/clone", id(&b)), with(json!({
                "name": name, "branch": branch, "commit_sha": new.commit, "ttl": new.ttl, "domain": new.domain, "deploy": deploy || waiting.wait,
            }), changes(&new.changes)?)).await?;
            let e = t.status(&t.selector(&Which { id: Some(id(&made).into()), name: None, pr: None, branch: None })?).await?;
            t.finish(e, "ready", &waiting).await?;
        }
        Environment::Deploy { name, pr, branch, image_digest, redeploy, new, waiting } => {
            let changed = changes(&new.changes)?;
            let e = if redeploy {
                if [name.is_some(), pr.is_some(), branch.is_some()].iter().filter(|g| **g).count() != 1 {
                    return usage("--redeploy needs one of --name, --pr and --branch");
                }
                let body = t.selector(&Which { id: None, name, pr, branch })?;
                t.api.post("/ci/environments/redeploy", with(body, changed)).await?
            } else {
                let source = match (name, pr, branch) {
                    (Some(_), Some(_), _) => return usage("give --name or --pr, not both"),
                    (Some(n), None, b) => json!({"type": "manual", "name": n, "branch": b.unwrap_or_default()}),
                    (None, Some(n), Some(b)) => json!({"type": "pull_request", "pull_request_number": n, "branch": b}),
                    (None, Some(_), None) => return usage("--pr also needs --branch, the pull request's own"),
                    (None, None, Some(b)) => json!({"type": "branch", "branch": b}),
                    (None, None, None) => return usage("give --pr, --branch or --name"),
                };
                let mut body = with(json!({
                    "project": t.api.project()?, "application": t.api.application, "organization": t.api.organization, "source": source, "ttl": new.ttl,
                    "image_digest": image_digest, "blueprint": new.blueprint, "domain": new.domain,
                }), changed);
                body["source"]["commit_sha"] = new.commit.into();
                t.api.post("/ci/environments/deploy", body).await?
            };
            t.finish(e, "ready", &waiting).await?;
        }
        Environment::Status { which } => {
            let e = t.status(&t.selector(&which)?).await?;
            t.describe(&e);
        }
        Environment::Wait { which, timeout } => {
            let e = t.status(&t.selector(&which)?).await?;
            let goal = match e["status"].as_str() {
                Some("stopping" | "stopped") => "stopped",
                Some("expired" | "deleting" | "deleted") => "deleted",
                _ => "ready",
            };
            t.finish(e, goal, &Waiting { wait: true, timeout }).await?;
        }
        Environment::Start { which, waiting } => {
            let body = t.selector(&which)?;
            let e = t.api.post("/ci/environments/start", body).await?;
            t.finish(e, "ready", &waiting).await?;
        }
        Environment::Retry { which, changes: c, waiting } => {
            let mut body = with(t.selector(&which)?, changes(&c)?);
            body["retry"] = true.into();
            let e = t.api.post("/ci/environments/redeploy", body).await?;
            t.finish(e, "ready", &waiting).await?;
        }
        Environment::Cancel { which, force } => {
            let mut body = t.selector(&which)?;
            body["force"] = force.into();
            let e = t.api.post("/ci/environments/cancel", body).await?;
            t.describe(&e);
        }
        Environment::Stop { which, waiting } => {
            let body = t.selector(&which)?;
            let e = t.api.post("/ci/environments/stop", body).await?;
            t.finish(e, "stopped", &waiting).await?;
        }
        Environment::Delete { which, yes, waiting } => {
            if !yes {
                if !std::io::stdin().is_terminal() {
                    return usage("add --yes to delete without being asked");
                }
                eprint!("Delete the environment and its data? [y/N] ");
                let mut answer = String::new();
                let _ = std::io::stdin().read_line(&mut answer);
                if !matches!(answer.trim(), "y" | "Y" | "yes") {
                    return fail(Kind::Conflict, "nothing was deleted");
                }
            }
            let body = t.selector(&which)?;
            let gone = t.api.post("/ci/environments/cleanup", body).await?;
            if let (true, Some(id)) = (waiting.wait, gone["id"].as_str()) {
                let id = id.to_owned();
                t.settle(&id, None, "deleted", waiting.timeout).await?;
                t.show(&json!({"id": id, "status": "deleted"}), || "Deleted".into());
            } else {
                t.show(&gone, || if gone["id"].is_null() { "Nothing to delete" } else { "Deleting" }.into());
            }
        }
        Environment::ExtendTtl { which, ttl } => {
            let mut body = t.selector(&which)?;
            body["ttl"] = ttl.into();
            let e = t.api.post("/ci/environments/extend", body).await?;
            t.describe(&e);
        }
    }
    Ok(())
}

async fn job(t: &mut Tool, c: Job) -> Result<()> {
    let Job::Run { job, which, waiting } = c;
    let mut body = t.selector(&which)?;
    body["job"] = job.as_str().into();
    let e = t.status(&t.selector(&which)?).await?;
    let path = format!("/environments/{}/jobs", id(&e));
    let last = |all: Value| all.as_array().into_iter().flatten().find(|r| r["job"] == job).cloned().unwrap_or_default();
    let before = last(t.api.get(&path).await?)["started_at"].clone();
    t.api.post("/ci/environments/run-job", body).await?;
    if !waiting.wait {
        t.show(&json!({"job": job, "status": "running"}), || format!("{job} is on its way"));
        return Ok(());
    }
    let started = Instant::now();
    loop {
        let run = last(t.api.get(&path).await?);
        let text = |k: &str| run[k].as_str().unwrap_or_default();
        if run["started_at"] != before {
            match text("status") {
                "succeeded" => {
                    t.show(&run, || format!("{job} succeeded"));
                    return Ok(());
                }
                "failed" => return fail(Kind::Failed, format!("{job}: {}", text("message"))),
                _ => {}
            }
        }
        if started.elapsed() > waiting.timeout {
            return fail(Kind::TimedOut, format!("{job} still runs after {} seconds; it goes on without this command", waiting.timeout.as_secs()));
        }
        sleep(Duration::from_secs(2)).await;
    }
}

async fn service(t: &mut Tool, c: Service) -> Result<()> {
    match c {
        Service::List { which } => {
            let e = t.status(&t.selector(&which)?).await?;
            let all = t.api.get(&format!("/environments/{}/services", id(&e))).await?;
            t.show(&all, || {
                all.as_object().into_iter().flatten().map(|(n, s)| format!("{n:<24} {}\n", s.as_str().map_or_else(|| format!("failed: {}", s["failed"].as_str().unwrap_or_default()), str::to_owned))).collect()
            });
        }
        Service::Logs { service, which, follow } => {
            let e = t.status(&t.selector(&which)?).await?;
            let path = format!("/environments/{}/logs{}", id(&e), service.map(|s| format!("?service={}", encode(&s))).unwrap_or_default());
            // shortcut: follows by asking for the last 1000 lines again, so a pod that writes more than that between two looks loses some; stream them when that hurts.
            let mut seen: std::collections::HashMap<String, Vec<String>> = Default::default();
            loop {
                let pods = t.api.get(&path).await?;
                if !follow {
                    t.show(&pods, || pods.as_array().into_iter().flatten().map(|p| format!("==> {}\n{}\n", p["pod"].as_str().unwrap_or_default(), p["log"].as_str().unwrap_or_default().trim_end())).collect());
                    return Ok(());
                }
                for p in pods.as_array().into_iter().flatten() {
                    let pod = p["pod"].as_str().unwrap_or_default();
                    let now: Vec<String> = p["log"].as_str().unwrap_or_default().lines().map(str::to_owned).collect();
                    for l in fresh(seen.get(pod).map_or(&[], Vec::as_slice), &now) {
                        let _ = writeln!(std::io::stdout(), "{pod} {l}");
                    }
                    seen.insert(pod.into(), now);
                }
                sleep(Duration::from_secs(3)).await;
            }
        }
        Service::UpdateImage { image, which, waiting } => {
            let mut body = t.selector(&which)?;
            body["images"] = changes(&Changes { images: vec![image], ..Default::default() })?.remove("images").unwrap_or_default();
            let e = t.api.post("/ci/environments/redeploy", body).await?;
            t.finish(e, "ready", &waiting).await?;
        }
    }
    Ok(())
}

async fn skill(t: &mut Tool, c: Skill) -> Result<()> {
    let organization = t.home().await?;
    let preset = |v: &Value| match v["preset"]["name"].as_str() {
        Some(name) => format!("The preset '{name}' (revision {}) of your organization applies.", v["preset"]["revision"]),
        None => "Your organization has not changed the skills.".into(),
    };
    match c {
        Skill::List => {
            let all = t.api.get(&format!("/organizations/{organization}/skills")).await?;
            t.show(&all, || format!("{}\n\n{}", preset(&all), table(&all["skills"], &["name", "description"])));
        }
        Skill::Show { name } => {
            let s = t.api.get(&format!("/organizations/{organization}/skills/{}?load=true", encode(&name))).await?;
            t.show(&s, || format!("> {}\n\n{}", preset(&s), s["content"].as_str().unwrap_or_default()));
        }
    }
    Ok(())
}

async fn ask(t: &mut Tool, path: &str, method: Option<Method>, data: Option<String>) -> Result<()> {
    let text = match data {
        Some(d) if d == "-" => Some(std::io::read_to_string(std::io::stdin()).map_err(|e| Failure(Kind::Usage, e.to_string()))?),
        Some(d) => Some(match d.strip_prefix('@') {
            Some(file) => std::fs::read_to_string(file).map_err(|e| Failure(Kind::Usage, format!("{file}: {e}")))?,
            None => d,
        }),
        None => None,
    };
    let body = text.map(|t| serde_json::from_str::<Value>(&t)).transpose().map_err(|e| Failure(Kind::Usage, format!("--data is no JSON: {e}")))?;
    let path = path.strip_prefix("/api/v1").unwrap_or(path);
    if !path.starts_with('/') {
        return usage("a path begins with /, such as /organizations");
    }
    let method = method.unwrap_or(if body.is_some() { Method::POST } else { Method::GET });
    // Many endpoints that change something take a body, though it may be empty.
    let body = body.or_else(|| (method == Method::POST).then(|| json!({})));
    let answer = t.api.send(method, path, body).await?;
    t.show(&answer, || match &answer {
        Value::String(s) => s.clone(),
        v => serde_json::to_string_pretty(v).unwrap_or_default(),
    });
    Ok(())
}

/// Lines of `now` that were not there before: what follows the longest end of `before` that `now` starts with.
fn fresh<'a>(before: &[String], now: &'a [String]) -> &'a [String] {
    let overlap = (0..=before.len()).find(|i| now.starts_with(&before[*i..])).map_or(0, |i| before.len() - i);
    &now[overlap..]
}

async fn run(cli: Cli) -> Result<()> {
    let api = Api::new(cli.api_url, cli.idempotency_key, cli.project, cli.application, cli.organization)?;
    let mut t = Tool { api, output: cli.output };
    match cli.command {
        Command::Auth(c) => auth(&mut t, c).await,
        Command::Project(List::List) => {
            let mut all = Vec::new();
            for o in t.organizations().await? {
                all.extend(t.api.get(&format!("/projects?organization_id={}", id(&o))).await?.as_array().cloned().unwrap_or_default());
            }
            let all = Value::from(all);
            t.show(&all, || table(&all, &["slug", "name"]));
            Ok(())
        }
        Command::Cluster(c) => cluster(&mut t, c).await,
        Command::Blueprint(c) => blueprint(&mut t, c).await,
        Command::Environment(c) => environment(&mut t, c).await,
        Command::Service(c) => service(&mut t, c).await,
        Command::Job(c) => job(&mut t, c).await,
        Command::Skill(c) => skill(&mut t, c).await,
        Command::Api { path, method, data } => ask(&mut t, &path, method, data).await,
    }
}

#[tokio::main]
async fn main() -> ExitCode {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    match run(Cli::parse()).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("Error: {e}");
            ExitCode::from(e.0 as u8)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn arguments_are_consistent() {
        Cli::command().debug_assert();
    }

    #[test]
    fn changes_become_what_the_api_takes() {
        let own = |v: &[&str]| v.iter().map(|s| s.to_string()).collect();
        let c = |images: &[&str], variables: &[&str], aliases: &[&str]| {
            changes(&Changes { images: own(images), variables: own(variables), aliases: own(aliases), ..Default::default() })
        };
        let made = c(&["web=v1", "api@sha256:ab"], &["A=b=c", "web:X="], &["H=services.db.host"]).unwrap();
        assert_eq!(made["images"], json!({"web": {"tag": "v1"}, "api": {"digest": "sha256:ab"}}));
        assert_eq!(made["variables"], json!([
            {"service": "", "key": "A", "value": "b=c"}, {"service": "web", "key": "X", "value": ""}, {"service": "", "key": "H", "value": "${{ services.db.host }}"}]));
        assert!(c(&["web"], &[], &[]).is_err() && c(&["web="], &[], &[]).is_err() && c(&[], &["A"], &[]).is_err());

        let p = |given: &[&str]| changes(&Changes { parameters: own(given), ..Default::default() });
        assert_eq!(p(&["LEVEL=debug", "URL=a=b"]).unwrap()["parameters"], json!({"LEVEL": "debug", "URL": "a=b"}));
        assert!(p(&["LEVEL"]).is_err() && p(&["=x"]).is_err());
        assert_eq!(with(json!({"name": "a"}), p(&[]).unwrap()), json!({"name": "a", "images": {}, "variables": []}));

        let sized = |replicas: &[&str], cpu: &[&str], memory: &[&str]| changes(&Changes { replicas: own(replicas), cpu: own(cpu), memory: own(memory), ..Default::default() });
        assert_eq!(sized(&["web=2"], &["web=250m/1"], &["web=1Gi", "db=512Mi/2Gi"]).unwrap()["sizes"], json!({
            "web": {"replicas": 2, "resources": {"requests": {"cpu": "250m", "memory": "1Gi"}, "limits": {"cpu": "1", "memory": "1Gi"}}},
            "db": {"resources": {"requests": {"memory": "512Mi"}, "limits": {"memory": "2Gi"}}},
        }));
        assert!(sized(&["web=two"], &[], &[]).is_err() && sized(&[], &["web"], &[]).is_err() && sized(&[], &[], &["=1Gi"]).is_err());
    }

    #[test]
    fn following_prints_each_line_once() {
        let l = |s: &str| s.chars().map(|c| c.to_string()).collect::<Vec<_>>();
        for (before, now, wanted) in [("", "ab", "ab"), ("ab", "abc", "c"), ("abc", "bcd", "d"), ("ab", "ab", ""), ("ab", "xy", "xy"), ("aa", "aaa", "a")] {
            assert_eq!(fresh(&l(before), &l(now)).concat(), wanted, "{before} then {now}");
        }
    }
}
