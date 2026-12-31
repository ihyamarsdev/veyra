//! What a plan becomes: the local rules it must pass, the order of its steps and the objects for
//! each service. Nothing here talks to the cluster.
use crate::{cluster::{SERVICE_ACCOUNT, admissible}, config::Config};
use veyra_agent_protocol::{AFTER_DEPLOY, Plan, Values};
use veyra_core::{
    crypto::sha256_hex,
    policy::Memory,
    spec::{self, Container, Database, Engine, Exposure, Hook, Job, OnFailure, ProbeKind, Service, Severity, Spec, Volume},
};
use veyra_kubernetes::{APP, DEPLOYMENT_LABEL, ENVIRONMENT_LABEL, MANAGER};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use uuid::Uuid;

/// On every object, next to the environment.
pub const SERVICE_LABEL: &str = "veyra.dev/service";
/// On services whose failure is only a warning.
pub const OPTIONAL_LABEL: &str = "veyra.dev/optional";
/// On jobs that must not run beside each other.
pub const EXCLUSIVE_LABEL: &str = "veyra.dev/exclusive";
/// Version and storage of a database, which cannot change once it holds data.
pub const DATABASE_ANNOTATION: &str = "veyra.dev/database";
/// The user of the official Redis images, Debian and Alpine alike.
const REDIS_USER: i64 = 999;

/// The secrets a database cannot start without.
fn credentials(e: Engine) -> &'static [&'static str] {
    match e {
        Engine::Postgresql => &["POSTGRES_DB", "POSTGRES_USER", "POSTGRES_PASSWORD"],
        Engine::Redis => &["REDIS_PASSWORD"],
    }
}

/// Checks a plan against local rules, before anything is applied.
pub fn check(c: &Config, p: &Plan) -> Result<(), String> {
    if let Some(f) = p.spec.check().into_iter().find(|f| f.severity == Severity::Error) {
        return Err(format!("{}: {}", f.path, f.message));
    }
    let mut hosts = BTreeSet::new();
    for s in &p.spec.services {
        let name = s.name();
        let fail = |why: String| format!("{name}: {why}");
        let image = p.images.get(name).ok_or_else(|| fail("no image was given".into()))?;
        let (replicas, user, resources) = match s {
            Service::Container(s) => (s.replicas, s.run_as_user, &s.resources),
            Service::Job(s) => (1, s.run_as_user, &s.resources),
            Service::Database(s) => (1, None, &s.resources),
        };
        let limits = &resources.limits;
        admissible(c, image, replicas, user, limits.cpu, limits.memory).map_err(fail)?;
        if let Some(asked) = s.placement().filter(|a| !c.placements.contains_key(*a)) {
            let known: Vec<&str> = c.placements.keys().map(String::as_str).collect();
            return Err(fail(format!("this cluster has no placement '{asked}'{}", if known.is_empty() { String::new() } else { format!(", only {}", known.join(", ")) })));
        }
        if p.values.get(name).map_or(0, |v| v.files.len()) != s.files().len() {
            return Err(fail("the contents of its files are missing".into()));
        }
        for v in s.volumes() {
            storable(c, v.class.as_ref(), v.size).map_err(fail)?;
        }
        match s {
            Service::Container(s) if s.exposure == Exposure::Public => {
                let host = p.hostnames.get(name).ok_or_else(|| fail("no hostname was given".into()))?;
                // One label, as a wildcard certificate covers no more.
                let label = host.strip_suffix(&c.domain).and_then(|h| h.strip_suffix('.')).unwrap_or_default();
                if label.is_empty() || label.len() > 63 || !label.bytes().all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-')) || label.starts_with('-') || label.ends_with('-') {
                    return Err(fail(format!("{host} is not a name directly under {}", c.domain)));
                }
                if !hosts.insert(host) {
                    return Err(fail(format!("{host} is used twice")));
                }
            }
            Service::Database(d) => {
                storable(c, d.storage.class.as_ref(), d.storage.size).map_err(fail)?;
                let given = p.values.get(name).map(|v| &v.secrets);
                if credentials(d.engine).iter().any(|k| given.and_then(|v| v.get(*k)).is_none_or(String::is_empty)) {
                    return Err(fail("its credentials are missing".into()));
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn storable(c: &Config, class: Option<&String>, size: Memory) -> Result<(), String> {
    let default = c.storage_classes.first().ok_or("this cluster offers no storage")?;
    let class = class.unwrap_or(default);
    if !c.storage_classes.contains(class) {
        return Err(format!("storage class {class} is not allowed on this cluster"));
    }
    if size > c.max_storage {
        return Err(format!("this cluster allows up to {} storage", c.max_storage));
    }
    Ok(())
}

pub fn storage_class<'a>(c: &'a Config, asked: Option<&'a String>) -> &'a str {
    asked.or(c.storage_classes.first()).map_or("", String::as_str)
}

pub fn jobs(spec: &Spec, hook: Hook) -> impl Iterator<Item = &Job> {
    spec.services.iter().filter_map(move |s| match s { Service::Job(j) if j.hooks.contains(&hook) => Some(j), _ => None })
}

/// All ports of a container, the main one first.
pub fn ports(c: &Container) -> Vec<u16> {
    std::iter::once(c.port).chain(c.ports.iter().copied()).collect()
}

/// Where each path of a public container leads: path, service and port. The gateway takes the longest that fits.
pub fn paths(spec: &Spec, c: &Container) -> Vec<(String, String, u16)> {
    let elsewhere = c.routes.iter().filter_map(|r| match spec.service(&r.service)? {
        Service::Container(t) => Some((r.path.clone(), t.name.clone(), r.port.unwrap_or(t.port))),
        _ => None,
    });
    elsewhere.chain([("/".into(), c.name.clone(), c.port)]).collect()
}

pub fn scheduled(spec: &Spec) -> impl Iterator<Item = &Job> {
    spec.services.iter().filter_map(|s| match s { Service::Job(j) if j.schedule.is_some() => Some(j), _ => None })
}

#[derive(Clone, Copy)]
pub enum Work<'a> {
    Start(&'a Service),
    Job(&'a Job, Hook),
    /// Takes away what the plan no longer has.
    Prune,
    Verify(&'a Container),
    /// Hands a job to Kubernetes, which runs it from then on.
    Schedule(&'a Job),
}

pub struct Task<'a> {
    pub stage: &'a str,
    pub service: &'a str,
    pub work: Work<'a>,
    /// Positions of the tasks it waits for.
    pub needs: Vec<usize>,
    /// Whether its failure ends the plan.
    pub required: bool,
    /// Whether the ones waiting for it go on after its failure.
    pub lenient: bool,
}

/// The steps of a deployment (`BeforeDeploy`) or a start (`BeforeStart`), stage after stage.
pub fn tasks(spec: &Spec, hook: Hook) -> Vec<Vec<Task<'_>>> {
    let place = |name: &str| spec.stages.iter().position(|s| s.services.iter().any(|n| n == name));
    let mut placed: Vec<Vec<&Service>> = spec.stages.iter().map(|s| s.services.iter().filter_map(|n| spec.service(n)).collect()).collect();
    // A job only for starting has no stage of its own; it follows what it depends on.
    for s in spec.services.iter().filter(|s| !s.staged() && matches!(s, Service::Job(j) if j.hooks.contains(&hook))) {
        let stage = s.depends_on().iter().filter_map(|d| place(d)).max().unwrap_or(0);
        if let Some(p) = placed.get_mut(stage) {
            p.push(s);
        }
    }
    let runs = |s: &Service| !matches!(s, Service::Job(j) if !j.hooks.contains(&hook));
    let order: Vec<&str> = placed.iter().flatten().filter(|s| runs(s)).map(|s| s.name()).collect();
    let mut out: Vec<Vec<Task>> = Vec::new();
    for (stage, services) in spec.stages.iter().zip(&placed) {
        out.push(services.iter().filter(|s| runs(s)).map(|s| {
            let (work, required, lenient) = match s {
                Service::Job(j) => (Work::Job(j, hook), j.on_failure == OnFailure::Stop, j.on_failure == OnFailure::Continue),
                Service::Container(c) => (Work::Start(s), c.required, false),
                Service::Database(_) => (Work::Start(s), true, false),
            };
            // A job that sits this one out holds nobody up.
            let needs = s.depends_on().iter().filter_map(|d| order.iter().position(|n| n == d)).collect();
            Task { stage: &stage.name, service: s.name(), work, needs, required, lenient }
        }).collect());
    }
    let alone = |stage, service, work, required| Task { stage, service, work, needs: Vec::new(), required, lenient: false };
    out.push(vec![alone("Verification", "", Work::Prune, true)]);
    out.push(spec.services.iter().filter_map(|s| match s {
        Service::Container(c) if c.exposure == Exposure::Public => Some(Task {
            needs: order.iter().position(|n| *n == c.name).into_iter().collect(),
            ..alone("Verification", &c.name, Work::Verify(c), c.required)
        }),
        _ => None,
    }).collect());
    // Not before the new version is known to work.
    out.push(scheduled(spec).map(|j| alone("Verification", &j.name, Work::Schedule(j), true)).collect());
    if hook == Hook::BeforeDeploy {
        out.push(jobs(spec, Hook::AfterDeploy).map(|j| alone(AFTER_DEPLOY, &j.name, Work::Job(j, Hook::AfterDeploy), j.on_failure == OnFailure::Stop)).collect());
    }
    out
}

/// The same for the same operation, so an agent that restarted finds the job it already created.
pub fn job_name(service: &str, generation: i64, hook: Option<Hook>) -> String {
    let when = match hook {
        Some(Hook::BeforeDeploy) => "before-deploy",
        Some(Hook::AfterDeploy) => "after-deploy",
        Some(Hook::BeforeStart) => "before-start",
        Some(Hook::BeforeDelete) => "before-delete",
        None => "again",
    };
    format!("{service}-{generation}-{when}")
}

/// Where a plan with jobs for `before_delete` is kept, next to the variables, which all have a dot in their name.
pub const PLAN_KEY: &str = "plan";

/// The plan for a day on which Veyra cannot send it. The values stay behind: the jobs refer to them by name.
pub fn keepsake(p: &Plan) -> Option<String> {
    jobs(&p.spec, Hook::BeforeDelete).next()?;
    let mut p = p.clone();
    for v in p.values.values_mut().flat_map(|v| v.variables.values_mut().chain(v.secrets.values_mut()).chain(&mut v.files)) {
        v.clear();
    }
    serde_json::to_string(&p).ok()
}

/// Where a file is kept in the namespace's Secret. No variable has a dash in its name.
pub fn file_key(service: &str, index: usize) -> String {
    format!("{service}{FILE}{index}")
}
pub const FILE: &str = ".file-";

/// With a dot, which no service has in its name, so that no two volumes share one.
pub fn claim_name(service: &str, v: &Volume) -> String {
    format!("{service}.{}", v.name)
}

/// Turns services into objects.
pub struct Objects<'a> {
    pub config: &'a Config,
    pub plan: &'a Plan,
    pub environment: Uuid,
    /// Makes versions unguessable, as they depend on secret values and anyone may read a label.
    pub key: &'a str,
}

impl Objects<'_> {
    pub fn labels(&self, service: &str) -> Value {
        json!({ENVIRONMENT_LABEL: self.environment, SERVICE_LABEL: service, "app.kubernetes.io/managed-by": MANAGER})
    }

    /// Both maps of the namespace's one ConfigMap and one Secret, as `service.KEY`.
    pub fn values(&self) -> Values {
        let mut all = Values::default();
        for (service, v) in self.plan.values.iter().filter(|(s, _)| self.plan.spec.service(s).is_some()) {
            all.variables.extend(v.variables.iter().map(|(k, v)| (format!("{service}.{k}"), v.clone())));
            all.secrets.extend(v.secrets.iter().map(|(k, v)| (format!("{service}.{k}"), v.clone())));
            // Among the secrets, as a file may well contain one.
            all.secrets.extend(v.files.iter().enumerate().map(|(i, content)| (file_key(service, i), content.clone())));
        }
        all
    }

    /// Where a service has to get through to before it can do its work.
    fn targets<'a>(&self, needs: impl Iterator<Item = &'a String>) -> Vec<String> {
        needs.collect::<BTreeSet<_>>().into_iter().filter_map(|n| match self.plan.spec.service(n)? {
            Service::Database(d) => Some(format!("{n}:{}", d.engine.port())),
            Service::Container(c) => Some(format!("{n}:{}", c.port)),
            Service::Job(_) => None,
        }).collect()
    }

    /// One container under restricted Pod Security, which sees its own values only.
    fn pod(&self, name: &str, user: Option<i64>, resources: &spec::Resources, ports: &[u16], targets: &[String]) -> Value {
        let empty = Values::default();
        let v = self.plan.values.get(name).unwrap_or(&empty);
        let mut env: Vec<Value> = Vec::new();
        for k in v.variables.keys().filter(|k| !v.secrets.contains_key(*k)) {
            env.push(json!({"name": k, "valueFrom": {"configMapKeyRef": {"name": APP, "key": format!("{name}.{k}")}}}));
        }
        for k in v.secrets.keys() {
            env.push(json!({"name": k, "valueFrom": {"secretKeyRef": {"name": APP, "key": format!("{name}.{k}")}}}));
        }
        let mut container = json!({
            "name": name, "image": self.plan.images[name], "imagePullPolicy": "IfNotPresent", "resources": resources,
            "securityContext": {"allowPrivilegeEscalation": false, "capabilities": {"drop": ["ALL"]}},
        });
        if let Some(port) = ports.first() {
            container["ports"] = ports.iter().map(|p| json!({"containerPort": p, "protocol": "TCP"})).collect();
            if !v.variables.contains_key("PORT") && !v.secrets.contains_key("PORT") {
                env.push(json!({"name": "PORT", "value": port.to_string()}));
            }
        }
        container["env"] = env.into();
        let mut security = json!({"runAsNonRoot": true, "seccompProfile": {"type": "RuntimeDefault"}});
        if let Some(user) = user {
            security["runAsUser"] = user.into();
        }
        let mut pod = json!({
            "serviceAccountName": SERVICE_ACCOUNT, "automountServiceAccountToken": false, "enableServiceLinks": false,
            "securityContext": security, "containers": [container],
        });
        self.config.place(&mut pod, self.plan.spec.service(name).and_then(Service::placement));
        self.mount(name, user, &mut pod);
        if !targets.is_empty() {
            pod["initContainers"] = json!([{
                "name": "veyra-wait", "image": self.config.canary_image, "imagePullPolicy": "IfNotPresent",
                "command": ["veyra-agent", "wait"], "args": targets,
                "resources": {"requests": {"cpu": "10m", "memory": "16Mi"}, "limits": {"cpu": "100m", "memory": "64Mi"}},
                "securityContext": {"allowPrivilegeEscalation": false, "capabilities": {"drop": ["ALL"]}},
            }]);
        }
        pod
    }

    pub fn schedule(&self, j: &Job) -> Value {
        let mut job = self.job(j, "", 0);
        // Runs belong to no deployment.
        let template = json!({"metadata": {"labels": self.labels(&j.name)}, "spec": job["spec"].take()});
        json!({"metadata": {"labels": self.labels(&j.name)}, "spec": {
            "schedule": j.schedule, "timeZone": "Etc/UTC", "suspend": false, "concurrencyPolicy": "Forbid",
            // One that was missed while stopped is not made up for later.
            "startingDeadlineSeconds": 60, "successfulJobsHistoryLimit": 1, "failedJobsHistoryLimit": 1, "jobTemplate": template,
        }})
    }

    /// Files one by one, so that the rest of their folder stays as the image has it.
    fn mount(&self, name: &str, user: Option<i64>, pod: &mut Value) {
        let Some(s) = self.plan.spec.service(name) else { return };
        let (mut volumes, mut mounts) = (Vec::new(), Vec::new());
        if !s.files().is_empty() {
            let items: Vec<Value> = (0..s.files().len()).map(|i| json!({"key": file_key(name, i), "path": i.to_string()})).collect();
            volumes.push(json!({"name": "files", "secret": {"secretName": APP, "defaultMode": 0o444, "items": items}}));
            mounts.extend(s.files().iter().enumerate().map(|(i, f)| json!({"name": "files", "mountPath": f.path, "subPath": i.to_string(), "readOnly": true})));
        }
        for v in s.volumes() {
            let volume = format!("volume-{}", v.name);
            volumes.push(json!({"name": volume, "persistentVolumeClaim": {"claimName": claim_name(name, v)}}));
            mounts.push(json!({"name": volume, "mountPath": v.path}));
        }
        if !s.volumes().is_empty() {
            // The process is given this group whoever it runs as, and the disk belongs to it.
            pod["securityContext"]["fsGroup"] = user.unwrap_or(1000).into();
        }
        if !volumes.is_empty() {
            pod["volumes"] = volumes.into();
            pod["containers"][0]["volumeMounts"] = mounts.into();
        }
    }

    pub fn claim(&self, service: &str, v: &Volume) -> Value {
        json!({"apiVersion": "v1", "kind": "PersistentVolumeClaim", "metadata": {"name": claim_name(service, v), "labels": self.labels(service)}, "spec": {
            "accessModes": ["ReadWriteOnce"], "storageClassName": storage_class(self.config, v.class.as_ref()), "resources": {"requests": {"storage": v.size}},
        }})
    }

    /// A pod template labelled with its version: unchanged input gives an unchanged template, and no rollout.
    fn template(&self, name: &str, pod: Value) -> Value {
        let values = self.plan.values.get(name).map(|v| if v.files.is_empty() { json!([v.variables, v.secrets]) } else { json!([v.variables, v.secrets, v.files]) });
        let version = &sha256_hex(&format!("{}\n{pod}\n{}", self.key, json!(values)))[..16];
        json!({"metadata": {"labels": {"app": name, DEPLOYMENT_LABEL: version}}, "spec": pod})
    }

    pub fn container(&self, c: &Container) -> Value {
        let mut pod = self.pod(&c.name, c.run_as_user, &c.resources, &ports(c), &self.targets(c.depends_on.iter()));
        let container = &mut pod["containers"][0];
        for (key, words) in [("command", &c.command), ("args", &c.args)] {
            if !words.is_empty() {
                container[key] = json!(words);
            }
        }
        let tcp = spec::Probe { kind: ProbeKind::Tcp, path: None, port: None, initial_delay: None, interval: None, timeout: None, failure_threshold: None, success_threshold: None };
        let ready = c.health.readiness.as_ref().unwrap_or(&tcp);
        container["readinessProbe"] = probe(ready, c.port);
        // Four minutes to come up, as with a single application.
        container["startupProbe"] = match &c.health.startup {
            Some(p) => probe(p, c.port),
            None => probe(&spec::Probe { interval: Some(spec::Seconds(5)), failure_threshold: Some(48), success_threshold: None, ..ready.clone() }, c.port),
        };
        if let Some(p) = &c.health.liveness {
            container["livenessProbe"] = probe(p, c.port);
        }
        let mut labels = self.labels(&c.name);
        if !c.required {
            labels[OPTIONAL_LABEL] = "true".into();
        }
        // The old pod has to let go of a disk first. Explicitly without the other kind's settings, which Kubernetes filled in.
        let strategy = if c.volumes.is_empty() { json!({"type": "RollingUpdate"}) } else { json!({"type": "Recreate", "rollingUpdate": null}) };
        json!({"metadata": {"labels": labels}, "spec": {
            "strategy": strategy, "replicas": c.replicas, "progressDeadlineSeconds": 300, "revisionHistoryLimit": 2,
            "selector": {"matchLabels": {"app": c.name}}, "template": self.template(&c.name, pod),
        }})
    }

    pub fn service(&self, name: &str, ports: &[u16]) -> Value {
        let entry = |p: &u16| match ports.len() {
            1 => json!({"port": p, "targetPort": p, "protocol": "TCP"}),
            // Several have to be told apart by name.
            _ => json!({"name": format!("p{p}"), "port": p, "targetPort": p, "protocol": "TCP"}),
        };
        json!({"metadata": {"labels": self.labels(name)},
            "spec": {"type": "ClusterIP", "selector": {"app": name}, "ports": ports.iter().map(entry).collect::<Vec<_>>()}})
    }

    /// Compared before a database is applied again.
    pub fn database_shape(&self, d: &Database) -> String {
        let shape = format!("{} {} {}", d.version, d.storage.size, storage_class(self.config, d.storage.class.as_ref()));
        // PostgreSQL goes without its name, as in databases from before there were others.
        if d.engine == Engine::Postgresql { shape } else { format!("{} {shape}", d.engine.repository()) }
    }

    pub fn database(&self, d: &Database) -> Value {
        let (user, data) = match d.engine {
            Engine::Postgresql => (self.config.database_user, "/var/lib/postgresql/data"),
            Engine::Redis => (REDIS_USER, "/data"),
        };
        let mut pod = self.pod(&d.name, Some(user), &d.resources, &[], &[]);
        pod["securityContext"]["fsGroup"] = user.into();
        let container = &mut pod["containers"][0];
        container["ports"] = json!([{"containerPort": d.engine.port(), "protocol": "TCP"}]);
        container["volumeMounts"] = json!([{"name": "data", "mountPath": data}]);
        let ready = match d.engine {
            Engine::Postgresql => {
                // Below the mount, which may contain lost+found.
                container["env"].as_array_mut().expect("array").push(json!({"name": "PGDATA", "value": format!("{data}/pgdata")}));
                // Over TCP: while the image sets the database up, it listens on a socket only.
                "pg_isready -q -h 127.0.0.1 -U \"$POSTGRES_USER\" -d \"$POSTGRES_DB\""
            }
            Engine::Redis => {
                // Kubernetes puts the password in, so the object holds none. Every write is logged, to outlive a restart.
                container["args"] = json!(["redis-server", "--requirepass", "$(REDIS_PASSWORD)", "--appendonly", "yes", "--dir", data]);
                // While it still reads its data, it answers something else.
                "REDISCLI_AUTH=\"$REDIS_PASSWORD\" redis-cli -h 127.0.0.1 ping | grep -qx PONG"
            }
        };
        let check = json!({"exec": {"command": ["sh", "-c", ready]}, "periodSeconds": 3, "timeoutSeconds": 3});
        container["startupProbe"] = check.clone();
        container["startupProbe"]["failureThreshold"] = 80.into();
        container["readinessProbe"] = check;
        json!({"metadata": {"labels": self.labels(&d.name), "annotations": {DATABASE_ANNOTATION: self.database_shape(d)}}, "spec": {
            "replicas": 1, "serviceName": d.name, "revisionHistoryLimit": 2,
            "selector": {"matchLabels": {"app": d.name}}, "template": self.template(&d.name, pod),
            "volumeClaimTemplates": [{
                "metadata": {"name": "data", "labels": self.labels(&d.name)},
                "spec": {"accessModes": ["ReadWriteOnce"], "storageClassName": storage_class(self.config, d.storage.class.as_ref()), "resources": {"requests": {"storage": d.storage.size}}},
            }],
        }})
    }

    pub fn job(&self, j: &Job, name: &str, generation: i64) -> Value {
        // By the time a schedule runs everything is up, but the network may refuse a pod in its first moments.
        // So it waits for whatever it talks to, except for what may be down for good.
        let mut talks = self.plan.spec.service(&j.name).filter(|_| j.schedule.is_some()).map(Service::mentions).unwrap_or_default();
        talks.retain(|n| !matches!(self.plan.spec.service(n), Some(Service::Container(c)) if !c.required));
        let mut pod = self.pod(&j.name, j.run_as_user, &j.resources, &[], &self.targets(j.depends_on.iter().chain(&j.exclusive).chain(&talks)));
        pod["restartPolicy"] = "Never".into();
        for (key, words) in [("command", &j.command), ("args", &j.args)] {
            if !words.is_empty() {
                pod["containers"][0][key] = json!(words);
            }
        }
        let mut labels = self.labels(&j.name);
        labels[DEPLOYMENT_LABEL] = generation.to_string().into();
        if let Some(database) = &j.exclusive {
            labels[EXCLUSIVE_LABEL] = database.as_str().into();
        }
        json!({"apiVersion": "batch/v1", "kind": "Job", "metadata": {"name": name, "labels": labels}, "spec": {
            // No expiry: a finished job is how a restarted agent knows not to run it twice.
            "backoffLimit": j.retries, "activeDeadlineSeconds": j.timeout.0,
            // A retry never overlaps the attempt before it.
            "podReplacementPolicy": "Failed",
            // Karpenter moves pods to save nodes, and would end a migration halfway.
            "template": {"metadata": {"labels": {"app": j.name}, "annotations": {"karpenter.sh/do-not-disrupt": "true"}}, "spec": pod},
        }})
    }
}

fn probe(p: &spec::Probe, port: u16) -> Value {
    let port = p.port.unwrap_or(port);
    let mut out = match p.kind {
        ProbeKind::Tcp => json!({"tcpSocket": {"port": port}}),
        ProbeKind::Http => json!({"httpGet": {"path": p.path, "port": port}}),
        ProbeKind::Https => json!({"httpGet": {"path": p.path, "port": port, "scheme": "HTTPS"}}),
    };
    let seconds = |s: Option<spec::Seconds>| s.map(|s| s.0);
    for (key, value) in [
        ("initialDelaySeconds", seconds(p.initial_delay)), ("periodSeconds", Some(seconds(p.interval).unwrap_or(5))),
        ("timeoutSeconds", seconds(p.timeout)), ("failureThreshold", p.failure_threshold), ("successThreshold", p.success_threshold),
    ] {
        if let Some(value) = value {
            out[key] = value.into();
        }
    }
    out
}


#[cfg(test)]
pub mod tests {
    use super::*;
    use k8s_openapi::api::{apps::v1::{Deployment, StatefulSet}, batch::v1::Job as KubeJob};

    fn config() -> Config {
        Config {
            url: String::new(), cluster_id: Uuid::nil(), namespace: "veyra".into(), token_file: String::new(), domain: "preview.test".into(),
            scheme: "https".into(), gateway: "g".into(), gateway_namespace: "gs".into(), gateway_section: None, pool: vec!["p1".into()], provision: None, defaults: None,
            images: vec!["r.test/web".into(), "r.test/postgres".into()], max_replicas: 2,
            max_cpu: "1".to_owned().try_into().unwrap(), max_memory: "1Gi".to_owned().try_into().unwrap(),
            node_selector: Default::default(), placements: Default::default(), storage_classes: vec!["gp3".into()], max_storage: "10Gi".to_owned().try_into().unwrap(), database_user: 999,
            offline_cleanup: true, canary_image: "r.test/agent".into(), staging: vec![], gateway_address: None,
            strict: false, network_revision: String::new(),
        }
    }

    pub fn plan() -> Value {
        let image = |r: &str| format!("r.test/{r}@sha256:{}", "a".repeat(64));
        json!({
            "spec": {
                "services": [
                    {"name": "db", "type": "database", "engine": "postgresql", "version": "16", "storage": {"size": "1Gi"}},
                    {"name": "migrate", "type": "job", "image": {"from": "web"}, "hooks": ["before_deploy", "after_deploy"], "exclusive": "db", "depends_on": ["db"]},
                    {"name": "warm", "type": "job", "image": {"from": "web"}, "hooks": ["before_start"], "depends_on": ["db"], "on_failure": "continue"},
                    {"name": "web", "type": "container", "image": {"repository": "web"}, "port": 8080, "exposure": "public", "depends_on": ["db", "migrate"]},
                ],
                "stages": [{"name": "Data", "services": ["db"]}, {"name": "Init", "services": ["migrate"]}, {"name": "App", "services": ["web"]}],
            },
            "images": {"db": image("postgres"), "migrate": image("web"), "warm": image("web"), "web": image("web")},
            "hostnames": {"web": "shop-one.preview.test"},
            "values": {
                "db": {"secrets": {"POSTGRES_DB": "app", "POSTGRES_USER": "app", "POSTGRES_PASSWORD": "pw"}},
                "web": {"variables": {"MODE": "a"}, "secrets": {"DATABASE_URL": "postgres://app:pw@db/app"}},
            },
        })
    }

    fn verdict(change: impl Fn(&mut Value)) -> Result<(), String> {
        let mut v = plan();
        change(&mut v);
        check(&config(), &serde_json::from_value(v).unwrap())
    }

    #[test]
    fn local_rules_come_first() {
        assert_eq!(verdict(|_| {}), Ok(()));
        let evil = format!("evil.test/web@sha256:{}", "a".repeat(64));
        for (pointer, value, says) in [
            ("/images/web", json!(evil), "allowlist"),
            ("/images/db", json!("r.test/postgres:16"), "digest"),
            ("/images", json!({}), "no image"),
            ("/hostnames/web", json!("api.staging.test"), "directly under"),
            ("/hostnames/web", json!("a.b.preview.test"), "directly under"),
            ("/hostnames/web", json!("xpreview.test"), "directly under"),
            ("/hostnames", json!({}), "no hostname"),
            ("/spec/services/0/storage", json!({"size": "11Gi"}), "up to 10Gi"),
            ("/spec/services/0/storage", json!({"size": "1Gi", "class": "io2"}), "not allowed"),
            ("/values/db/secrets/POSTGRES_PASSWORD", json!(""), "credentials"),
            ("/spec/services/3/depends_on", json!(["nope"]), "no service 'nope'"),
        ] {
            let why = verdict(|v| *v.pointer_mut(pointer).unwrap() = value.clone()).unwrap_err();
            assert!(why.contains(says), "{pointer}: {why}");
        }
        assert!(verdict(|v| v["spec"]["services"][3]["replicas"] = 3.into()).unwrap_err().contains("replicas"));
        assert!(verdict(|v| v["spec"]["services"][3]["resources"] = json!({"limits": {"memory": "2Gi"}})).unwrap_err().contains("memory"));
        let none = Config { storage_classes: vec![], ..config() };
        assert!(check(&none, &serde_json::from_value(plan()).unwrap()).unwrap_err().contains("no storage"));
    }

    #[test]
    fn hooks_decide_which_jobs_run_and_where() {
        let p: Plan = serde_json::from_value(plan()).unwrap();
        let names = |hook| -> Vec<(String, Vec<String>)> {
            tasks(&p.spec, hook).iter().filter(|s| !s.is_empty()).map(|s| (s[0].stage.into(), s.iter().map(|t| t.service.into()).collect())).collect()
        };
        let row = |stage: &str, services: &[&str]| (stage.to_owned(), services.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert_eq!(names(Hook::BeforeDeploy), [
            row("Data", &["db"]), row("Init", &["migrate"]), row("App", &["web"]), row("Verification", &[""]), row("Verification", &["web"]), row("After deploy", &["migrate"])]);
        assert_eq!(names(Hook::BeforeStart), [row("Data", &["db", "warm"]), row("App", &["web"]), row("Verification", &[""]), row("Verification", &["web"])]);
        // On a start the migration does not run, so the application waits for the database alone.
        let start = tasks(&p.spec, Hook::BeforeStart);
        assert_eq!(start[2][0].needs, [0]);
        assert!(start[0][1].lenient && !start[0][1].required);
    }

    #[test]
    fn ports_and_paths_lead_to_their_service() {
        let mut v = plan();
        v["spec"]["services"][3]["ports"] = json!([9090]);
        v["spec"]["services"][3]["routes"] = json!([{"path": "/ws", "service": "web", "port": 9090}, {"path": "/api", "service": "api"}]);
        v["spec"]["services"].as_array_mut().unwrap().push(json!({"name": "api", "type": "container", "image": {"repository": "web"}, "port": 81}));
        v["images"]["api"] = v["images"]["web"].clone();
        let (p, c) = (serde_json::from_value::<Plan>(v).unwrap(), config());
        let o = Objects { config: &c, plan: &p, environment: Uuid::nil(), key: "k" };
        let (Some(Service::Container(web)), Some(Service::Container(api))) = (p.spec.service("web"), p.spec.service("api")) else { unreachable!() };
        let to = |path: &str, service: &str, port| (path.to_owned(), service.to_owned(), port);
        assert_eq!(paths(&p.spec, web), [to("/ws", "web", 9090), to("/api", "api", 81), to("/", "web", 8080)]);
        let names = |c: &Container| o.service(&c.name, &ports(c))["spec"]["ports"].as_array().unwrap().iter().map(|p| (p["name"].as_str().map(str::to_owned), p["port"].as_u64().unwrap())).collect::<Vec<_>>();
        assert_eq!(names(web), [(Some("p8080".into()), 8080), (Some("p9090".into()), 9090)]);
        assert_eq!(names(api), [(None, 81)]);
        let pod = &o.container(web)["spec"]["template"]["spec"]["containers"][0];
        assert_eq!(pod["ports"].as_array().unwrap().len(), 2);
        assert!(pod["env"].as_array().unwrap().contains(&json!({"name": "PORT", "value": "8080"})), "the main one");
    }

    #[test]
    fn a_service_runs_where_it_asks_to() {
        let mut v = plan();
        v["spec"]["services"][3]["placement"] = "spot".into();
        let p: Plan = serde_json::from_value(v).unwrap();
        assert!(check(&config(), &p).unwrap_err().contains("web: this cluster has no placement 'spot'"));
        let placements = serde_json::from_value(json!({"spot": {"nodeSelector": {"pool": "spot"}, "tolerations": [{"key": "spot", "operator": "Exists", "effect": "NoSchedule"}]}})).unwrap();
        let c = Config { placements, node_selector: [("kubernetes.io/arch".to_owned(), "amd64".to_owned())].into(), ..config() };
        assert_eq!(check(&c, &p), Ok(()));
        let o = Objects { config: &c, plan: &p, environment: Uuid::nil(), key: "k" };
        let (Some(Service::Container(web)), Some(Service::Database(db))) = (p.spec.service("web"), p.spec.service("db")) else { unreachable!() };
        let (web, db) = (o.container(web), o.database(db));
        let pod = |v: &Value| v["spec"]["template"]["spec"].clone();
        assert_eq!(pod(&web)["nodeSelector"], json!({"kubernetes.io/arch": "amd64", "pool": "spot"}));
        assert_eq!(pod(&web)["tolerations"], json!([{"key": "spot", "operator": "Exists", "effect": "NoSchedule"}]));
        assert_eq!((&pod(&db)["nodeSelector"], pod(&db).get("tolerations")), (&json!({"kubernetes.io/arch": "amd64"}), None), "only the one that asked");
    }

    #[test]
    fn a_schedule_starts_last_and_is_left_to_kubernetes() {
        let mut v = plan();
        v["spec"]["services"].as_array_mut().unwrap().push(json!({"name": "tidy", "type": "job", "image": {"from": "web"}, "schedule": "0 3 * * *", "command": ["tidy"],
            "variables": [{"key": "DATABASE_URL", "alias": "services.db.connection_url"}, {"key": "WEB", "value": "${{ services.web.internal_url }}/x"}]}));
        v["images"]["tidy"] = v["images"]["web"].clone();
        let (p, c) = (serde_json::from_value::<Plan>(v).unwrap(), config());
        assert_eq!(check(&c, &p), Ok(()));
        for hook in [Hook::BeforeDeploy, Hook::BeforeStart] {
            let all = tasks(&p.spec, hook);
            let at = |f: &dyn Fn(&Task) -> bool| all.iter().position(|s| s.iter().any(f)).unwrap();
            assert!(at(&|t| matches!(t.work, Work::Schedule(_))) > at(&|t| matches!(t.work, Work::Verify(_))));
            assert_eq!(all.iter().flatten().filter(|t| t.service == "tidy").count(), 1);
        }
        let o = Objects { config: &c, plan: &p, environment: Uuid::nil(), key: "k" };
        let cron: k8s_openapi::api::batch::v1::CronJob = serde_json::from_value(o.schedule(scheduled(&p.spec).next().unwrap())).unwrap();
        let run = cron.spec.job_template;
        let labels = run.metadata.unwrap().labels.unwrap();
        assert_eq!((labels[SERVICE_LABEL].as_str(), labels.contains_key(DEPLOYMENT_LABEL)), ("tidy", false));
        let pod = run.spec.unwrap().template.spec.unwrap();
        assert_eq!((pod.service_account_name.as_deref(), pod.containers[0].command.as_deref()), (Some("preview"), Some(&["tidy".to_owned()][..])));
        assert_eq!(pod.init_containers.unwrap()[0].args.as_deref(), Some(&["db:5432".to_owned(), "web:8080".to_owned()][..]), "it waits for what it names");
    }

    #[test]
    fn files_and_volumes_are_mounted() {
        let mut v = plan();
        let web = v["spec"]["services"].as_array_mut().unwrap().iter_mut().find(|s| s["name"] == "web").unwrap();
        web["files"] = json!([{"path": "/etc/app/a.conf", "content": ""}, {"path": "/b", "content": ""}]);
        web["volumes"] = json!([{"name": "uploads", "path": "/uploads", "size": "1Gi"}]);
        assert!(check(&config(), &serde_json::from_value(v.clone()).unwrap()).unwrap_err().contains("contents of its files"));
        v["values"]["web"]["files"] = json!(["hush", "b"]);
        let mut big = v.clone();
        big["spec"]["services"][3]["volumes"][0]["size"] = "11Gi".into();
        assert!(check(&config(), &serde_json::from_value(big).unwrap()).unwrap_err().contains("up to 10Gi"));
        let (p, c) = (serde_json::from_value::<Plan>(v).unwrap(), config());
        assert_eq!(check(&c, &p), Ok(()));
        let o = Objects { config: &c, plan: &p, environment: Uuid::nil(), key: "k" };
        let Some(Service::Container(web)) = p.spec.service("web") else { unreachable!() };
        let object = o.container(web);
        assert!(!object.to_string().contains("hush"));
        assert_eq!(object["spec"]["strategy"]["type"], "Recreate");
        let d: Deployment = serde_json::from_value(object).unwrap();
        let pod = d.spec.template.spec.unwrap();
        let mounts: Vec<_> = pod.containers[0].volume_mounts.iter().flatten().map(|m| (m.mount_path.as_str(), m.sub_path.as_deref(), m.read_only)).collect();
        assert_eq!(mounts, [("/etc/app/a.conf", Some("0"), Some(true)), ("/b", Some("1"), Some(true)), ("/uploads", None, None)]);
        assert_eq!(pod.volumes.unwrap()[1].persistent_volume_claim.as_ref().unwrap().claim_name, "web.uploads");
        assert_eq!(o.values().secrets["web.file-0"], "hush");
        let claim: k8s_openapi::api::core::v1::PersistentVolumeClaim = serde_json::from_value(o.claim("web", &web.volumes[0])).unwrap();
        assert_eq!((claim.metadata.name.as_deref(), claim.spec.unwrap().storage_class_name.as_deref()), (Some("web.uploads"), Some("gp3")));
    }

    #[test]
    fn objects_are_typed_correctly_and_change_only_with_their_input() {
        let version = |change: &dyn Fn(&mut Value)| {
            let mut v = plan();
            change(&mut v);
            let (p, c) = (serde_json::from_value::<Plan>(v).unwrap(), config());
            let o = Objects { config: &c, plan: &p, environment: Uuid::nil(), key: "k" };
            let Some(Service::Container(web)) = p.spec.service("web") else { unreachable!() };
            let d: Deployment = serde_json::from_value(o.container(web)).unwrap();
            d.spec.template.metadata.unwrap().labels.unwrap()[DEPLOYMENT_LABEL].clone()
        };
        let base = version(&|_| {});
        assert_eq!(base, version(&|v| v["values"]["db"]["secrets"]["POSTGRES_DB"] = "other".into()), "another service's value");
        assert_ne!(base, version(&|v| v["values"]["web"]["secrets"]["DATABASE_URL"] = "x".into()));
        assert_ne!(base, version(&|v| v["images"]["web"] = format!("r.test/web@sha256:{}", "b".repeat(64)).into()));

        let (p, c) = (serde_json::from_value::<Plan>(plan()).unwrap(), config());
        let o = Objects { config: &c, plan: &p, environment: Uuid::nil(), key: "k" };
        let (Some(Service::Database(db)), Some(Service::Job(migrate))) = (p.spec.service("db"), p.spec.service("migrate")) else { unreachable!() };
        let s: StatefulSet = serde_json::from_value(o.database(db)).unwrap();
        let pod = s.spec.template.spec.unwrap();
        assert_eq!(pod.security_context.unwrap().fs_group, Some(999));
        assert!(pod.containers[0].env.iter().flatten().filter(|e| e.value.is_some()).all(|e| e.name == "PGDATA"), "values come from the secret");
        let j: KubeJob = serde_json::from_value(o.job(migrate, &job_name("migrate", 7, Some(Hook::BeforeDeploy)), 7)).unwrap();
        assert_eq!(j.metadata.name.as_deref(), Some("migrate-7-before-deploy"));
        assert_eq!(j.metadata.labels.unwrap()[EXCLUSIVE_LABEL], "db");
        assert_eq!(j.spec.as_ref().unwrap().template.metadata.as_ref().unwrap().annotations.as_ref().unwrap()["karpenter.sh/do-not-disrupt"], "true");
        let wait = &j.spec.unwrap().template.spec.unwrap().init_containers.unwrap()[0];
        assert_eq!(wait.args.as_deref(), Some(&["db:5432".to_owned()][..]), "named twice, waited for once");
        assert_eq!(o.values().secrets.keys().collect::<Vec<_>>(), ["db.POSTGRES_DB", "db.POSTGRES_PASSWORD", "db.POSTGRES_USER", "web.DATABASE_URL"]);
        // Redis beside it, with its own user, port and password.
        let mut v = plan();
        v["spec"]["services"].as_array_mut().unwrap().push(json!({"name": "cache", "type": "database", "engine": "redis", "version": "8", "storage": {"size": "1Gi"}}));
        v["spec"]["services"][1]["depends_on"] = json!(["db", "cache"]);
        v["spec"]["stages"][0]["services"] = json!(["db", "cache"]);
        v["images"]["cache"] = v["images"]["db"].clone();
        assert!(check(&config(), &serde_json::from_value(v.clone()).unwrap()).unwrap_err().contains("credentials"));
        v["values"]["cache"] = json!({"secrets": {"REDIS_PASSWORD": "hush"}});
        let both: Plan = serde_json::from_value(v).unwrap();
        assert_eq!(check(&config(), &both), Ok(()));
        let two = Objects { plan: &both, ..o };
        let (Some(Service::Database(cache)), Some(Service::Job(migrate2))) = (both.spec.service("cache"), both.spec.service("migrate")) else { unreachable!() };
        let object = two.database(cache);
        assert!(!object.to_string().contains("hush"), "values come from the secret");
        let s: StatefulSet = serde_json::from_value(object).unwrap();
        let pod = s.spec.template.spec.unwrap();
        assert_eq!((pod.security_context.unwrap().run_as_user, pod.containers[0].ports.as_ref().unwrap()[0].container_port), (Some(REDIS_USER), 6379));
        assert_eq!((two.database_shape(cache), two.database_shape(db)), ("redis 8 1Gi gp3".into(), "16 1Gi gp3".into()));
        assert_eq!(two.job(migrate2, "j", 7)["spec"]["template"]["spec"]["initContainers"][0]["args"], json!(["cache:6379", "db:5432"]));
        // Databases and jobs too: every image has to match its node.
        let c = Config { node_selector: [("kubernetes.io/arch".to_owned(), "amd64".to_owned())].into(), ..config() };
        let o = Objects { config: &c, ..o };
        for object in [o.database(db), o.job(migrate, "j", 7)] {
            assert_eq!(object["spec"]["template"]["spec"]["nodeSelector"], json!({"kubernetes.io/arch": "amd64"}));
        }
        // Kubernetes adds up to 11 characters for a pod, within 63.
        assert!(job_name(&"x".repeat(30), 999_999, Some(Hook::BeforeDelete)).len() <= 52);
    }
}
