//! What a blueprint describes: services, their order and their variables.
//! Knows nothing of databases or clusters, so the API, workers and the agent can share it.
use crate::{
    naming::is_slug,
    policy::{Cpu, Memory, Quota, Ttl},
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use utoipa::ToSchema;

const MAX_SERVICES: usize = 20;
const MAX_PARAMETERS: usize = 30;
const MAX_CHOICES: usize = 50;
/// Longest value a parameter or variable may be given.
pub const MAX_VALUE: usize = 32 * 1024;
/// Leaves room in a DNS label for what Kubernetes appends to Job and Pod names.
const MAX_NAME: usize = 30;
/// As many as the agent's chart lets a namespace have, those of databases included.
const MAX_VOLUMES: usize = 4;
const MAX_FILES: usize = 10;
const MAX_PORTS: usize = 10;
/// The Gateway API allows 16 rules, one of which is for everything else.
const MAX_ROUTES: usize = 15;
/// All files of an environment share one Secret, which Kubernetes limits to 1 MiB with everything else in it.
const MAX_FILES_TOTAL: usize = 256 * 1024;
const DOMAIN_VARIABLES: &[&str] =
    &["pr_number", "branch_slug", "environment_name", "project_name", "service_name", "blueprint_name"];

/// Seconds, written as `5s` or `10m`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, ToSchema)]
#[serde(try_from = "String", into = "String")]
#[schema(value_type = String, example = "10s")]
pub struct Seconds(pub u32);

impl TryFrom<String> for Seconds {
    type Error = String;
    fn try_from(s: String) -> Result<Self, String> {
        let parsed = match s.strip_suffix('m') {
            Some(n) => n.parse::<u32>().ok().and_then(|n| n.checked_mul(60)),
            None => s.strip_suffix('s').and_then(|n| n.parse().ok()),
        };
        parsed.filter(|n| *n <= 86_400).map(Self).ok_or(format!("invalid duration '{s}', expected for example 5s or 10m"))
    }
}
impl From<Seconds> for String {
    fn from(s: Seconds) -> Self {
        if s.0 > 0 && s.0.is_multiple_of(60) { format!("{}m", s.0 / 60) } else { format!("{}s", s.0) }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Spec {
    pub services: Vec<Service>,
    /// Run one after the other. A final verification stage is implied.
    pub stages: Vec<Stage>,
    pub domain: Domain,
    pub lifecycle: Lifecycle,
    /// What is asked when an environment is made, used in variables as `${{ parameters.NAME }}`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub parameters: Vec<Parameter>,
}

/// A value chosen for each environment. In an environment's own spec, `default` holds what was chosen.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Parameter {
    /// Letters, digits and underscores, such as `LOG_LEVEL`.
    pub name: String,
    /// Shown next to the field.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Without one, a value must be given for every new environment.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default: Option<String>,
    /// The only values allowed, if any.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub choices: Vec<String>,
    /// Stored encrypted and never shown. Has no default and no choices.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub secret: bool,
}

impl Parameter {
    /// Why `value` cannot be this parameter's, if it cannot.
    pub fn refuses(&self, value: &str) -> Option<String> {
        if value.len() > MAX_VALUE {
            return Some(format!("the value of parameter {} is too long", self.name));
        }
        (!self.choices.is_empty() && !self.choices.iter().any(|c| c == value))
            .then(|| format!("parameter {} is one of {}", self.name, self.choices.join(", ")))
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Stage {
    pub name: String,
    #[serde(default)]
    pub services: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Lifecycle {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_ttl: Option<Ttl>,
}

/// Templates for the one label in front of the cluster's domain.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Domain {
    #[schema(example = "pr-{{pr_number}}-{{project_name}}")]
    pub pull_request: String,
    pub branch: String,
    pub named: String,
}
impl Default for Domain {
    fn default() -> Self {
        Self {
            pull_request: "pr-{{pr_number}}-{{project_name}}".into(),
            branch: "{{branch_slug}}-{{project_name}}".into(),
            named: "{{environment_name}}-{{project_name}}".into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
#[allow(clippy::large_enum_variant)] // a handful per blueprint
pub enum Service {
    Container(Container),
    Database(Database),
    Job(Job),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Container {
    pub name: String,
    pub image: Image,
    pub port: u16,
    /// Others it listens on, open to the rest of the environment.
    #[serde(default)]
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub ports: Vec<u16>,
    #[serde(default = "one")]
    pub replicas: u32,
    #[serde(default)]
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub command: Vec<String>,
    #[serde(default)]
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_as_user: Option<i64>,
    #[serde(default)]
    pub exposure: Exposure,
    /// Paths of its public address that lead elsewhere.
    #[serde(default)]
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub routes: Vec<Route>,
    #[serde(default)]
    #[serde(skip_serializing_if = "unset")]
    pub health: Health,
    #[serde(default)]
    #[serde(skip_serializing_if = "unset")]
    pub resources: Resources,
    /// Which nodes it runs on, by a name that the cluster's agent knows.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub placement: Option<String>,
    #[serde(default)]
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub variables: Vec<Variable>,
    #[serde(default)]
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<File>,
    /// Kept while the environment exists. Allows one replica only.
    #[serde(default)]
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub volumes: Vec<Volume>,
    #[serde(default)]
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub depends_on: Vec<String>,
    /// When false, its failure is only a warning.
    #[serde(default = "yes")]
    pub required: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Database {
    pub name: String,
    pub engine: Engine,
    pub version: String,
    pub storage: Storage,
    #[serde(default)]
    #[serde(skip_serializing_if = "unset")]
    pub resources: Resources,
    /// Which nodes it runs on, by a name that the cluster's agent knows.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub placement: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Job {
    pub name: String,
    pub image: Image,
    #[serde(default)]
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub command: Vec<String>,
    #[serde(default)]
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_as_user: Option<i64>,
    #[serde(default)]
    pub hooks: Vec<Hook>,
    /// Instead of hooks: minute, hour, day, month and weekday in UTC, as cron has them.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(example = "0 3 * * *")]
    pub schedule: Option<String>,
    /// Not run again in an environment where it ended well, such as one that fills a database.
    #[serde(default)]
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub once: bool,
    /// Database that no two jobs may change at the same time.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exclusive: Option<String>,
    #[serde(default = "ten_minutes")]
    pub timeout: Seconds,
    #[serde(default)]
    pub retries: u32,
    #[serde(default)]
    pub on_failure: OnFailure,
    #[serde(default)]
    #[serde(skip_serializing_if = "unset")]
    pub resources: Resources,
    /// Which nodes it runs on, by a name that the cluster's agent knows.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub placement: Option<String>,
    #[serde(default)]
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub variables: Vec<Variable>,
    #[serde(default)]
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<File>,
    #[serde(default)]
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub depends_on: Vec<String>,
}

/// Everything under a path, which the service gets to see unchanged.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Route {
    #[schema(example = "/api")]
    pub path: String,
    pub service: String,
    /// The service's main port without it.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
}

/// A text file put into the container, read-only.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct File {
    #[schema(example = "/etc/app/config.yaml")]
    pub path: String,
    /// `${{ services.db.host }}` is replaced, as in a variable.
    pub content: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Volume {
    pub name: String,
    #[schema(example = "/app/uploads")]
    pub path: String,
    pub size: Memory,
    /// The cluster's default without it.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub class: Option<String>,
}

/// What was left out stays out when a spec is written back.
fn unset<T: Default + PartialEq>(v: &T) -> bool {
    *v == T::default()
}
fn one() -> u32 {
    1
}
fn yes() -> bool {
    true
}
fn ten_minutes() -> Seconds {
    Seconds(600)
}

/// Either `from` another service, or a repository of the cluster's registry with a tag or digest.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Image {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repository: Option<String>,
    /// Defaults to the commit being deployed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub digest: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Exposure {
    /// Reached through the gateway.
    Public,
    #[default]
    Internal,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Engine {
    Postgresql,
    Redis,
}

impl Engine {
    pub fn label(self) -> &'static str {
        match self {
            Self::Postgresql => "PostgreSQL",
            Self::Redis => "Redis",
        }
    }
    // shortcut: one list for every installation, move it to the cluster's settings when two clusters differ.
    pub fn versions(self) -> &'static [&'static str] {
        match self {
            Self::Postgresql => &["14", "15", "16", "17"],
            Self::Redis => &["7", "8"],
        }
    }
    pub fn port(self) -> u16 {
        match self {
            Self::Postgresql => 5432,
            Self::Redis => 6379,
        }
    }
    /// What the mirror of its official image is called in the cluster's registry, tagged with the version.
    // shortcut: always these names; make them a cluster setting when a team names a mirror otherwise.
    pub fn repository(self) -> &'static str {
        match self {
            Self::Postgresql => "postgres",
            Self::Redis => "redis",
        }
    }
    /// The variable its password is given in, and kept under.
    pub fn password_key(self) -> &'static str {
        match self {
            Self::Postgresql => "POSTGRES_PASSWORD",
            Self::Redis => "REDIS_PASSWORD",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Storage {
    pub size: Memory,
    /// The cluster's default without it.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub class: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Hook {
    BeforeDeploy,
    AfterDeploy,
    BeforeStart,
    BeforeDelete,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum OnFailure {
    #[default]
    Stop,
    Continue,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Resources {
    #[serde(skip_serializing_if = "unset")]
    pub requests: Amounts,
    #[serde(skip_serializing_if = "unset")]
    pub limits: Amounts,
}

impl Resources {
    /// Takes every amount that `other` sets, and keeps the rest.
    pub fn overlay(&mut self, other: &Resources) {
        for (mine, theirs) in [(&mut self.requests, &other.requests), (&mut self.limits, &other.limits)] {
            mine.cpu = theirs.cpu.or(mine.cpu);
            mine.memory = theirs.memory.or(mine.memory);
        }
    }
}
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Amounts {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cpu: Option<Cpu>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memory: Option<Memory>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Health {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub startup: Option<Probe>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub readiness: Option<Probe>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub liveness: Option<Probe>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub verify: Option<Verify>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Probe {
    #[serde(rename = "type")]
    pub kind: ProbeKind,
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// The container's port without it.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub initial_delay: Option<Seconds>,
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub interval: Option<Seconds>,
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timeout: Option<Seconds>,
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failure_threshold: Option<u32>,
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub success_threshold: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProbeKind {
    Http,
    Https,
    Tcp,
}

/// Checked once after the rollout. Kubernetes probes accept any 2xx or 3xx and cannot be told otherwise.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Verify {
    pub path: String,
    #[serde(default)]
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub expected_status: Vec<u16>,
}

/// Exactly one of `value`, `alias`, `secret_ref` and `generated`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Variable {
    pub key: String,
    /// Plain text, in which `${{ services.db.host }}` is replaced.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    /// Short for a value that is one reference.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alias: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub secret_ref: Option<SecretRef>,
    /// Length of a random secret made once per environment.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub generated: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct SecretRef {
    pub connection: String,
    pub name: String,
}

impl Service {
    pub fn name(&self) -> &str {
        match self {
            Self::Container(c) => &c.name,
            Self::Database(d) => &d.name,
            Self::Job(j) => &j.name,
        }
    }
    pub fn depends_on(&self) -> &[String] {
        match self {
            Self::Container(c) => &c.depends_on,
            Self::Database(_) => &[],
            Self::Job(j) => &j.depends_on,
        }
    }
    pub fn variables(&self) -> &[Variable] {
        match self {
            Self::Container(c) => &c.variables,
            Self::Database(_) => &[],
            Self::Job(j) => &j.variables,
        }
    }
    pub fn files(&self) -> &[File] {
        match self {
            Self::Container(c) => &c.files,
            Self::Database(_) => &[],
            Self::Job(j) => &j.files,
        }
    }
    pub fn files_mut(&mut self) -> &mut [File] {
        match self {
            Self::Container(c) => &mut c.files,
            Self::Database(_) => &mut [],
            Self::Job(j) => &mut j.files,
        }
    }
    pub fn placement(&self) -> Option<&str> {
        match self {
            Self::Container(c) => c.placement.as_deref(),
            Self::Database(d) => d.placement.as_deref(),
            Self::Job(j) => j.placement.as_deref(),
        }
    }
    /// Services that its variables name. An agent does not get to see what files name.
    pub fn mentions(&self) -> BTreeSet<String> {
        self.variables().iter().filter_map(|v| v.parts().ok()).flatten().filter_map(|p| match p {
            Part::Reference(p) if p.len() == 3 && p[0] == "services" => p.into_iter().nth(1),
            _ => None,
        }).collect()
    }
    pub fn volumes(&self) -> &[Volume] {
        match self {
            Self::Container(c) => &c.volumes,
            _ => &[],
        }
    }
    pub fn resources_mut(&mut self) -> &mut Resources {
        match self {
            Self::Container(c) => &mut c.resources,
            Self::Database(d) => &mut d.resources,
            Self::Job(j) => &mut j.resources,
        }
    }
    fn resources(&self) -> &Resources {
        match self {
            Self::Container(c) => &c.resources,
            Self::Database(d) => &d.resources,
            Self::Job(j) => &j.resources,
        }
    }
    /// Whether a deployment runs it in one of the stages. Jobs for other hooks run on their own.
    pub fn staged(&self) -> bool {
        !matches!(self, Self::Job(j) if !j.hooks.contains(&Hook::BeforeDeploy))
    }
    fn attributes(&self) -> &'static [&'static str] {
        match self {
            Self::Container(c) if c.exposure == Exposure::Public => &["host", "port", "internal_url", "public_url"],
            Self::Container(_) => &["host", "port", "internal_url"],
            Self::Database(Database { engine: Engine::Postgresql, .. }) => &["host", "port", "database", "username", "password", "connection_url"],
            Self::Database(Database { engine: Engine::Redis, .. }) => &["host", "port", "password", "connection_url"],
            Self::Job(_) => &[],
        }
    }
}

/// A piece of a value: text to keep, or the dotted path of a reference to replace.
#[derive(Debug, PartialEq, Eq)]
pub enum Part {
    Text(String),
    Reference(Vec<String>),
}

fn path(text: &str) -> Result<Vec<String>, String> {
    let parts: Vec<String> = text.trim().split('.').map(str::to_owned).collect();
    let plain = |p: &String| !p.is_empty() && p.bytes().all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b));
    if parts.len() > 1 && parts.iter().all(plain) { Ok(parts) } else { Err(format!("'{}' is not a reference", text.trim())) }
}

/// Splits a value at its `${{ ... }}`. `$${{` stands for a literal `${{`.
pub fn parse(mut text: &str) -> Result<Vec<Part>, String> {
    let (mut parts, mut plain) = (Vec::new(), String::new());
    while let Some(at) = text.find("${{") {
        if text[..at].ends_with('$') {
            plain.push_str(&text[..at - 1]);
            plain.push_str("${{");
            text = &text[at + 3..];
            continue;
        }
        plain.push_str(&text[..at]);
        let (inside, rest) = text[at + 3..].split_once("}}").ok_or("a '${{' is never closed")?;
        if !plain.is_empty() {
            parts.push(Part::Text(std::mem::take(&mut plain)));
        }
        parts.push(Part::Reference(path(inside)?));
        text = rest;
    }
    plain.push_str(text);
    if !plain.is_empty() {
        parts.push(Part::Text(plain));
    }
    Ok(parts)
}

impl Variable {
    pub fn parts(&self) -> Result<Vec<Part>, String> {
        match (&self.alias, &self.value) {
            (Some(a), _) => Ok(vec![Part::Reference(path(a)?)]),
            (_, Some(v)) => parse(v),
            _ => Ok(Vec::new()),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    /// Blocks publishing.
    Error,
    Warning,
}

#[derive(Clone, Debug, PartialEq, Serialize, ToSchema)]
pub struct Finding {
    pub severity: Severity,
    /// Where, such as `services.web.depends_on`.
    pub path: String,
    pub message: String,
}

/// The first cycle in a graph, as `a, b, a`.
fn cycle<'a>(edges: &BTreeMap<&'a str, Vec<&'a str>>) -> Option<Vec<&'a str>> {
    fn visit<'a>(at: &'a str, edges: &BTreeMap<&'a str, Vec<&'a str>>, trail: &mut Vec<&'a str>, done: &mut BTreeSet<&'a str>) -> bool {
        if let Some(start) = trail.iter().position(|n| *n == at) {
            trail.drain(..start);
            trail.push(at);
            return true;
        }
        if done.contains(at) {
            return false;
        }
        trail.push(at);
        if edges.get(at).into_iter().flatten().any(|next| visit(next, edges, trail, done)) {
            return true;
        }
        trail.pop();
        done.insert(at);
        false
    }
    let (mut trail, mut done) = (Vec::new(), BTreeSet::new());
    edges.keys().any(|n| visit(n, edges, &mut trail, &mut done)).then_some(trail)
}

fn plain(s: &str, extra: &[u8]) -> bool {
    !s.is_empty() && s.len() <= 200 && s.bytes().all(|b| b.is_ascii_alphanumeric() || extra.contains(&b))
}

struct Report(Vec<Finding>);
impl Report {
    fn error(&mut self, path: impl Into<String>, message: impl Into<String>) {
        self.0.push(Finding { severity: Severity::Error, path: path.into(), message: message.into() });
    }
    fn warn(&mut self, path: impl Into<String>, message: impl Into<String>) {
        self.0.push(Finding { severity: Severity::Warning, path: path.into(), message: message.into() });
    }
}

impl Spec {
    pub fn service(&self, name: &str) -> Option<&Service> {
        self.services.iter().find(|s| s.name() == name)
    }

    pub fn databases(&self) -> impl Iterator<Item = &Database> {
        self.services.iter().filter_map(|s| match s {
            Service::Database(d) => Some(d),
            _ => None,
        })
    }

    pub fn parameter(&self, name: &str) -> Option<&Parameter> {
        self.parameters.iter().find(|p| p.name == name)
    }

    /// For an agent, which is given every value already resolved: without the parameters, which
    /// agents of older versions do not know, and with no expression that names one.
    pub fn forget_parameters(&mut self) {
        if self.parameters.is_empty() {
            return;
        }
        self.parameters.clear();
        for s in &mut self.services {
            let variables = match s {
                Service::Container(c) => &mut c.variables,
                Service::Job(j) => &mut j.variables,
                Service::Database(_) => continue,
            };
            for v in variables.iter_mut() {
                let names_one = v.parts().unwrap_or_default().iter().any(|p| matches!(p, Part::Reference(p) if p.first().is_some_and(|f| f == "parameters")));
                if names_one {
                    *v = Variable { key: std::mem::take(&mut v.key), value: Some(String::new()), ..Default::default() };
                }
            }
        }
    }

    /// Everything wrong with the spec on its own, errors first. Limits of a cluster are checked when one is known.
    pub fn check(&self) -> Vec<Finding> {
        let mut r = Report(Vec::new());
        if self.services.is_empty() {
            r.error("services", "add at least one service");
        }
        if self.services.len() > MAX_SERVICES {
            r.error("services", format!("at most {MAX_SERVICES} services fit in one environment"));
        }
        let mut names = BTreeSet::new();
        for s in &self.services {
            let at = format!("services.{}", s.name());
            if !is_slug(s.name()) || s.name().len() > MAX_NAME || !s.name().starts_with(|c: char| c.is_ascii_lowercase()) {
                r.error(&at, format!("a name is 1 to {MAX_NAME} lowercase letters, digits and dashes, starting with a letter"));
            }
            if !names.insert(s.name()) {
                r.error(&at, "another service has this name");
            }
            self.check_service(s, &at, &mut r);
            self.check_variables(s, &at, &mut r);
            self.check_mounts(s, &at, &mut r);
        }
        self.check_order(&mut r);
        self.check_domain(&mut r);
        self.check_parameters(&mut r);
        if self.databases().count() + self.services.iter().map(|s| s.volumes().len()).sum::<usize>() > MAX_VOLUMES {
            r.error("services", format!("an environment can hold at most {MAX_VOLUMES} databases and volumes together"));
        }
        if self.services.iter().flat_map(|s| s.files()).map(|f| f.content.len()).sum::<usize>() > MAX_FILES_TOTAL {
            r.error("services", format!("all files together have at most {} KiB", MAX_FILES_TOTAL / 1024));
        }
        if !self.services.is_empty() && self.public().next().is_none() {
            r.warn("services", "no service is public, so the environment has no preview URL");
        }
        r.0.sort_by_key(|f| f.severity);
        r.0
    }

    /// What it takes to run all containers and databases at once. `defaults` counts where nothing is set. Jobs
    /// without a schedule are left out, as they mostly run while something else does not yet.
    pub fn demand(&self, defaults: &Resources) -> Quota {
        let (mut rc, mut rm, mut lc, mut lm) = (0, 0, 0, 0);
        for s in &self.services {
            let n = match s {
                Service::Container(c) => i64::from(c.replicas),
                Service::Database(_) => 1,
                // Runs beside everything else.
                Service::Job(j) if j.schedule.is_some() => 1,
                Service::Job(_) => continue,
            };
            let (requests, limits) = (&s.resources().requests, &s.resources().limits);
            // Kubernetes takes a limit for the request too before it looks at the defaults.
            rc += n * requests.cpu.or(limits.cpu).or(defaults.requests.cpu).map_or(0, |v| v.0);
            rm += n * requests.memory.or(limits.memory).or(defaults.requests.memory).map_or(0, |v| v.0);
            lc += n * limits.cpu.or(defaults.limits.cpu).map_or(0, |v| v.0);
            lm += n * limits.memory.or(defaults.limits.memory).map_or(0, |v| v.0);
        }
        Quota { requests_cpu: Some(Cpu(rc)), requests_memory: Some(Memory(rm)), limits_cpu: Some(Cpu(lc)), limits_memory: Some(Memory(lm)), pods: None }
    }

    pub fn public(&self) -> impl Iterator<Item = &Container> {
        self.services.iter().filter_map(|s| match s {
            Service::Container(c) if c.exposure == Exposure::Public => Some(c),
            _ => None,
        })
    }

    fn check_service(&self, s: &Service, at: &str, r: &mut Report) {
        let (requests, limits) = (&s.resources().requests, &s.resources().limits);
        if matches!((requests.cpu, limits.cpu), (Some(a), Some(b)) if a > b)
            || matches!((requests.memory, limits.memory), (Some(a), Some(b)) if a > b)
        {
            r.error(format!("{at}.resources"), "a request is larger than its limit");
        }
        if s.placement().is_some_and(|p| !is_slug(p)) {
            r.error(format!("{at}.placement"), "a placement is a name of lowercase letters, digits and dashes");
        }
        match s {
            Service::Container(c) => {
                self.check_image(&c.image, at, r);
                check_user(c.run_as_user, at, r);
                if c.port == 0 {
                    r.error(format!("{at}.port"), "a port is 1 to 65535");
                }
                if c.ports.len() > MAX_PORTS || c.ports.contains(&0) || c.ports.contains(&c.port) || c.ports.iter().collect::<BTreeSet<_>>().len() != c.ports.len() {
                    r.error(format!("{at}.ports"), format!("other ports are 1 to 65535, each different from port and named once, and at most {MAX_PORTS}"));
                }
                self.check_routes(c, at, r);
                if !(1..=50).contains(&c.replicas) {
                    r.error(format!("{at}.replicas"), "replicas are 1 to 50");
                }
                for (name, probe) in [("startup", &c.health.startup), ("readiness", &c.health.readiness), ("liveness", &c.health.liveness)] {
                    if let Some(p) = probe {
                        check_probe(name, p, &format!("{at}.health.{name}"), r);
                    }
                }
                if c.health.readiness.is_none() {
                    r.warn(format!("{at}.health"), "without a readiness check, a TCP connection counts as ready");
                }
                if let Some(v) = &c.health.verify {
                    let at = format!("{at}.health.verify");
                    if c.exposure != Exposure::Public {
                        r.error(&at, "only a public service is verified over HTTP");
                    }
                    if !v.path.starts_with('/') {
                        r.error(&at, "the path must start with /");
                    }
                    if v.expected_status.iter().any(|c| !(100..600).contains(c)) {
                        r.error(&at, "a status is 100 to 599");
                    }
                }
            }
            Service::Database(d) => {
                if !d.engine.versions().contains(&d.version.as_str()) {
                    r.error(format!("{at}.version"), format!("supported {} versions are {}", d.engine.label(), d.engine.versions().join(", ")));
                }
                if d.storage.class.as_ref().is_some_and(|c| !plain(c, b"-.")) {
                    r.error(format!("{at}.storage.class"), "not a storage class name");
                }
            }
            Service::Job(j) => {
                self.check_image(&j.image, at, r);
                check_user(j.run_as_user, at, r);
                match &j.schedule {
                    None if j.hooks.is_empty() => r.error(format!("{at}.hooks"), "choose when the job runs"),
                    None => {}
                    Some(when) => {
                        if !is_schedule(when) {
                            r.error(format!("{at}.schedule"), "a schedule has five fields: minute, hour, day, month and weekday (0 to 6, from Sunday), such as '0 3 * * *'");
                        }
                        if !j.hooks.is_empty() {
                            r.error(format!("{at}.schedule"), "a job runs either on a schedule or at hooks");
                        }
                        if j.exclusive.is_some() {
                            r.error(format!("{at}.exclusive"), "a job on a schedule cannot keep others away from a database");
                        }
                    }
                }
                if j.once && !matches!(j.hooks[..], [Hook::BeforeDeploy | Hook::AfterDeploy]) {
                    r.error(format!("{at}.once"), "a job that runs once does so either before or after a deployment");
                }
                if !(1..=1800).contains(&j.timeout.0) {
                    r.error(format!("{at}.timeout"), "a timeout is 1s to 30m");
                }
                if j.retries > 10 {
                    r.error(format!("{at}.retries"), "at most 10 retries");
                }
                if let Some(db) = &j.exclusive
                    && !matches!(self.service(db), Some(Service::Database(_)))
                {
                    r.error(format!("{at}.exclusive"), format!("'{db}' is not a database here"));
                }
            }
        }
    }

    fn check_image(&self, i: &Image, at: &str, r: &mut Report) {
        let at = format!("{at}.image");
        match (&i.from, &i.repository) {
            (Some(from), None) if i.tag.is_none() && i.digest.is_none() => match self.service(from) {
                Some(Service::Container(c)) if c.image.from.is_none() => {}
                _ => r.error(at, format!("'{from}' is not a container with an image of its own")),
            },
            (None, Some(repository)) => {
                if !plain(repository, b"._-/") || repository.split('/').any(|p| p.is_empty() || p == "..") {
                    r.error(&at, "write the repository as it is named in the registry, without a host or tag");
                }
                if i.tag.is_some() && i.digest.is_some() {
                    r.error(&at, "give a tag or a digest, not both");
                }
                if let Some(tag) = &i.tag {
                    let fine = match parse(tag) {
                        Ok(parts) => parts.iter().all(|p| match p {
                            Part::Text(t) => plain(t, b"._-"),
                            Part::Reference(p) => p.join(".") == "deployment.commit_sha",
                        }),
                        Err(_) => false,
                    };
                    if !fine || tag.is_empty() {
                        r.error(&at, "a tag is plain text, and may contain ${{ deployment.commit_sha }}");
                    }
                }
                if i.digest.as_deref().is_some_and(|d| !d.strip_prefix("sha256:").is_some_and(|h| h.len() == 64 && h.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))) {
                    r.error(&at, "a digest looks like sha256:...");
                }
            }
            _ => r.error(at, "give either a repository, or the service to take the image from"),
        }
    }

    fn check_variables(&self, s: &Service, at: &str, r: &mut Report) {
        let keys: BTreeSet<&str> = s.variables().iter().map(|v| v.key.as_str()).collect();
        if keys.len() != s.variables().len() {
            r.error(format!("{at}.variables"), "a key appears twice");
        }
        let mut edges: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for v in s.variables() {
            let at = format!("{at}.variables.{}", v.key);
            if !plain(&v.key, b"_") || v.key.starts_with(|c: char| c.is_ascii_digit()) {
                r.error(&at, "a key has letters, digits and underscores, and does not start with a digit");
            }
            let given = [v.value.is_some(), v.alias.is_some(), v.secret_ref.is_some(), v.generated.is_some()];
            if given.iter().filter(|g| **g).count() != 1 {
                r.error(&at, "give exactly one of value, alias, secret_ref and generated");
            }
            if v.generated.is_some_and(|n| !(16..=128).contains(&n)) {
                r.error(&at, "a generated secret has 16 to 128 characters");
            }
            if v.secret_ref.as_ref().is_some_and(|s| !is_slug(&s.connection) || !plain(&s.name, b"_")) {
                r.error(&at, "name the secret connection and the key in it");
            }
            let parts = match v.parts() {
                Ok(p) => p,
                Err(why) => {
                    r.error(&at, why);
                    continue;
                }
            };
            let secret_name = ["PASSWORD", "TOKEN", "SECRET", "PRIVATE_KEY"].iter().any(|w| v.key.to_uppercase().ends_with(w));
            if secret_name && v.value.is_some() && !parts.iter().any(|p| matches!(p, Part::Reference(_))) {
                r.warn(&at, "looks like a secret in plain text; use a secret reference");
            }
            for key in self.check_references(&parts, &keys, &at, r) {
                edges.entry(&v.key).or_default().push(key);
            }
        }
        if let Some(c) = cycle(&edges) {
            r.error(format!("{at}.variables"), format!("variables refer to each other in a circle: {}", c.join(" → ")));
        }
    }

    /// Reports references that lead nowhere, and returns the variables of the same service that are named.
    fn check_references<'a>(&self, parts: &[Part], keys: &BTreeSet<&'a str>, at: &str, r: &mut Report) -> Vec<&'a str> {
        let mut own = Vec::new();
        for p in parts {
            let Part::Reference(p) = p else { continue };
            let whole = p.join(".");
            match p.iter().map(String::as_str).collect::<Vec<_>>()[..] {
                ["services", name, attribute] => match self.service(name) {
                    None => r.error(at, format!("'{whole}': there is no service '{name}'")),
                    Some(target) if !target.attributes().contains(&attribute) => {
                        let have = target.attributes();
                        r.error(at, match have.is_empty() {
                            true => format!("'{whole}': a job has nothing to refer to"),
                            false => format!("'{whole}': '{name}' has {}", have.join(", ")),
                        });
                    }
                    _ => {}
                },
                ["environment", "id" | "name" | "public_url" | "expires_at"] => {}
                ["deployment", "commit_sha" | "branch" | "number"] => {}
                ["parameters", name] => {
                    if self.parameter(name).is_none() {
                        r.error(at, format!("'{whole}': the blueprint has no parameter '{name}'"));
                    }
                }
                ["variables", key] => match keys.get(key) {
                    Some(key) => own.push(*key),
                    None => r.error(at, format!("'{whole}': this service has no variable '{key}'")),
                },
                _ => r.error(at, format!("'{whole}' is unknown; use services, environment, deployment, parameters or variables")),
            }
        }
        own
    }

    fn check_routes(&self, c: &Container, at: &str, r: &mut Report) {
        if !c.routes.is_empty() && c.exposure != Exposure::Public {
            r.error(format!("{at}.routes"), "only a public service has an address to divide");
        }
        if c.routes.len() > MAX_ROUTES {
            r.error(format!("{at}.routes"), format!("at most {MAX_ROUTES} routes"));
        }
        let mut paths = BTreeSet::new();
        for route in &c.routes {
            let at = format!("{at}.routes.{}", route.path);
            if route.path.len() > 200 || !route.path.strip_prefix('/').is_some_and(|p| p.split('/').all(|part| !matches!(part, "." | "..") && plain(part, b"._-~"))) {
                r.error(&at, "a path starts with /, does not end with one, and has letters, digits and . _ - ~ between its slashes");
            }
            if !paths.insert(&route.path) {
                r.error(&at, "another route has this path");
            }
            match self.service(&route.service) {
                Some(Service::Container(target)) => {
                    if route.port.is_some_and(|p| p != target.port && !target.ports.contains(&p)) {
                        r.error(&at, format!("'{}' has no port {}", target.name, route.port.unwrap_or_default()));
                    }
                }
                _ => r.error(&at, format!("'{}' is not a container here", route.service)),
            }
        }
    }

    /// Files and volumes, which must not get into each other's way.
    fn check_mounts(&self, s: &Service, at: &str, r: &mut Report) {
        let keys: BTreeSet<&str> = s.variables().iter().map(|v| v.key.as_str()).collect();
        let mut paths = BTreeSet::new();
        let mut place = |path: &str, at: &str, r: &mut Report| {
            let whole = path.strip_prefix('/').is_some_and(|p| p.split('/').all(|part| !matches!(part, "." | "..") && plain(part, b"._-+@")));
            if !whole || path.len() > 200 {
                r.error(at, "a path starts with / and has letters, digits and . _ - + @ between its slashes");
            } else if ["/proc", "/sys", "/dev"].iter().any(|own| path == *own || path.starts_with(&format!("{own}/"))) {
                r.error(at, "this path belongs to the system");
            }
            if !paths.insert(path.to_owned()) {
                r.error(at, "something else is mounted at this path");
            }
        };
        if s.files().len() > MAX_FILES {
            r.error(format!("{at}.files"), format!("at most {MAX_FILES} files"));
        }
        for f in s.files() {
            let at = format!("{at}.files.{}", f.path);
            place(&f.path, &at, r);
            if f.content.len() > MAX_VALUE {
                r.error(&at, format!("a file has at most {} KiB", MAX_VALUE / 1024));
            }
            match parse(&f.content) {
                Ok(parts) => drop(self.check_references(&parts, &keys, &at, r)),
                Err(why) => r.error(&at, why),
            }
        }
        let mut names = BTreeSet::new();
        for v in s.volumes() {
            let at = format!("{at}.volumes.{}", v.name);
            place(&v.path, &at, r);
            if !is_slug(&v.name) || v.name.len() > MAX_NAME {
                r.error(&at, format!("a name is 1 to {MAX_NAME} lowercase letters, digits and dashes"));
            }
            if !names.insert(&v.name) {
                r.error(&at, "another volume of this service has this name");
            }
            if v.size.0 <= 0 {
                r.error(&at, "give it a size");
            }
            if v.class.as_ref().is_some_and(|c| !plain(c, b"-.")) {
                r.error(&at, "not a storage class name");
            }
        }
        if matches!(s, Service::Container(c) if c.replicas > 1 && !c.volumes.is_empty()) {
            r.error(format!("{at}.volumes"), "a container with a volume has one replica, as only one can use it");
        }
    }

    fn check_order(&self, r: &mut Report) {
        let mut place: BTreeMap<&str, usize> = BTreeMap::new();
        let mut titles = BTreeSet::new();
        for (i, stage) in self.stages.iter().enumerate() {
            let at = format!("stages.{}", stage.name);
            if stage.name.trim().is_empty() || stage.name.len() > 60 || !titles.insert(&stage.name) {
                r.error(&at, "every stage needs a name of its own");
            }
            if stage.name.eq_ignore_ascii_case("verification") {
                r.error(&at, "the verification stage is always added at the end");
            }
            for name in &stage.services {
                match self.service(name) {
                    None => r.error(&at, format!("there is no service '{name}'")),
                    Some(s) if !s.staged() => r.error(&at, format!("job '{name}' does not run before a deployment, so it has no stage")),
                    Some(s) => {
                        if place.insert(s.name(), i).is_some() {
                            r.error(&at, format!("'{name}' is in more than one place"));
                        }
                    }
                }
            }
        }
        let mut edges: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for s in &self.services {
            let at = format!("services.{}.depends_on", s.name());
            if s.staged() && !place.contains_key(s.name()) {
                r.error(format!("services.{}", s.name()), "put it in a stage");
            }
            for d in s.depends_on() {
                let Some(target) = self.service(d) else {
                    r.error(&at, format!("there is no service '{d}'"));
                    continue;
                };
                if !target.staged() {
                    r.error(&at, format!("job '{d}' does not run before a deployment"));
                    continue;
                }
                edges.entry(s.name()).or_default().push(target.name());
                if let (Some(mine), Some(theirs)) = (place.get(s.name()), place.get(d.as_str()))
                    && theirs > mine
                {
                    r.error(&at, format!(
                        "needs '{d}', which is in the later stage '{}'",
                        self.stages[*theirs].name
                    ));
                }
            }
        }
        if let Some(c) = cycle(&edges) {
            r.error("services", format!("services wait for each other in a circle: {}", c.join(" → ")));
        }
    }

    fn check_parameters(&self, r: &mut Report) {
        if self.parameters.len() > MAX_PARAMETERS {
            r.error("parameters", format!("at most {MAX_PARAMETERS} parameters"));
        }
        let used: BTreeSet<String> = self.services.iter().flat_map(|s| s.variables()).filter_map(|v| v.parts().ok())
            .chain(self.services.iter().flat_map(|s| s.files()).filter_map(|f| parse(&f.content).ok())).flatten()
            .filter_map(|p| match p {
                Part::Reference(p) if p.len() == 2 && p[0] == "parameters" => Some(p[1].clone()),
                _ => None,
            })
            .collect();
        let mut names = BTreeSet::new();
        for p in &self.parameters {
            let at = format!("parameters.{}", p.name);
            if !plain(&p.name, b"_") || p.name.len() > 60 || p.name.starts_with(|c: char| c.is_ascii_digit()) {
                r.error(&at, "a name has letters, digits and underscores, and does not start with a digit");
            }
            if !names.insert(&p.name) {
                r.error(&at, "another parameter has this name");
            }
            if p.description.as_ref().is_some_and(|d| d.len() > 300) {
                r.error(&at, "a description has at most 300 characters");
            }
            if p.secret && (p.default.is_some() || !p.choices.is_empty()) {
                r.error(&at, "a secret parameter has no default and no choices, which anyone could read");
            }
            if p.choices.len() > MAX_CHOICES {
                r.error(&at, format!("at most {MAX_CHOICES} choices"));
            }
            if p.choices.iter().collect::<BTreeSet<_>>().len() != p.choices.len() || p.choices.iter().any(|c| c.is_empty() || c.len() > 200) {
                r.error(&at, "choices are different, and 1 to 200 characters each");
            }
            if let Some(why) = p.default.as_deref().and_then(|d| p.refuses(d)) {
                r.error(&at, format!("the default does not fit: {why}"));
            }
            if !used.contains(&p.name) {
                r.warn(&at, "no variable or file uses it");
            }
        }
    }

    fn check_domain(&self, r: &mut Report) {
        let several = self.public().count() > 1;
        for (name, template) in [("pull_request", &self.domain.pull_request), ("branch", &self.domain.branch), ("named", &self.domain.named)] {
            let at = format!("domain.{name}");
            let (mut used, mut rest, mut fixed) = (Vec::new(), template.as_str(), String::new());
            while let Some((before, after)) = rest.split_once("{{") {
                fixed.push_str(before);
                let Some((variable, after)) = after.split_once("}}") else { break };
                used.push(variable.trim());
                rest = after;
            }
            fixed.push_str(rest);
            if let Some(v) = used.iter().find(|v| !DOMAIN_VARIABLES.contains(v)) {
                r.error(&at, format!("'{v}' is unknown; use {}", DOMAIN_VARIABLES.join(", ")));
            }
            if !fixed.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-') || template.is_empty() {
                r.error(&at, "besides variables, use lowercase letters, digits and dashes; a wildcard certificate covers no dots");
            }
            if several && !used.contains(&"service_name") {
                r.error(&at, "several services are public, so include {{service_name}}");
            }
        }
    }
}

/// Five fields in numbers, a subset of what Kubernetes takes.
fn is_schedule(text: &str) -> bool {
    let fields: Vec<&str> = text.split(' ').collect();
    let number = |s: &str, low: u32, high: u32| (s.len() <= 2 && s.bytes().all(|b| b.is_ascii_digit())).then(|| s.parse().ok()).flatten().filter(|n| (low..=high).contains(n));
    fields.len() == 5 && fields.iter().zip([(0, 59), (0, 23), (1, 31), (1, 12), (0, 6)]).all(|(field, (low, high))| field.split(',').all(|item| {
        let (range, step) = item.split_once('/').map_or((item, None), |(r, s)| (r, Some(s)));
        step.is_none_or(|s| number(s, 1, high).is_some()) && match range.split_once('-') {
            Some((a, b)) => matches!((number(a, low, high), number(b, low, high)), (Some(a), Some(b)) if a <= b),
            None => range == "*" || number(range, low, high).is_some(),
        }
    }))
}

fn check_user(user: Option<i64>, at: &str, r: &mut Report) {
    if user.is_some_and(|u| !(1..=i64::from(i32::MAX)).contains(&u)) {
        r.error(format!("{at}.run_as_user"), "a user is a positive number; root is not allowed");
    }
}

fn check_probe(name: &str, p: &Probe, at: &str, r: &mut Report) {
    match (p.kind, &p.path) {
        (ProbeKind::Tcp, Some(_)) => r.error(at, "a TCP check has no path"),
        (ProbeKind::Http | ProbeKind::Https, path) if !path.as_ref().is_some_and(|p| p.starts_with('/')) => {
            r.error(at, "an HTTP check needs a path that starts with /");
        }
        _ => {}
    }
    if p.port == Some(0) {
        r.error(at, "a port is 1 to 65535");
    }
    if [p.interval, p.timeout].iter().flatten().any(|s| s.0 == 0) || [p.failure_threshold, p.success_threshold].contains(&Some(0)) {
        r.error(at, "interval, timeout and thresholds start at 1");
    }
    // Kubernetes refuses anything else.
    if name != "readiness" && p.success_threshold.is_some_and(|n| n > 1) {
        r.error(at, "only readiness can need more than one success");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn databases_differ_by_engine() {
        let errors = |services: serde_json::Value| -> Vec<String> {
            let names: Vec<_> = services.as_array().unwrap().iter().map(|s| s["name"].clone()).collect();
            let spec: Spec = serde_json::from_value(serde_json::json!({"services": services, "stages": [{"name": "All", "services": names}]})).unwrap();
            spec.check().into_iter().filter(|f| f.severity == Severity::Error).map(|f| f.message).collect()
        };
        let db = |name: &str, engine: &str, version: &str| serde_json::json!({"type": "database", "name": name, "engine": engine, "version": version, "storage": {"size": "1Gi"}});
        let web = |alias: &str| serde_json::json!({"type": "container", "name": "web", "image": {"repository": "web"}, "port": 80, "exposure": "public", "variables": [{"key": "A", "alias": alias}]});
        assert_eq!(errors(serde_json::json!([db("db", "postgresql", "17"), db("cache", "redis", "8"), web("services.cache.connection_url")])), [""; 0]);
        assert_eq!(errors(serde_json::json!([db("cache", "redis", "17"), web("services.cache.host")])), ["supported Redis versions are 7, 8"]);
        assert_eq!(errors(serde_json::json!([db("cache", "redis", "8"), web("services.cache.username")])),
            ["'services.cache.username': 'cache' has host, port, password, connection_url"]);
        let many: Vec<_> = (0..5).map(|i| db(&format!("db{i}"), "redis", "8")).collect();
        assert_eq!(errors(many.into()), ["an environment can hold at most 4 databases and volumes together"]);
    }

    #[test]
    fn files_and_volumes_are_checked() {
        let errors = |more: serde_json::Value| -> Vec<String> {
            let mut web = serde_json::json!({"type": "container", "name": "web", "image": {"repository": "web"}, "port": 80, "exposure": "public"});
            web.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            let spec: Spec = serde_json::from_value(serde_json::json!({"services": [web], "stages": [{"name": "All", "services": ["web"]}], "parameters": [{"name": "P", "default": ""}]})).unwrap();
            spec.check().into_iter().filter(|f| f.severity == Severity::Error).map(|f| f.message).collect()
        };
        let file = |path: &str, content: &str| serde_json::json!({"files": [{"path": path, "content": content}]});
        assert_eq!(errors(file("/etc/app/a.conf", "x=${{ parameters.P }} $${{ y }} ${z}")), [""; 0]);
        for bad in ["etc/a", "/", "/a/", "/a//b", "/a/../b", "/a b", "/proc/x", "/dev"] {
            assert_eq!(errors(file(bad, "")).len(), 1, "{bad}");
        }
        assert!(errors(file("/a", "${{ services.db.host }}"))[0].contains("no service 'db'"));
        assert!(errors(file("/a", &"x".repeat(MAX_VALUE + 1)))[0].contains("32 KiB"));
        let volume = |name: &str, path: &str| serde_json::json!({"name": name, "path": path, "size": "1Gi"});
        assert_eq!(errors(serde_json::json!({"volumes": [volume("a", "/a"), volume("b", "/b")]})), [""; 0]);
        for (more, says) in [
            (serde_json::json!({"volumes": [volume("a", "/a")], "replicas": 2}), "one replica"),
            (serde_json::json!({"volumes": [volume("a", "/a"), volume("a", "/b")]}), "has this name"),
            (serde_json::json!({"volumes": [volume("a", "/a")], "files": [{"path": "/a", "content": ""}]}), "mounted at this path"),
            (serde_json::json!({"volumes": (0..5).map(|i| volume(&format!("v{i}"), &format!("/v{i}"))).collect::<Vec<_>>()}), "at most 4"),
        ] {
            assert!(errors(more)[0].contains(says), "{says}");
        }
    }

    #[test]
    fn ports_and_routes_are_checked() {
        let errors = |more: serde_json::Value| -> Vec<String> {
            let mut web = serde_json::json!({"type": "container", "name": "web", "image": {"repository": "web"}, "port": 80, "ports": [90], "exposure": "public"});
            web.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            let spec: Spec = serde_json::from_value(serde_json::json!({"services": [web, {"type": "container", "name": "api", "image": {"repository": "api"}, "port": 81},
                {"type": "database", "name": "db", "engine": "redis", "version": "8", "storage": {"size": "1Gi"}}], "stages": [{"name": "a", "services": ["web", "api", "db"]}]})).unwrap();
            spec.check().into_iter().filter(|f| f.severity == Severity::Error).map(|f| f.message).collect()
        };
        let route = |path: &str, service: &str, port: Option<u16>| serde_json::json!({"routes": [{"path": path, "service": service, "port": port}]});
        for good in [route("/api", "api", None), route("/api/v1", "api", Some(81)), route("/ws", "web", Some(90))] {
            assert_eq!(errors(good), [""; 0]);
        }
        for (more, says) in [
            (route("/", "api", None), "starts with /"), (route("/api/", "api", None), "starts with /"), (route("/a/../b", "api", None), "starts with /"),
            (route("/api", "db", None), "not a container"), (route("/api", "gone", None), "not a container"), (route("/api", "api", Some(82)), "no port 82"),
            (serde_json::json!({"ports": [80]}), "other ports"), (serde_json::json!({"ports": [0]}), "other ports"), (serde_json::json!({"ports": [5, 5]}), "other ports"),
            (serde_json::json!({"routes": [{"path": "/a", "service": "api"}, {"path": "/a", "service": "web"}]}), "another route"),
            (serde_json::json!({"exposure": "internal", "routes": [{"path": "/a", "service": "api"}]}), "only a public"),
        ] {
            assert!(errors(more).iter().any(|e| e.contains(says)), "{says}");
        }
    }

    #[test]
    fn schedules_are_checked() {
        for good in ["* * * * *", "0 3 * * *", "*/15 8-18 * * 1-5", "5,35 0 1 1,7 0", "10-50/10 * * * *"] {
            assert!(is_schedule(good), "{good}");
        }
        for bad in ["", "* * * *", "* * * * * *", "60 * * * *", "* 24 * * *", "* * 0 * *", "* * * 13 *", "* * * * 7", "*/0 * * * *", "5-1 * * * *", "a * * * *", "@daily", "1, * * * *", "*  * * * *", "+1 * * * *", "TZ=UTC * * * * *"] {
            assert!(!is_schedule(bad), "{bad}");
        }
        let errors = |more: serde_json::Value| -> Vec<String> {
            let mut job = serde_json::json!({"type": "job", "name": "tidy", "image": {"repository": "a"}});
            job.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            let spec: Spec = serde_json::from_value(serde_json::json!({"services": [
                {"type": "database", "name": "db", "engine": "redis", "version": "8", "storage": {"size": "1Gi"}}, job], "stages": [{"name": "a", "services": ["db"]}]})).unwrap();
            spec.check().into_iter().filter(|f| f.severity == Severity::Error && f.path.starts_with("services.tidy")).map(|f| f.message).collect()
        };
        assert_eq!(errors(serde_json::json!({"schedule": "0 3 * * *", "depends_on": ["db"]})), [""; 0], "it has no stage");
        for (more, says) in [
            (serde_json::json!({}), "choose when"), (serde_json::json!({"schedule": "daily"}), "five fields"),
            (serde_json::json!({"schedule": "0 3 * * *", "hooks": ["after_deploy"]}), "either"),
            (serde_json::json!({"schedule": "0 3 * * *", "exclusive": "db"}), "keep others away"),
            (serde_json::json!({"schedule": "0 3 * * *", "once": true}), "runs once"),
        ] {
            assert!(errors(more)[0].contains(says), "{says}");
        }
    }

    #[test]
    fn a_job_runs_once_in_a_deployment_only() {
        let refused = |hooks: &[&str]| {
            let spec: Spec = serde_json::from_value(serde_json::json!({"services": [{"type": "job", "name": "seed", "image": {"repository": "a"}, "hooks": hooks, "once": true}]})).unwrap();
            spec.check().iter().any(|f| f.path == "services.seed.once")
        };
        assert!(!refused(&["before_deploy"]) && !refused(&["after_deploy"]));
        assert!(refused(&["before_deploy", "after_deploy"]) && refused(&["before_start"]) && refused(&["before_delete"]));
    }

    #[test]
    fn demand_counts_what_runs_together() {
        let spec: Spec = serde_json::from_value(serde_json::json!({"services": [
            {"type": "database", "name": "db", "engine": "postgresql", "version": "17", "storage": {"size": "1Gi"}},
            {"type": "job", "name": "migrate", "image": {"from": "web"}, "hooks": ["before_deploy"], "resources": {"limits": {"cpu": "9", "memory": "9Gi"}}},
            {"type": "container", "name": "web", "image": {"repository": "web"}, "port": 80, "replicas": 2, "resources": {"limits": {"cpu": "1"}, "requests": {"memory": "1Gi"}}},
        ]})).unwrap();
        let defaults = serde_json::from_value(serde_json::json!({"requests": {"cpu": "100m", "memory": "128Mi"}, "limits": {"cpu": "500m", "memory": "512Mi"}})).unwrap();
        let q = spec.demand(&defaults);
        assert_eq!((q.requests_cpu, q.limits_cpu), (Some(Cpu(2100)), Some(Cpu(2500))));
        assert_eq!((q.requests_memory, q.limits_memory), (Some(Memory((2048 + 128) << 20)), Some(Memory((1024 + 512) << 20))));
    }

    use serde_json::{Value, json};

    /// Every kind of service, and every source of a variable.
    fn example() -> Value {
        json!({
            "services": [
                {"name": "postgres", "type": "database", "engine": "postgresql", "version": "16", "storage": {"size": "10Gi"}},
                {"name": "mock-api", "type": "container", "image": {"repository": "mock-api", "tag": "1.4.2"}, "port": 8081,
                 "health": {"readiness": {"type": "tcp"}}},
                {"name": "migrate", "type": "job", "image": {"from": "web"}, "command": ["/app/migrate", "up"],
                 "hooks": ["before_deploy", "before_start"], "exclusive": "postgres", "timeout": "10m", "depends_on": ["postgres"],
                 "variables": [{"key": "DATABASE_URL", "alias": "services.postgres.connection_url"}]},
                {"name": "web", "type": "container", "image": {"repository": "team/web", "tag": "${{ deployment.commit_sha }}"},
                 "port": 8080, "exposure": "public", "depends_on": ["postgres", "mock-api", "migrate"],
                 "health": {"readiness": {"type": "http", "path": "/health", "interval": "5s"}, "verify": {"path": "/health", "expected_status": [200]}},
                 "variables": [
                    {"key": "MOCK", "value": "http://${{ services.mock-api.host }}:8081/v1"},
                    {"key": "APP_URL", "alias": "environment.public_url"},
                    {"key": "COPY", "alias": "variables.MOCK"},
                    {"key": "APP_SECRET", "secret_ref": {"connection": "doppler-preview", "name": "APP_SECRET"}}]}
            ],
            "stages": [
                {"name": "Infrastructure", "services": ["postgres", "mock-api"]},
                {"name": "Initialization", "services": ["migrate"]},
                {"name": "Application", "services": ["web"]}
            ]
        })
    }

    fn errors(v: Value) -> Vec<Finding> {
        let spec: Spec = serde_json::from_value(v).unwrap();
        spec.check().into_iter().filter(|f| f.severity == Severity::Error).collect()
    }

    /// Changes one place in the example and expects exactly that to be reported.
    fn breaks(pointer: &str, value: Value, at: &str, says: &str) {
        let mut v = example();
        *v.pointer_mut(pointer).unwrap_or_else(|| panic!("{pointer}")) = value;
        let found = errors(v);
        assert!(found.iter().any(|f| f.path == at && f.message.contains(says)), "{pointer}: {found:?}");
    }

    #[test]
    fn the_example_is_valid_and_survives_storage() {
        let spec: Spec = serde_json::from_value(example()).unwrap();
        assert_eq!(spec.check(), vec![]);
        let written = serde_json::to_value(&spec).unwrap();
        assert_eq!(serde_json::from_value::<Spec>(written.clone()).unwrap(), spec);
        assert_eq!(written["services"][0]["storage"], json!({"size": "10Gi"}), "written back as it was given");
        assert!(!written.to_string().contains("null"));
        assert!(serde_json::from_value::<Spec>(json!({"services": [{"type": "job", "name": "x", "surprise": 1}]})).is_err());
    }

    #[test]
    fn order_is_enforced() {
        breaks("/services/2/depends_on", json!(["web"]), "services", "migrate → web → migrate");
        breaks("/services/2/depends_on", json!(["web"]), "services.migrate.depends_on", "later stage 'Application'");
        breaks("/services/3/depends_on", json!(["nope"]), "services.web.depends_on", "no service 'nope'");
        breaks("/stages/2/services", json!([]), "services.web", "put it in a stage");
        breaks("/stages/2/services", json!(["web", "migrate"]), "stages.Application", "more than one place");
        breaks("/stages/2/name", json!("Verification"), "stages.Verification", "always added");
        breaks("/services/2/hooks", json!(["before_delete"]), "stages.Initialization", "has no stage");
        // Within one stage, services may wait for each other.
        let mut v = example();
        v["stages"] = json!([{"name": "All", "services": ["web", "migrate", "mock-api", "postgres"]}]);
        assert_eq!(errors(v), vec![]);
    }

    #[test]
    fn references_are_checked() {
        let var = "/services/3/variables/0/value";
        breaks(var, json!("${{ services.gone.host }}"), "services.web.variables.MOCK", "no service 'gone'");
        breaks(var, json!("${{ services.mock-api.password }}"), "services.web.variables.MOCK", "'mock-api' has host, port, internal_url");
        breaks(var, json!("${{ services.mock-api.public_url }}"), "services.web.variables.MOCK", "has host");
        breaks(var, json!("${{ services.migrate.host }}"), "services.web.variables.MOCK", "a job has nothing");
        breaks(var, json!("${{ variables.COPY }}"), "services.web.variables", "COPY → MOCK → COPY");
        breaks(var, json!("${{ other.thing }}"), "services.web.variables.MOCK", "unknown");
        breaks(var, json!("${{ services.mock-api.host"), "services.web.variables.MOCK", "never closed");
        breaks("/services/3/variables/0", json!({"key": "MOCK"}), "services.web.variables.MOCK", "exactly one");
    }

    #[test]
    fn values_split_into_parts() {
        let reference = |s: &str| Part::Reference(s.split('.').map(Into::into).collect());
        let text = |s: &str| Part::Text(s.into());
        assert_eq!(parse("a ${{ x.y }} b${{p.q}}").unwrap(), [text("a "), reference("x.y"), text(" b"), reference("p.q")]);
        assert_eq!(parse("$${{ x.y }}").unwrap(), [text("${{ x.y }}")]);
        assert_eq!(parse("").unwrap(), []);
        assert_eq!(parse("cost: $5").unwrap(), [text("cost: $5")]);
        for bad in ["${{ }}", "${{ x }}", "${{ a..b }}", "${{ a.b; c.d }}"] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn unsafe_or_impossible_services_are_refused() {
        breaks("/services/3/image", json!({"repository": "evil.example/web:1"}), "services.web.image", "without a host");
        breaks("/services/3/image", json!({"repository": "team/web", "tag": "${{ services.postgres.password }}"}), "services.web.image", "commit_sha");
        breaks("/services/2/image", json!({"from": "postgres"}), "services.migrate.image", "not a container");
        breaks("/services/2/image", json!({}), "services.migrate.image", "either a repository");
        breaks("/services/0/version", json!("9.6"), "services.postgres.version", "supported");
        breaks("/services/2/exclusive", json!("web"), "services.migrate.exclusive", "not a database");
        breaks("/services/2/timeout", json!("60m"), "services.migrate.timeout", "30m");
        breaks("/services/1/name", json!("Rust_Mock"), "services.Rust_Mock", "lowercase");
        breaks("/services/1/name", json!("web"), "services.web", "another service");
        breaks("/services/1/health/readiness", json!({"type": "http"}), "services.mock-api.health.readiness", "needs a path");
        let mut v = example();
        v["services"][3]["run_as_user"] = json!(0);
        v["services"][3]["resources"] = json!({"requests": {"cpu": "2"}, "limits": {"cpu": "1"}});
        v["domain"] = json!({"branch": "{{branch}}.x"});
        let found = errors(v);
        for at in ["services.web.run_as_user", "services.web.resources", "domain.branch"] {
            assert!(found.iter().any(|f| f.path == at), "{at}: {found:?}");
        }
        assert_eq!(found.iter().filter(|f| f.path == "domain.branch").count(), 2);
    }

    #[test]
    fn parameters_are_checked() {
        let mut v = example();
        v["parameters"] = json!([
            {"name": "LOG_LEVEL", "description": "How much the web service writes", "default": "info", "choices": ["debug", "info"]},
            {"name": "STRIPE_KEY", "secret": true}
        ]);
        v["services"][3]["variables"][0]["value"] = json!("level ${{ parameters.LOG_LEVEL }}");
        v["services"][2]["variables"][0] = json!({"key": "KEY", "alias": "parameters.STRIPE_KEY"});
        let spec: Spec = serde_json::from_value(v.clone()).unwrap();
        assert_eq!(spec.check(), vec![]);
        assert_eq!(serde_json::from_value::<Spec>(serde_json::to_value(&spec).unwrap()).unwrap(), spec);
        assert!(!serde_json::to_string(&serde_json::from_value::<Spec>(example()).unwrap()).unwrap().contains("parameters"), "absent when there are none");

        let broken = |pointer: &str, value: Value, at: &str, says: &str| {
            let mut v = v.clone();
            *v.pointer_mut(pointer).unwrap() = value;
            let found = errors(v);
            assert!(found.iter().any(|f| f.path == at && f.message.contains(says)), "{pointer}: {found:?}");
        };
        broken("/parameters/0/default", json!("trace"), "parameters.LOG_LEVEL", "one of debug, info");
        broken("/parameters/1/name", json!("LOG_LEVEL"), "parameters.LOG_LEVEL", "another parameter");
        broken("/parameters/1/name", json!("1KEY"), "parameters.1KEY", "does not start with a digit");
        broken("/parameters/1", json!({"name": "STRIPE_KEY", "secret": true, "default": "sk_live"}), "parameters.STRIPE_KEY", "no default");
        broken("/parameters/0/choices", json!(["info", "info"]), "parameters.LOG_LEVEL", "choices are different");
        broken("/services/3/variables/0/value", json!("${{ parameters.GONE }}"), "services.web.variables.MOCK", "no parameter 'GONE'");

        let mut agent = spec.clone();
        agent.forget_parameters();
        assert!(agent.parameters.is_empty() && agent.check().iter().all(|f| f.severity != Severity::Error), "{:?}", agent.check());
        let written = serde_json::to_string(&agent).unwrap();
        assert!(!written.contains("parameters"), "{written}");
        assert_eq!(agent.services[3].variables()[1..], spec.services[3].variables()[1..], "other variables stay");

        let mut unused = v.clone();
        unused["parameters"][0]["name"] = json!("UNUSED");
        unused["services"][3]["variables"][0]["value"] = json!("x");
        let found = serde_json::from_value::<Spec>(unused).unwrap().check();
        assert!(matches!(&found[..], [f] if f.severity == Severity::Warning && f.path == "parameters.UNUSED"), "{found:?}");
    }

    #[test]
    fn plain_secrets_only_warn() {
        let mut v = example();
        v["services"][3]["variables"][3] = json!({"key": "API_TOKEN", "value": "abc"});
        let found = serde_json::from_value::<Spec>(v).unwrap().check();
        assert!(matches!(&found[..], [f] if f.severity == Severity::Warning && f.path.ends_with("API_TOKEN")), "{found:?}");
    }
}
