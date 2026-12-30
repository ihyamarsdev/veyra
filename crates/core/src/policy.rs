//! Layered policy: organization -> project -> application -> environment.
//! A child may tighten what its parents allow, never widen it.
use crate::{Error, Result, naming};
use chrono::Duration;
use serde::{Deserialize, Serialize};
use std::{fmt, str::FromStr};
use utoipa::ToSchema;

/// A duration written as `30m`, `24h` or `7d`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, ToSchema)]
#[serde(try_from = "String", into = "String")]
#[schema(value_type = String, example = "24h")]
pub struct Ttl(i64);

impl Ttl {
    pub const fn hours(h: i64) -> Self {
        Self(h * 3600)
    }
    pub fn duration(self) -> Duration {
        Duration::seconds(self.0)
    }
}

impl FromStr for Ttl {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        let bad = || format!("invalid duration '{s}', expected for example 30m, 24h or 7d");
        let unit = match s.chars().last() {
            Some('m') => 60,
            Some('h') => 3600,
            Some('d') => 86400,
            _ => return Err(bad()),
        };
        let n: u32 = s[..s.len() - 1].parse().map_err(|_| bad())?;
        // Ten years keeps every later date calculation in range.
        match i64::from(n) * unit {
            secs @ 60..=315_360_000 => Ok(Self(secs)),
            _ => Err(bad()),
        }
    }
}
impl TryFrom<String> for Ttl {
    type Error = String;
    fn try_from(s: String) -> Result<Self, String> {
        s.parse()
    }
}
impl From<Ttl> for String {
    fn from(t: Ttl) -> Self {
        t.to_string()
    }
}
impl fmt::Display for Ttl {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        if self.0 % 3600 == 0 { write!(f, "{}h", self.0 / 3600) } else { write!(f, "{}m", self.0 / 60) }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, ToSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Policy {
    pub enabled: Option<bool>,
    pub triggers: Triggers,
    pub lifecycle: Lifecycle,
    pub resources: Resources,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, ToSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Triggers {
    pub pull_request: Option<Toggle>,
    pub branch: Option<BranchTrigger>,
    pub workflow: Option<Toggle>,
    pub manual: Option<Toggle>,
    pub scheduled: Option<ScheduledTrigger>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Toggle {
    pub enabled: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct BranchTrigger {
    pub enabled: bool,
    /// Globs; a branch must match one of these. Empty matches nothing.
    #[serde(default)]
    pub include: Vec<String>,
    /// Globs; added to the excludes of every parent.
    #[serde(default)]
    pub exclude: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ScheduledTrigger {
    pub enabled: bool,
    /// Five-field cron expression, UTC.
    #[serde(default)]
    pub cron: String,
    #[serde(default)]
    pub branch: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, ToSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Lifecycle {
    pub default_ttl: Option<Ttl>,
    pub max_ttl: Option<Ttl>,
    pub cleanup_on_expiration: Option<bool>,
    pub cleanup_on_pr_close: Option<bool>,
    pub cleanup_on_branch_delete: Option<bool>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, ToSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Resources {
    pub defaults: ContainerResources,
    pub quota: Quota,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, ToSchema)]
#[serde(default, deny_unknown_fields)]
pub struct ContainerResources {
    pub requests: Amounts,
    pub limits: Amounts,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, ToSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Amounts {
    pub cpu: Option<Cpu>,
    pub memory: Option<Memory>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Quota {
    #[serde(rename = "requests.cpu")]
    pub requests_cpu: Option<Cpu>,
    #[serde(rename = "requests.memory")]
    pub requests_memory: Option<Memory>,
    #[serde(rename = "limits.cpu")]
    pub limits_cpu: Option<Cpu>,
    #[serde(rename = "limits.memory")]
    pub limits_memory: Option<Memory>,
    pub pods: Option<u32>,
}

impl Quota {
    /// Whether it can be the quota of a namespace whose administrators allow up to `max`.
    pub fn within(&self, max: &Quota) -> Result<(), String> {
        fn fits<T: PartialOrd + fmt::Display>(what: &str, given: Option<T>, max: Option<T>) -> Result<T, String> {
            let given = given.ok_or(format!("give the {what}"))?;
            match max {
                Some(max) if given > max => Err(format!("the {what} can be at most {max} on this cluster")),
                _ => Ok(given),
            }
        }
        let cpu = fits("requested CPU", self.requests_cpu, max.requests_cpu)? > fits("CPU limit", self.limits_cpu, max.limits_cpu)?;
        let memory = fits("requested memory", self.requests_memory, max.requests_memory)? > fits("memory limit", self.limits_memory, max.limits_memory)?;
        if cpu || memory {
            return Err("what is requested cannot be more than the limit".into());
        }
        if self.pods.is_some() {
            return Err("the number of pods is set where the agent is installed".into());
        }
        Ok(())
    }
}

macro_rules! quantity {
    ($name:ident, $example:literal, $parse:expr, $print:expr) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, ToSchema)]
        #[serde(try_from = "String", into = "String")]
        #[schema(value_type = String, example = $example)]
        pub struct $name(pub i64);
        impl TryFrom<String> for $name {
            type Error = String;
            fn try_from(s: String) -> Result<Self, String> {
                let parse: fn(&str) -> Option<i64> = $parse;
                parse(&s).filter(|v| *v > 0).map(Self).ok_or(format!("invalid quantity '{s}'"))
            }
        }
        impl From<$name> for String {
            fn from(v: $name) -> String {
                let print: fn(i64) -> String = $print;
                print(v.0)
            }
        }
        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str(&String::from(*self))
            }
        }
    };
}

quantity!(
    Cpu,
    "500m",
    |s| match s.strip_suffix('m') {
        Some(n) => n.parse().ok(),
        None => s.parse::<f64>().ok().filter(|v| (0.0..1e6).contains(v)).map(|v| (v * 1000.0).round() as i64),
    },
    |v| format!("{v}m")
);
quantity!(
    Memory,
    "512Mi",
    |s| {
        let at = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
        let unit: i64 = match &s[at..] {
            "" => 1,
            "Ki" => 1 << 10,
            "Mi" => 1 << 20,
            "Gi" => 1 << 30,
            "Ti" => 1 << 40,
            "k" => 1_000,
            "M" => 1_000_000,
            "G" => 1_000_000_000,
            _ => return None,
        };
        s[..at].parse::<i64>().ok()?.checked_mul(unit)
    },
    |v| match v {
        v if v % (1 << 30) == 0 => format!("{}Gi", v >> 30),
        v if v % (1 << 20) == 0 => format!("{}Mi", v >> 20),
        v => v.to_string(),
    }
);

/// The policy in force after merging every layer; nothing is optional any more.
#[derive(Clone, Debug)]
pub struct Resolved {
    pub enabled: bool,
    pub pull_request: bool,
    pub branch: BranchTrigger,
    pub workflow: bool,
    pub manual: bool,
    pub scheduled: ScheduledTrigger,
    pub default_ttl: Ttl,
    pub max_ttl: Ttl,
    pub cleanup_on_expiration: bool,
    pub cleanup_on_pr_close: bool,
    pub cleanup_on_branch_delete: bool,
    pub requests: (Cpu, Memory),
    pub limits: (Cpu, Memory),
    pub quota_requests: (Cpu, Memory),
    pub quota_limits: (Cpu, Memory),
    pub quota_pods: u32,
}

const GI: i64 = 1 << 30;
const MI: i64 = 1 << 20;

impl Default for Resolved {
    fn default() -> Self {
        Self {
            enabled: true,
            // CI deploys pull requests; webhooks doing it too is a choice.
            pull_request: false,
            branch: BranchTrigger { enabled: true, ..Default::default() },
            workflow: true,
            manual: true,
            scheduled: ScheduledTrigger::default(),
            default_ttl: Ttl::hours(24),
            max_ttl: Ttl::hours(168),
            cleanup_on_expiration: true,
            cleanup_on_pr_close: true,
            cleanup_on_branch_delete: true,
            requests: (Cpu(100), Memory(128 * MI)),
            limits: (Cpu(500), Memory(512 * MI)),
            quota_requests: (Cpu(4000), Memory(8 * GI)),
            quota_limits: (Cpu(8000), Memory(16 * GI)),
            quota_pods: 20,
        }
    }
}

fn matches_any(globs: &[String], value: &str) -> bool {
    globs.iter().any(|g| glob_match(g, value))
}

pub fn glob_match(glob: &str, value: &str) -> bool {
    globset::GlobBuilder::new(glob)
        .literal_separator(true)
        .build()
        .is_ok_and(|g| g.compile_matcher().is_match(value))
}

pub fn validate_glob(glob: &str) -> Result<()> {
    globset::Glob::new(glob).map(drop).map_err(|e| Error::invalid(e.to_string()))
}

impl Resolved {
    /// Merges layers from the organization down to the most specific one.
    /// The organization layer sets the ceiling; there is no parent above it to exceed.
    pub fn new(layers: &[&Policy]) -> Self {
        let mut r = Self::default();
        for (depth, p) in layers.iter().enumerate() {
            r.apply(p, depth == 0);
        }
        // Clamp last, so a parent tightened after its children were saved still wins.
        r.default_ttl = r.default_ttl.min(r.max_ttl);
        r.limits.0 = r.limits.0.min(r.quota_limits.0);
        r.limits.1 = r.limits.1.min(r.quota_limits.1);
        r.requests.0 = r.requests.0.min(r.quota_requests.0).min(r.limits.0);
        r.requests.1 = r.requests.1.min(r.quota_requests.1).min(r.limits.1);
        r
    }

    fn apply(&mut self, p: &Policy, top: bool) {
        // `true` from a parent is only a default; `false` is final.
        let narrow = |cur: &mut bool, new: Option<bool>| *cur = *cur && new.unwrap_or(true);
        narrow(&mut self.enabled, p.enabled);
        let pull_request = p.triggers.pull_request.as_ref().map(|t| t.enabled);
        // Off unless the organization turns it on; below that, like the others.
        if top { self.pull_request = pull_request.unwrap_or(self.pull_request) } else { narrow(&mut self.pull_request, pull_request) }
        narrow(&mut self.workflow, p.triggers.workflow.as_ref().map(|t| t.enabled));
        narrow(&mut self.manual, p.triggers.manual.as_ref().map(|t| t.enabled));
        if let Some(b) = &p.triggers.branch {
            self.branch.enabled &= b.enabled;
            if !b.include.is_empty() {
                self.branch.include = b.include.clone();
            }
            self.branch.exclude.extend(b.exclude.iter().cloned());
        }
        if let Some(s) = &p.triggers.scheduled {
            self.scheduled = s.clone();
        }

        fn set<T: Copy>(cur: &mut T, new: Option<T>) {
            *cur = new.unwrap_or(*cur);
        }
        let l = &p.lifecycle;
        set(&mut self.default_ttl, l.default_ttl);
        set(&mut self.cleanup_on_expiration, l.cleanup_on_expiration);
        set(&mut self.cleanup_on_pr_close, l.cleanup_on_pr_close);
        set(&mut self.cleanup_on_branch_delete, l.cleanup_on_branch_delete);
        let d = &p.resources.defaults;
        set(&mut self.requests.0, d.requests.cpu);
        set(&mut self.requests.1, d.requests.memory);
        set(&mut self.limits.0, d.limits.cpu);
        set(&mut self.limits.1, d.limits.memory);

        fn cap<T: Copy + Ord>(cur: &mut T, new: Option<T>, top: bool) {
            if let Some(n) = new {
                *cur = if top { n } else { n.min(*cur) };
            }
        }
        let q = &p.resources.quota;
        cap(&mut self.max_ttl, l.max_ttl, top);
        cap(&mut self.quota_requests.0, q.requests_cpu, top);
        cap(&mut self.quota_requests.1, q.requests_memory, top);
        cap(&mut self.quota_limits.0, q.limits_cpu, top);
        cap(&mut self.quota_limits.1, q.limits_memory, top);
        cap(&mut self.quota_pods, q.pods, top);
    }

    pub fn allows_branch(&self, branch: &str) -> bool {
        self.branch.enabled
            && matches_any(&self.branch.include, branch)
            && !matches_any(&self.branch.exclude, branch)
    }

    pub fn ttl(&self, requested: Option<Ttl>) -> Result<Ttl> {
        let ttl = requested.unwrap_or(self.default_ttl);
        if ttl > self.max_ttl {
            return Err(Error::invalid(format!("ttl {ttl} exceeds the maximum of {}", self.max_ttl)));
        }
        Ok(ttl)
    }
}

/// Rejects a policy that asks for more than its parents allow.
pub fn check_child(parents: &[&Policy], child: &Policy) -> Result<()> {
    let t = &child.triggers;
    if let Some(b) = &t.branch {
        b.include.iter().chain(&b.exclude).try_for_each(|g| validate_glob(g))?;
    }
    if let Some(s) = t.scheduled.as_ref().filter(|s| s.enabled) {
        if s.cron.split_whitespace().count() != 5 {
            return Err(Error::invalid("scheduled.cron must have five fields"));
        }
        if s.branch.as_deref().is_some_and(|b| !naming::is_branch(b)) {
            return Err(Error::invalid("scheduled.branch is not a valid branch name"));
        }
    }
    if let (Some(d), Some(m)) = (child.lifecycle.default_ttl, child.lifecycle.max_ttl)
        && d > m
    {
        return Err(Error::invalid("default_ttl exceeds max_ttl"));
    }
    if parents.is_empty() {
        return Ok(());
    }
    let max = Resolved::new(parents);
    fn within<T: Ord + fmt::Display>(name: &str, child: Option<T>, max: T) -> Result<()> {
        match child {
            Some(c) if c > max => Err(Error::invalid(format!("{name} {c} exceeds the parent maximum of {max}"))),
            _ => Ok(()),
        }
    }
    let (l, q, d) = (&child.lifecycle, &child.resources.quota, &child.resources.defaults);
    within("max_ttl", l.max_ttl, max.max_ttl)?;
    within("default_ttl", l.default_ttl, max.max_ttl)?;
    within("quota requests.cpu", q.requests_cpu, max.quota_requests.0)?;
    within("quota requests.memory", q.requests_memory, max.quota_requests.1)?;
    within("quota limits.cpu", q.limits_cpu, max.quota_limits.0)?;
    within("quota limits.memory", q.limits_memory, max.quota_limits.1)?;
    within("quota pods", q.pods, max.quota_pods)?;
    within("requests.cpu", d.requests.cpu, max.quota_requests.0)?;
    within("requests.memory", d.requests.memory, max.quota_requests.1)?;
    within("limits.cpu", d.limits.cpu, max.quota_limits.0)?;
    within("limits.memory", d.limits.memory, max.quota_limits.1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_namespace_stays_within_what_the_cluster_allows() {
        let quota = |rc: &str, rm: &str, lc: &str, lm: &str| -> Quota { serde_json::from_value(serde_json::json!({"requests.cpu": rc, "requests.memory": rm, "limits.cpu": lc, "limits.memory": lm})).unwrap() };
        let max = quota("2", "4Gi", "6", "8Gi");
        assert_eq!(quota("2000m", "4096Mi", "6", "8Gi").within(&max), Ok(()));
        for (q, why) in [(quota("1", "2Gi", "7", "4Gi"), "CPU limit can be at most 6000m"), (quota("1", "2Gi", "3", "9Gi"), "memory limit can be at most 8Gi"), (quota("2", "2Gi", "1", "4Gi"), "more than the limit"),
            (Quota { limits_cpu: None, ..max.clone() }, "give the CPU limit"), (Quota { pods: Some(1), ..max.clone() }, "number of pods")] {
            assert!(q.within(&max).unwrap_err().contains(why), "{q:?}");
        }
    }

    use serde_json::json;

    fn p(v: serde_json::Value) -> Policy {
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn child_tightens_but_never_widens() {
        let org = p(json!({"lifecycle": {"max_ttl": "48h"}, "resources": {"quota": {"limits.cpu": "2"}},
            "triggers": {"manual": {"enabled": false}, "branch": {"enabled": true, "include": ["**"], "exclude": ["main"]}}}));
        let app = p(json!({"lifecycle": {"max_ttl": "100h", "default_ttl": "72h"}, "resources": {"quota": {"limits.cpu": "9"},
            "defaults": {"limits": {"cpu": "4"}}},
            "triggers": {"manual": {"enabled": true}, "branch": {"enabled": true, "include": ["feature/**", "main"]}}}));
        let r = Resolved::new(&[&org, &app]);
        assert_eq!((r.max_ttl, r.default_ttl), (Ttl::hours(48), Ttl::hours(48)));
        assert_eq!((r.quota_limits.0, r.limits.0), (Cpu(2000), Cpu(2000)));
        assert!(!r.manual);
        assert!(r.allows_branch("feature/a/b") && !r.allows_branch("main") && !r.allows_branch("fix/x"));
        assert!(check_child(&[&org], &app).is_err());
        assert!(check_child(&[&org], &p(json!({"lifecycle": {"max_ttl": "24h"}}))).is_ok());
        assert!(r.ttl(Some(Ttl::hours(49))).is_err());
    }

    #[test]
    fn organization_may_raise_the_platform_default() {
        let org = p(json!({"lifecycle": {"max_ttl": "720h"}}));
        assert_eq!(Resolved::new(&[&org]).max_ttl, Ttl::hours(720));
    }

    #[test]
    fn webhooks_deploy_pull_requests_only_where_the_organization_says_so() {
        let on = |v: bool| p(json!({"triggers": {"pull_request": {"enabled": v}}}));
        for (layers, wanted) in [(vec![], false), (vec![p(json!({})), on(true)], false), (vec![on(true), p(json!({}))], true), (vec![on(true), on(false)], false)] {
            assert_eq!(Resolved::new(&layers.iter().collect::<Vec<_>>()).pull_request, wanted, "{layers:?}");
        }
    }

    #[test]
    fn no_include_means_no_branch() {
        assert!(!Resolved::default().allows_branch("feature/x"));
    }

    #[test]
    fn parses_units() {
        assert_eq!("7d".parse::<Ttl>().unwrap(), Ttl::hours(168));
        for bad in ["", "h", "0h", "-1h", "5", "5w", "99999999d", "1é"] {
            assert!(bad.parse::<Ttl>().is_err(), "{bad}");
        }
        assert_eq!(Cpu::try_from("0.5".to_string()).unwrap(), Cpu(500));
        assert_eq!(Memory::try_from("8Gi".to_string()).unwrap(), Memory(8 * GI));
        assert!(Memory::try_from("8Zi".to_string()).is_err());
        assert!(serde_json::from_value::<Policy>(json!({"lifecyle": {}})).is_err());
    }
}
