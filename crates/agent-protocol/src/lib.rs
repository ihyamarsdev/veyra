//! What the control plane and an agent say to each other over the agent's outbound WebSocket.
//!
//! An operation names a thing to do from a fixed list, with typed fields. There is no way to send
//! a manifest, a command for the cluster or a change of permissions, and the agent checks every
//! field against its own configuration before acting.
use chrono::{DateTime, Utc};
use veyra_core::{policy::Quota, spec::{Engine, Resources, Service, Spec}};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use uuid::Uuid;

pub const VERSION: u32 = 4;
/// Still served, so that agents can be upgraded after the control plane.
pub const OLDEST_VERSION: u32 = 1;
pub const HEARTBEAT_SECS: u64 = 30;
/// Three missed heartbeats.
pub const OFFLINE_SECS: i64 = 90;
pub const MAX_LOG_LINES: i64 = 1000;
pub const MAX_LOG_BYTES: i64 = 256 * 1024;
/// The stage of the jobs that run after all others.
pub const AFTER_DEPLOY: &str = "After deploy";
/// Why an agent refuses to read or change an environment it does not have.
pub const NOT_HERE: &str = "the environment is not here";

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum FromAgent {
    Hello { protocol: u32, agent_version: String, report: Report },
    Heartbeat { report: Report },
    /// The operation is written down and survives a restart.
    Ack { operation_id: Uuid },
    /// All steps of a plan so far. May get lost; the result says enough by itself.
    Progress { operation_id: Uuid, steps: Vec<Step> },
    Result { operation_id: Uuid, outcome: Outcome },
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ToAgent {
    /// Answers a hello and each heartbeat. The time lets the agent notice a wrong clock.
    Alive { time: DateTime<Utc> },
    Operation(Box<Operation>),
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Operation {
    pub operation_id: Uuid,
    pub organization_id: Uuid,
    pub cluster_id: Uuid,
    pub environment_id: Uuid,
    /// Grows with every change to an environment; an agent never goes back.
    pub generation: i64,
    pub issued_at: DateTime<Utc>,
    pub deadline: DateTime<Utc>,
    pub action: Action,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[allow(clippy::large_enum_variant)] // handled one at a time
pub enum Action {
    Deploy {
        slot: Slot,
        application_id: Uuid,
        source: Source,
        workload: Workload,
        /// Absolute, so a retry does not lengthen a life.
        expires_at: DateTime<Utc>,
    },
    /// Brings an environment of several services to what the plan says.
    Apply {
        slot: Slot,
        plan: Plan,
        expires_at: DateTime<Utc>,
        /// Jobs not to run again, as `(stage, service)`. Older agents do not know this, and run them.
        #[serde(default)]
        done: Vec<(String, String)>,
    },
    /// Like `Apply`, after a `Stop`: runs the jobs for `before_start` instead of `before_deploy`.
    Start { slot: Slot, plan: Plan, expires_at: DateTime<Utc> },
    /// Removes the pods and keeps the data.
    Stop { slot: Slot },
    /// Ends a running plan. An exclusive job, such as a migration, is waited for unless forced.
    Cancel {
        slot: Slot,
        #[serde(default)]
        force: bool,
    },
    /// Runs one job of the plan again.
    RunJob { slot: Slot, plan: Plan, job: String },
    Restart {
        slot: Slot,
        /// Everything but the databases without it.
        #[serde(default)]
        service: Option<String>,
    },
    Extend { slot: Slot, expires_at: DateTime<Utc> },
    Cleanup {
        slot: Slot,
        /// Given if there are jobs to run before anything is deleted.
        #[serde(default)]
        plan: Option<Plan>,
    },
    /// Reads only: rollout state and quota use.
    Status { slot: Slot },
    /// Reads only.
    Logs {
        slot: Slot,
        lines: i64,
        /// A service or job; all of them without it.
        #[serde(default)]
        service: Option<String>,
    },
    /// The namespaces to have besides those from the chart: missing ones are made, the others removed.
    Pool {
        namespaces: Vec<String>,
        /// Of those that differ from the installed ones. Agents that do not report `Provision::quota` ignore it.
        #[serde(default)]
        quotas: BTreeMap<String, Quota>,
    },
    /// Runs the acceptance checks in two borrowed slots.
    Verify { slots: [Slot; 2] },
}

impl Action {
    /// Takes out what only Veyra needs, once the values are resolved: the blueprint's parameters
    /// with the expressions that name them, which jobs run once, and what files contain, which the values have. Agents of older versions would refuse them.
    pub fn for_agent(mut self) -> Self {
        if let Self::Apply { plan, .. } | Self::Start { plan, .. } | Self::RunJob { plan, .. } | Self::Cleanup { plan: Some(plan), .. } = &mut self {
            plan.spec.forget_parameters();
            for s in &mut plan.spec.services {
                for f in s.files_mut() {
                    f.content.clear();
                }
                if let Service::Job(j) = s {
                    j.once = false;
                }
            }
        }
        self
    }

    pub fn name(&self) -> &'static str {
        match self {
            Self::Deploy { .. } => "deploy",
            Self::Apply { .. } => "apply",
            Self::Start { .. } => "start",
            Self::Stop { .. } => "stop",
            Self::Cancel { .. } => "cancel",
            Self::RunJob { .. } => "run_job",
            Self::Restart { .. } => "restart",
            Self::Extend { .. } => "extend",
            Self::Cleanup { .. } => "cleanup",
            Self::Status { .. } => "status",
            Self::Logs { .. } => "logs",
            Self::Verify { .. } => "verify",
            Self::Pool { .. } => "pool",
        }
    }

    /// Whether it changes the environment, and so must be recorded and ordered.
    pub fn is_change(&self) -> bool {
        !matches!(self, Self::Status { .. } | Self::Logs { .. } | Self::Verify { .. } | Self::Pool { .. })
    }

    /// The oldest protocol whose agents understand it.
    pub fn since(&self) -> u32 {
        match self {
            Self::Apply { plan, .. } | Self::Start { plan, .. } | Self::RunJob { plan, .. } | Self::Cleanup { plan: Some(plan), .. } if plan.needs_protocol_4() => 4,
            Self::Pool { .. } => 3,
            Self::Apply { .. } | Self::Start { .. } | Self::Stop { .. } | Self::Cancel { .. } | Self::RunJob { .. } => 2,
            _ => 1,
        }
    }
}

/// A pool namespace. The uid tells a recreated namespace from the one that was leased.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Slot {
    pub namespace: String,
    pub uid: String,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Source {
    pub kind: String,
    #[serde(rename = "ref")]
    pub reference: String,
}

/// No `Debug`: it carries secret values.
#[derive(Clone, Serialize, Deserialize)]
pub struct Workload {
    /// `registry/repository@sha256:...`
    pub image: String,
    pub port: u16,
    pub replicas: u32,
    pub health_path: Option<String>,
    pub run_as_user: Option<i64>,
    pub command: Vec<String>,
    pub requests: Amounts,
    pub limits: Amounts,
    #[serde(default)]
    pub variables: BTreeMap<String, String>,
    #[serde(default)]
    pub secrets: BTreeMap<String, String>,
}

/// An environment's services, with everything about them decided. No `Debug`: it carries secret values.
#[derive(Clone, Serialize, Deserialize)]
pub struct Plan {
    /// As published. The expressions in its variables are not read; `values` has the results.
    pub spec: Spec,
    /// `registry/repository@sha256:...` for every service, databases included.
    pub images: BTreeMap<String, String>,
    /// For every public service.
    #[serde(default)]
    pub hostnames: BTreeMap<String, String>,
    /// PostgreSQL needs the secrets `POSTGRES_DB`, `POSTGRES_USER` and `POSTGRES_PASSWORD`, Redis `REDIS_PASSWORD`.
    #[serde(default)]
    pub values: BTreeMap<String, Values>,
}

impl Plan {
    /// Whether it has more than agents before know: one PostgreSQL, and only
    /// containers with one port and jobs at hooks, without files, volumes and placement.
    fn needs_protocol_4(&self) -> bool {
        self.spec.databases().count() > 1
            || self.spec.databases().any(|d| d.engine != Engine::Postgresql)
            || self.spec.services.iter().any(|s| !s.files().is_empty() || !s.volumes().is_empty() || s.placement().is_some() || match s {
                Service::Job(j) => j.schedule.is_some(),
                Service::Container(c) => !c.ports.is_empty() || !c.routes.is_empty(),
                Service::Database(_) => false,
            })
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Values {
    pub variables: BTreeMap<String, String>,
    pub secrets: BTreeMap<String, String>,
    /// Contents of the service's files, in the order of the spec, where they are empty.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepStatus {
    Pending,
    Running,
    Succeeded,
    Failed,
    Skipped,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Step {
    pub stage: String,
    pub service: String,
    pub status: StepStatus,
    /// Why it failed or was skipped, with the end of the log.
    pub message: String,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Amounts {
    pub cpu: String,
    pub memory: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum Outcome {
    Done {
        #[serde(default)]
        data: Value,
    },
    /// Refused by a local rule. Sending it again changes nothing.
    Rejected { reason: String },
    /// Carried out, and it did not work: an unhealthy application, or a slot that would not come clean.
    Failed { reason: String },
    /// The cluster was in the way; worth another try.
    Retry { reason: String },
}

/// What an agent can offer, sent with every heartbeat.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Report {
    pub cluster_id: Uuid,
    pub kubernetes_version: String,
    /// Changes when the agent's configuration does, which voids an earlier verification.
    pub fingerprint: String,
    pub domain: String,
    pub scheme: String,
    pub gateway: String,
    pub registries: Vec<String>,
    pub slots: Vec<SlotReport>,
    /// Whether namespaces can be made on request, and which.
    #[serde(default)]
    pub provision: Option<Provision>,
    /// What the agent has written down. A restored control plane learns from it what it has forgotten.
    /// Absent from agents before 0.3.1.
    #[serde(default)]
    pub held: Option<Vec<Held>>,
    /// What a container gets that asks for nothing.
    #[serde(default)]
    pub defaults: Option<Resources>,
}

/// An environment as the agent knows it.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Held {
    pub environment: Uuid,
    pub namespace: String,
    pub generation: i64,
    pub expires_at: DateTime<Utc>,
    /// It was here and has been cleaned away.
    pub gone: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Provision {
    pub prefix: String,
    pub max: usize,
    /// Absent from agents before 0.3.2, which cannot change it.
    #[serde(default)]
    pub quota: Option<QuotaRules>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct QuotaRules {
    /// What a namespace gets if nothing else is asked for.
    pub normal: Quota,
    pub max: Quota,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SlotReport {
    pub namespace: String,
    pub uid: String,
    /// Why it cannot be used, if so.
    pub problem: Option<String>,
    /// It was made on request, not installed.
    #[serde(default)]
    pub made: bool,
    /// What it allows, as the cluster has it.
    #[serde(default)]
    pub quota: Option<Quota>,
    /// What was asked for, if that differs from the installed ones.
    #[serde(default)]
    pub asked: Option<Quota>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum Verdict {
    Pass,
    /// Worth reading, does not block.
    Warn,
    Fail,
    /// Could not be checked, which blocks like a failure.
    Unknown,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Check {
    pub name: String,
    pub verdict: Verdict,
    pub message: String,
    /// What to do about it.
    #[serde(default)]
    pub remedy: String,
}

impl Check {
    pub fn new(name: &str, verdict: Verdict, message: impl Into<String>, remedy: &str) -> Self {
        let remedy = if verdict == Verdict::Pass { String::new() } else { remedy.into() };
        Self { name: name.into(), verdict, message: message.into(), remedy }
    }
}

pub fn passed(checks: &[Check]) -> bool {
    !checks.is_empty() && checks.iter().all(|c| matches!(c.verdict, Verdict::Pass | Verdict::Warn))
}

/// Both sides derive it from the id, so no caller can choose a name.
pub fn hostname(environment: Uuid, domain: &str) -> String {
    format!("env-{}.{domain}", &environment.simple().to_string()[..12])
}

/// `(registry, repository)` of an image pinned by digest.
pub fn pinned_image(image: &str) -> Option<(&str, &str)> {
    let (name, digest) = image.split_once("@sha256:")?;
    let hex = digest.len() == 64 && digest.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    let (registry, repository) = name.split_once('/')?;
    let plain = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-/:".contains(&b));
    (hex && plain(registry) && plain(repository) && !repository.contains(':') && !repository.contains("..")).then_some((registry, repository))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn images_must_be_pinned() {
        let d = "a".repeat(64);
        assert_eq!(pinned_image(&format!("1.dkr.ecr.x.amazonaws.com/team/web@sha256:{d}")), Some(("1.dkr.ecr.x.amazonaws.com", "team/web")));
        for bad in ["r/web:latest".to_string(), format!("web@sha256:{d}"), "r/web@sha256:abc".into(), format!("r/web:1@sha256:{d}"), format!("r/../x@sha256:{d}")] {
            assert_eq!(pinned_image(&bad), None, "{bad}");
        }
    }

    #[test]
    fn unknown_or_missing_checks_block() {
        let c = |v| Check::new("x", v, "", "");
        assert!(passed(&[c(Verdict::Pass), c(Verdict::Warn)]));
        for v in [Verdict::Fail, Verdict::Unknown] {
            assert!(!passed(&[c(Verdict::Pass), c(v)]));
        }
        assert!(!passed(&[]));
    }

    #[test]
    fn agents_never_see_once() {
        let action: Action = serde_json::from_value(serde_json::json!({"kind": "run_job", "job": "seed", "slot": {"namespace": "p1", "uid": "u"}, "plan": {"images": {},
            "spec": {"services": [{"name": "seed", "type": "job", "image": {"repository": "a"}, "hooks": ["after_deploy"], "once": true}]}}})).unwrap();
        assert_eq!(serde_json::to_value(&action).unwrap()["plan"]["spec"]["services"][0]["once"], true);
        assert!(serde_json::to_value(action.for_agent()).unwrap()["plan"]["spec"]["services"][0].get("once").is_none());
    }

    #[test]
    fn older_agents_get_one_postgresql_only() {
        let db = |name: &str, engine: &str, version: &str| serde_json::json!({"name": name, "type": "database", "engine": engine, "version": version, "storage": {"size": "1Gi"}});
        let since = |services: Value| {
            let action = serde_json::json!({"kind": "start", "slot": {"namespace": "p1", "uid": "u"}, "expires_at": Utc::now(), "plan": {"spec": {"services": services}, "images": {}}});
            serde_json::from_value::<Action>(action).unwrap().since()
        };
        assert_eq!(since(serde_json::json!([db("a", "postgresql", "17")])), 2);
        assert_eq!(since(serde_json::json!([db("a", "redis", "8")])), 4);
        let web = |more: &str, value: Value| { let mut w = serde_json::json!({"name": "web", "type": "container", "image": {"repository": "web"}, "port": 80}); w[more] = value; w };
        assert_eq!(since(serde_json::json!([web("replicas", 1.into())])), 2);
        assert_eq!(since(serde_json::json!([web("files", serde_json::json!([{"path": "/a", "content": ""}]))])), 4);
        assert_eq!(since(serde_json::json!([web("volumes", serde_json::json!([{"name": "a", "path": "/a", "size": "1Gi"}]))])), 4);
        assert_eq!(since(serde_json::json!([web("placement", "spot".into())])), 4);
        assert_eq!(since(serde_json::json!([web("ports", serde_json::json!([90]))])), 4);
        assert_eq!(since(serde_json::json!([web("routes", serde_json::json!([{"path": "/a", "service": "web"}]))])), 4);
        assert_eq!(since(serde_json::json!([{"name": "tidy", "type": "job", "image": {"repository": "a"}, "schedule": "0 3 * * *"}])), 4);
        assert_eq!(since(serde_json::json!([db("a", "postgresql", "17"), db("b", "postgresql", "17")])), 4);
    }

    #[test]
    fn agents_never_see_parameters() {
        let spec: Spec = serde_json::from_value(serde_json::json!({"parameters": [{"name": "A", "default": "1"}],
            "services": [{"name": "web", "type": "container", "image": {"repository": "web"}, "port": 80,
                "variables": [{"key": "A", "value": "a=${{ parameters.A }}"}]}], "stages": [{"name": "All", "services": ["web"]}]})).unwrap();
        let plan = Plan { spec, images: BTreeMap::new(), hostnames: BTreeMap::new(), values: BTreeMap::new() };
        let slot: Slot = serde_json::from_value(serde_json::json!({"namespace": "p1", "uid": "u"})).unwrap();
        let kept = serde_json::to_value(Action::RunJob { slot: slot.clone(), plan: plan.clone(), job: "x".into() }).unwrap();
        assert_eq!(kept["plan"]["spec"]["parameters"][0]["name"], "A", "stored whole, to be resolved later");
        let sent = serde_json::to_value(Action::RunJob { slot, plan, job: "x".into() }.for_agent()).unwrap();
        assert!(sent["plan"]["spec"].get("parameters").is_none(), "{sent}");
        let Action::RunJob { plan, .. } = serde_json::from_value(sent).unwrap() else { panic!() };
        assert!(plan.spec.check().iter().all(|f| f.severity != veyra_core::spec::Severity::Error), "an agent's own check passes");
    }
}
