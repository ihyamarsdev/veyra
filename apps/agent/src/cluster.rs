//! Everything the agent does to Kubernetes, all of it inside pool namespaces.
use crate::{config::Config, plan::SERVICE_LABEL, provision::Wanted};
use anyhow::{Context, Result, anyhow, bail};
use base64::{Engine, prelude::BASE64_STANDARD};
use veyra_agent_protocol::{Slot, SlotReport, Workload, hostname, pinned_image};
use veyra_core::policy::{Cpu, Memory, Quota};
use veyra_kubernetes::{APP, AppSpec, ENVIRONMENT_LABEL, MANAGER, Rollout, apply, deployment, opaque, rollout, service};
use k8s_openapi::api::{
    apps::v1::{Deployment, StatefulSet},
    batch::v1::{CronJob, Job},
    core::v1::{ConfigMap, Namespace, PersistentVolumeClaim, Pod, ResourceQuota, Secret, Service},
};
use kube::{
    Api, Client, ResourceExt,
    api::{ApiResource, DeleteParams, DynamicObject, ListParams, Patch, PatchParams},
};
use serde_json::{Value, json};
use std::{collections::BTreeMap, time::Duration};
use tokio::time::{Instant, sleep};
use uuid::Uuid;

/// Set by the chart on each pool namespace, and protected there.
pub const POOL_LABEL: &str = "veyra.dev/preview-pool";
/// Also created by the chart; it has no permissions.
pub const SERVICE_ACCOUNT: &str = "preview";

pub struct Cluster {
    pub client: Client,
    pub config: Config,
    /// Namespaces of the pool that were made on request.
    pub made: std::sync::RwLock<Wanted>,
}

pub fn routes(client: &Client, namespace: &str) -> Api<DynamicObject> {
    let kind = ApiResource {
        group: "gateway.networking.k8s.io".into(),
        version: "v1".into(),
        api_version: "gateway.networking.k8s.io/v1".into(),
        kind: "HTTPRoute".into(),
        plural: "httproutes".into(),
    };
    Api::namespaced_with(client.clone(), namespace, &kind)
}

/// Checks a workload against local rules, before anything is applied.
pub fn check(c: &Config, w: &Workload) -> Result<(), String> {
    if w.port == 0 {
        return Err("a port is 1 to 65535".into());
    }
    let limits = (Cpu::try_from(w.limits.cpu.clone())?, Memory::try_from(w.limits.memory.clone())?);
    admissible(c, &w.image, w.replicas, w.run_as_user, Some(limits.0), Some(limits.1))
}

/// What holds for every container, whatever it is for. Without a limit the namespace's default applies.
pub fn admissible(c: &Config, image: &str, replicas: u32, user: Option<i64>, cpu: Option<Cpu>, memory: Option<Memory>) -> Result<(), String> {
    let (registry, repository) = pinned_image(image).ok_or("the image is not pinned by digest")?;
    let name = format!("{registry}/{repository}");
    if !c.images.contains(&name) && c.canary_image != image {
        return Err(format!("{name} is not on this cluster's allowlist"));
    }
    if replicas == 0 || replicas > c.max_replicas {
        return Err(format!("this cluster allows 1 to {} replicas", c.max_replicas));
    }
    if user.is_some_and(|u| u < 1) {
        return Err("root is not allowed".into());
    }
    if cpu.is_some_and(|v| v > c.max_cpu) || memory.is_some_and(|v| v > c.max_memory) {
        return Err(format!("this cluster allows up to {} CPU and {} memory per container", c.max_cpu, c.max_memory));
    }
    Ok(())
}

impl Cluster {
    pub fn api<K: kube::Resource<Scope = k8s_openapi::NamespaceResourceScope, DynamicType = ()>>(&self, ns: &str) -> Api<K> {
        Api::namespaced(self.client.clone(), ns)
    }

    pub fn pool(&self) -> Vec<String> {
        self.config.pool.iter().cloned().chain(self.made.read().expect("lock").namespaces.iter().cloned()).collect()
    }

    pub async fn slots(&self) -> Vec<SlotReport> {
        let mut out = Vec::new();
        for name in &self.pool() {
            let (uid, quota, problem) = match self.inspect(name).await {
                Ok((uid, quota)) => (uid, Some(quota), None),
                Err(e) => (String::new(), None, Some(format!("{e:#}"))),
            };
            let asked = self.made.read().expect("lock").quotas.get(name).cloned();
            out.push(SlotReport { namespace: name.clone(), uid, problem, made: !self.config.pool.contains(name), quota, asked });
        }
        out
    }

    pub async fn inspect(&self, name: &str) -> Result<(String, Quota)> {
        let ns = Api::<Namespace>::all(self.client.clone()).get(name).await.context("reading the namespace")?;
        let label = |k: &str| ns.labels().get(k).map(String::as_str);
        if ns.metadata.deletion_timestamp.is_some() {
            bail!("the namespace is being deleted");
        }
        if label(POOL_LABEL) != Some("true") {
            bail!("the label {POOL_LABEL} is missing");
        }
        if label("pod-security.kubernetes.io/enforce") != Some("restricted") {
            bail!("Pod Security is not set to restricted");
        }
        let hard = self.api::<ResourceQuota>(name).get("veyra").await.context("reading the quota")?.spec.and_then(|s| s.hard).unwrap_or_default();
        // One that is not set, or not understood, limits nothing as far as anyone can tell.
        let of = |key: &str| hard.get(key).map(|q| q.0.clone());
        let quota = Quota {
            requests_cpu: of("requests.cpu").and_then(|q| q.try_into().ok()),
            requests_memory: of("requests.memory").and_then(|q| q.try_into().ok()),
            limits_cpu: of("limits.cpu").and_then(|q| q.try_into().ok()),
            limits_memory: of("limits.memory").and_then(|q| q.try_into().ok()),
            pods: None,
        };
        Ok((ns.metadata.uid.context("namespace without uid")?, quota))
    }

    /// The namespace is in the pool and still the one that was leased.
    pub async fn confirm(&self, slot: &Slot) -> Result<(), String> {
        if !self.pool().contains(&slot.namespace) {
            return Err(format!("{} is not a pool namespace", slot.namespace));
        }
        let (uid, _) = self.inspect(&slot.namespace).await.map_err(|e| format!("{}: {e:#}", slot.namespace))?;
        if uid == slot.uid { Ok(()) } else { Err(format!("{} was recreated since it was leased", slot.namespace)) }
    }

    /// Whether nothing in the namespace belongs to anyone else.
    pub async fn owned(&self, ns: &str, env: Uuid) -> Result<(), String> {
        let all = ListParams::default();
        let labels = async {
            let mut l: Vec<BTreeMap<String, String>> = Vec::new();
            l.extend(self.api::<Deployment>(ns).list(&all).await?.iter().map(|o| o.labels().clone()));
            l.extend(self.api::<StatefulSet>(ns).list(&all).await?.iter().map(|o| o.labels().clone()));
            l.extend(self.api::<Job>(ns).list(&all).await?.iter().map(|o| o.labels().clone()));
            l.extend(self.schedules(ns).await?.iter().map(|o| o.labels().clone()));
            l.extend(self.api::<PersistentVolumeClaim>(ns).list(&all).await?.iter().map(|o| o.labels().clone()));
            anyhow::Ok(l)
        };
        let labels = labels.await.map_err(|e| format!("{e:#}"))?;
        let env = env.to_string();
        let other = labels.iter().map(|l| l.get(ENVIRONMENT_LABEL)).find(|o| *o != Some(&env));
        match other {
            None => Ok(()),
            Some(o) => Err(format!("{ns} contains a workload of {}", o.map_or("an unknown owner", String::as_str))),
        }
    }

    pub async fn deploy(&self, slot: &Slot, env: Uuid, generation: i64, w: &Workload) -> Result<()> {
        let ns = slot.namespace.as_str();
        let owner = json!({ENVIRONMENT_LABEL: env, SERVICE_LABEL: APP, "app.kubernetes.io/managed-by": MANAGER});
        let mut objects = [json!({"data": w.variables}), opaque(&w.secrets), service(w.port)];
        for o in &mut objects {
            o["metadata"]["labels"] = owner.clone();
        }
        let [variables, secrets, service] = objects;
        apply(&self.api::<ConfigMap>(ns), APP, variables).await?;
        apply(&self.api::<Secret>(ns), APP, secrets).await?;
        let amounts = |a: &veyra_agent_protocol::Amounts| json!({"cpu": a.cpu, "memory": a.memory});
        let mut d = deployment(&AppSpec {
            number: generation,
            image: &w.image,
            port: w.port,
            replicas: w.replicas,
            health_path: w.health_path.as_deref(),
            run_as_user: w.run_as_user,
            command: &w.command,
            requests: amounts(&w.requests),
            limits: amounts(&w.limits),
            service_account: SERVICE_ACCOUNT,
            pull_secret: false,
        });
        self.config.place(&mut d["spec"]["template"]["spec"], None);
        d["metadata"]["labels"] = owner.clone();
        apply(&self.api::<Deployment>(ns), APP, d).await?;
        apply(&self.api::<Service>(ns), APP, service).await?;
        self.apply_route(ns, APP, owner, &hostname(env, &self.config.domain), &[("/".into(), APP.into(), 80)]).await
    }

    /// `paths` tell which service and port get what is under each.
    pub async fn apply_route(&self, ns: &str, name: &str, labels: Value, host: &str, paths: &[(String, String, u16)]) -> Result<()> {
        let c = &self.config;
        let mut parent = json!({"name": c.gateway, "namespace": c.gateway_namespace});
        if let Some(section) = &c.gateway_section {
            parent["sectionName"] = section.as_str().into();
        }
        let rule = |(path, service, port): &(String, String, u16)| json!({"matches": [{"path": {"type": "PathPrefix", "value": path}}], "backendRefs": [{"name": service, "port": port}]});
        let route = json!({
            "apiVersion": "gateway.networking.k8s.io/v1", "kind": "HTTPRoute",
            "metadata": {"name": name, "labels": labels},
            "spec": {
                "parentRefs": [parent],
                "hostnames": [host],
                "rules": paths.iter().map(rule).collect::<Vec<_>>(),
            },
        });
        routes(&self.client, ns)
            .patch(name, &PatchParams::apply(MANAGER).force(), &Patch::Apply(&route))
            .await
            .context("applying the route")?;
        Ok(())
    }

    /// `Err(Ok(why))` means the application is at fault, `Err(Err(_))` the cluster.
    pub async fn settled(&self, ns: &str, limit: Duration) -> Result<(), Result<String>> {
        let started = Instant::now();
        loop {
            match rollout(&self.client, ns, APP).await.map_err(Err)? {
                Rollout::Ready => break,
                Rollout::Failed(why) => return Err(Ok(why)),
                Rollout::Missing => return Err(Err(anyhow!("the deployment disappeared"))),
                Rollout::Progressing if started.elapsed() > limit => return Err(Ok("timed out waiting for the application".into())),
                Rollout::Progressing => sleep(Duration::from_secs(1)).await,
            }
        }
        // A healthy pod nobody can reach is not a preview.
        self.route_accepted(ns, APP).await.map_err(Ok)
    }

    pub async fn route_accepted(&self, ns: &str, name: &str) -> Result<(), String> {
        let started = Instant::now();
        loop {
            let why = match routes(&self.client, ns).get(name).await {
                Ok(route) => match accepted(&route.data) {
                    Ok(()) => return Ok(()),
                    Err(why) => why,
                },
                Err(e) => e.to_string(),
            };
            if started.elapsed() > Duration::from_secs(60) {
                return Err(format!("the gateway did not accept the route: {why}"));
            }
            sleep(Duration::from_secs(1)).await;
        }
    }

    pub async fn status(&self, ns: &str, env: Uuid) -> Result<Value> {
        let quota = self.api::<ResourceQuota>(ns).get_opt("veyra").await?.and_then(|q| q.status).unwrap_or_default();
        let (rollout, services) = self.rollouts(ns, env).await?;
        let mut services = json!(services);
        for (name, state) in self.last_runs(ns, env).await? {
            services[name] = state;
        }
        Ok(json!({"rollout": rollout, "services": services, "usage": {"used": quota.used, "hard": quota.hard}}))
    }

    /// Logs of one service or job, or of everything.
    pub async fn logs(&self, ns: &str, service: Option<&str>, lines: i64) -> Result<Value> {
        let selector = service.map_or("app".to_owned(), |s| format!("app={s}"));
        let pods = self.tail(ns, &selector, lines).await?;
        Ok(pods.into_iter().map(|(pod, log)| json!({"pod": pod, "log": log})).collect())
    }

    /// Pod logs with this environment's own secret values taken out.
    pub async fn tail(&self, ns: &str, selector: &str, lines: i64) -> Result<Vec<(String, String)>> {
        use veyra_agent_protocol::{MAX_LOG_BYTES, MAX_LOG_LINES};
        let pods = veyra_kubernetes::logs(&self.client, ns, selector, lines.clamp(1, MAX_LOG_LINES), MAX_LOG_BYTES).await?;
        let secret = self.api::<Secret>(ns).get_opt(APP).await?.and_then(|s| s.data).unwrap_or_default();
        let mut values: Vec<String> = secret.into_iter().filter(|(k, _)| !k.contains(crate::plan::FILE)).filter_map(|(_, v)| String::from_utf8(v.0).ok()).collect();
        Ok(pods.into_iter().map(|(pod, log)| (pod, redact(log, &mut values))).collect())
    }

    /// Removes the environment's objects and proves that nothing is left. The namespace stays.
    pub async fn clean(&self, ns: &str, env: Uuid) -> Result<(), String> {
        let gone = DeleteParams::background();
        let text = |e: anyhow::Error| format!("{e:#}");
        let step = async {
            self.delete_where(&routes(&self.client, ns), env, |_| true).await?;
            self.delete_where(&self.api::<Deployment>(ns), env, |_| true).await?;
            self.delete_where(&self.api::<StatefulSet>(ns), env, |_| true).await?;
            if !self.schedules(ns).await?.is_empty() {
                self.delete_where(&self.api::<CronJob>(ns), env, |_| true).await?;
            }
            self.delete_where(&self.api::<Job>(ns), env, |_| true).await?;
            self.delete_where(&self.api::<Service>(ns), env, |_| true).await?;
            // Kubernetes keeps a volume until the last pod using it is gone.
            self.delete_where(&self.api::<PersistentVolumeClaim>(ns), env, |_| true).await
        };
        step.await.map_err(text)?;
        let started = Instant::now();
        loop {
            // Last, so a pod still stopping keeps its configuration.
            let left = self.leftovers(ns).await.map_err(text)?;
            if left.is_empty() {
                break;
            }
            if started.elapsed() > Duration::from_secs(150) {
                return Err(format!("{ns} still contains {}", left.join(", ")));
            }
            sleep(Duration::from_secs(1)).await;
        }
        let config = async {
            self.api::<ConfigMap>(ns).delete_opt(APP, &gone).await?;
            self.api::<Secret>(ns).delete_opt(APP, &gone).await?;
            anyhow::ensure!(self.api::<Secret>(ns).get_opt(APP).await?.is_none(), "the secret is still there");
            anyhow::Ok(())
        };
        config.await.map_err(text)
    }

    /// None where the chart is older than schedules, and with it the agent's permission to look.
    pub async fn schedules(&self, ns: &str) -> Result<Vec<CronJob>> {
        match self.api::<CronJob>(ns).list(&ListParams::default()).await {
            Err(kube::Error::Api(s)) if s.code == 403 => Ok(Vec::new()),
            r => Ok(r?.items),
        }
    }

    async fn leftovers(&self, ns: &str) -> Result<Vec<String>> {
        let all = ListParams::default();
        let mut left = Vec::new();
        left.extend(self.api::<Deployment>(ns).list(&all).await?.iter().map(|o| format!("deployment {}", o.name_any())));
        left.extend(self.api::<StatefulSet>(ns).list(&all).await?.iter().map(|o| format!("stateful set {}", o.name_any())));
        left.extend(self.schedules(ns).await?.iter().map(|o| format!("schedule {}", o.name_any())));
        left.extend(self.api::<Job>(ns).list(&all).await?.iter().map(|o| format!("job {}", o.name_any())));
        left.extend(self.api::<Pod>(ns).list(&all).await?.iter().map(|o| format!("pod {}", o.name_any())));
        left.extend(self.api::<Service>(ns).list(&all).await?.iter().map(|o| format!("service {}", o.name_any())));
        left.extend(self.api::<PersistentVolumeClaim>(ns).list(&all).await?.iter().map(|o| format!("volume claim {}", o.name_any())));
        left.extend(routes(&self.client, ns).list(&all).await?.iter().map(|o| format!("route {}", o.name_any())));
        Ok(left)
    }

    pub async fn secret(&self, name: &str) -> Result<Option<BTreeMap<String, String>>> {
        let s = self.api::<Secret>(&self.config.namespace).get_opt(name).await?;
        Ok(s.map(|s| s.data.unwrap_or_default().into_iter().map(|(k, v)| (k, String::from_utf8_lossy(&v.0).into_owned())).collect()))
    }

    pub async fn save_secret(&self, name: &str, values: &BTreeMap<String, String>) -> Result<()> {
        apply(&self.api::<Secret>(&self.config.namespace), name, opaque(values)).await
    }
}

fn redact(mut log: String, values: &mut [String]) -> String {
    // Longest first, or a short value could leave part of a longer one behind.
    values.sort_by_key(|v| std::cmp::Reverse(v.len()));
    for v in values.iter().filter(|v| v.len() >= 4) {
        log = log.replace(v.as_str(), "***").replace(&BASE64_STANDARD.encode(v), "***");
    }
    log
}

fn accepted(route: &Value) -> Result<(), String> {
    let parents = route["status"]["parents"].as_array().filter(|p| !p.is_empty()).ok_or("no gateway has looked at it")?;
    for kind in ["Accepted", "ResolvedRefs"] {
        let conditions = parents.iter().flat_map(|p| p["conditions"].as_array().into_iter().flatten()).filter(|c| c["type"] == kind);
        let mut seen = false;
        for c in conditions {
            seen = true;
            if c["status"] != "True" {
                return Err(format!("{kind}: {}", c["message"].as_str().unwrap_or("no reason given")));
            }
        }
        if !seen {
            return Err(format!("{kind} is not reported yet"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secrets_leave_the_log() {
        let mut v: Vec<String> = vec!["hunter2".into(), "hunter2-long".into(), "ab".into()];
        let log = format!("a=hunter2-long b=hunter2 ab {}", BASE64_STANDARD.encode("hunter2"));
        assert_eq!(redact(log, &mut v), "a=*** b=*** ab ***");
    }

    #[test]
    fn a_route_counts_only_when_accepted_and_resolved() {
        let c = |t: &str, s: &str| json!({"type": t, "status": s, "message": "m"});
        let route = |c: Vec<Value>| json!({"status": {"parents": [{"conditions": c}]}});
        assert!(accepted(&json!({})).is_err());
        assert!(accepted(&route(vec![c("Accepted", "True")])).is_err());
        assert!(accepted(&route(vec![c("Accepted", "False"), c("ResolvedRefs", "True")])).is_err());
        assert!(accepted(&route(vec![c("Accepted", "True"), c("ResolvedRefs", "True")])).is_ok());
    }
}
