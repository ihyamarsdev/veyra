//! Carries out plans: services in order, jobs once, and the way back to an empty namespace.
use crate::{
    cluster::{Cluster, routes},
    plan::{DATABASE_ANNOTATION, EXCLUSIVE_LABEL, OPTIONAL_LABEL, Objects, PLAN_KEY, SERVICE_LABEL, Task, Work, job_name, claim_name, jobs, keepsake, paths, ports, scheduled, storage_class, tasks},
};
use chrono::Utc;
use veyra_agent_protocol::{Plan, Step, StepStatus};
use veyra_core::spec::{Container, Database, Exposure, Hook, Job, ProbeKind, Service as SpecService, Volume};
use veyra_kubernetes::{APP, DEPLOYMENT_LABEL, ENVIRONMENT_LABEL, Rollout, apply, opaque, restarted, rollout, waiting};
use futures::{StreamExt, future::BoxFuture, stream::FuturesUnordered};
use k8s_openapi::api::{
    apps::v1::{Deployment, StatefulSet},
    batch::v1::{CronJob, Job as KubeJob},
    core::v1::{ConfigMap, Event, PersistentVolumeClaim, Pod, Secret, Service},
    storage::v1::StorageClass,
};
use kube::{
    Api, ResourceExt,
    api::{DeleteParams, ListParams, Patch, PatchParams, PostParams},
};
use serde_json::json;
use std::{collections::BTreeMap, time::Duration};
use tokio::time::{Instant, sleep};
use uuid::Uuid;

/// How long a service may take to become ready. The startup check gives up a little earlier.
const READY: Duration = Duration::from_secs(300);
/// How long the cluster may be in the way before a step fails.
const PATIENCE: Duration = Duration::from_secs(60);
const MAX_MESSAGE: usize = 4096;

type Note<'a> = &'a (dyn Fn(Vec<Step>) -> BoxFuture<'a, ()> + Sync);

/// Runs stages one after the other, and within a stage whatever is not waiting for something else.
/// After a required step failed nothing new starts, but what is running ends in peace.
async fn execute<'t>(stages: &'t [Vec<Task<'t>>], run: impl Fn(&'t Task<'t>) -> BoxFuture<'t, Result<(), String>>, note: Note<'_>) -> Result<(), String> {
    use StepStatus::*;
    let all: Vec<&Task> = stages.iter().flatten().collect();
    let mut steps: Vec<Step> = all.iter().map(|t| Step {
        stage: t.stage.into(), service: t.service.into(), status: Pending, message: String::new(), started_at: None, finished_at: None,
    }).collect();
    let mut failed: Option<String> = None;
    let mut from = 0;
    for stage in stages {
        let mine = from..from + stage.len();
        from = mine.end;
        let mut running = FuturesUnordered::new();
        loop {
            // Skipping one may skip another that comes before it, so look until nothing changes.
            let mut again = true;
            while std::mem::take(&mut again) {
                for i in mine.clone().filter(|i| steps[*i].status == Pending).collect::<Vec<_>>() {
                    let t = all[i];
                    let lost = t.needs.iter().find(|n| matches!(steps[**n].status, Failed | Skipped) && !all[**n].lenient);
                    let why = match (&failed, lost) {
                        (Some(_), _) => "an earlier step failed".to_owned(),
                        (None, Some(n)) => format!("{} did not succeed", all[*n].service),
                        (None, None) => {
                            if t.needs.iter().all(|n| !matches!(steps[*n].status, Pending | Running)) {
                                steps[i].status = Running;
                                steps[i].started_at = Some(Utc::now());
                                let work = run(t);
                                running.push(async move { (i, work.await) });
                            }
                            continue;
                        }
                    };
                    if t.required && failed.is_none() {
                        failed = Some(format!("{}: {why}", t.service));
                    }
                    steps[i].status = Skipped;
                    steps[i].message = why;
                    again = true;
                }
            }
            note(steps.clone()).await;
            let Some((i, result)) = running.next().await else { break };
            steps[i].finished_at = Some(Utc::now());
            steps[i].status = if result.is_ok() { Succeeded } else { Failed };
            if let Err(why) = result {
                if all[i].required && failed.is_none() {
                    // The step keeps the log; one line is enough for the outcome.
                    failed = Some(format!("{}: {}", all[i].service, why.lines().next().unwrap_or_default()));
                }
                steps[i].message = why;
            }
        }
    }
    failed.map_or(Ok(()), Err)
}

/// Repeats a request while the cluster is in the way, and not when it says no.
async fn persist<T, F: Future<Output = anyhow::Result<T>>>(f: impl Fn() -> F) -> Result<T, String> {
    let started = Instant::now();
    loop {
        match f().await {
            Ok(v) => return Ok(v),
            Err(e) => {
                let refused = match e.downcast_ref::<kube::Error>() {
                    Some(kube::Error::Api(s)) if (400..500).contains(&s.code) && s.code != 429 => Some(s.message.clone()),
                    _ => None,
                };
                if refused.is_some() || started.elapsed() > PATIENCE {
                    return Err(refused.unwrap_or_else(|| format!("{e:#}")));
                }
                sleep(Duration::from_secs(2)).await;
            }
        }
    }
}

fn result(j: &KubeJob) -> Option<Result<(), String>> {
    j.status.as_ref()?.conditions.iter().flatten().filter(|c| c.status == "True").find_map(|c| match c.type_.as_str() {
        "Complete" => Some(Ok(())),
        "Failed" => Some(Err(match c.reason.as_deref() {
            Some("DeadlineExceeded") => "it ran out of time".into(),
            _ => "it ended with an error".to_owned(),
        })),
        _ => None,
    })
}

/// Whether it is a finished run of that service.
pub fn ended(j: &KubeJob, service: &str) -> bool {
    result(j).is_some() && j.labels().get(SERVICE_LABEL).is_some_and(|s| s == service)
}

/// One plan in one namespace.
pub struct Run<'a> {
    pub cluster: &'a Cluster,
    pub namespace: &'a str,
    pub generation: i64,
    pub objects: Objects<'a>,
}

impl Run<'_> {
    fn plan(&self) -> &Plan {
        self.objects.plan
    }

    /// Deploys or starts everything. An error tells which service failed and why.
    /// Jobs in `done`, by stage and name, count as succeeded.
    pub async fn all(&self, hook: Hook, done: &[(String, String)], note: Note<'_>) -> Result<(), String> {
        self.keeps_data().await?;
        self.values().await?;
        self.cluster.drop_jobs(self.namespace, self.objects.environment, |j| result(j).is_some() && !self.is_mine(j)).await?;
        let stages = tasks(&self.plan().spec, hook);
        let skip = |t: &Task| matches!(t.work, Work::Job(..)) && done.iter().any(|(stage, service)| stage == t.stage && service == t.service);
        let told = |mut steps: Vec<Step>| {
            for s in steps.iter_mut().filter(|s| s.status == StepStatus::Succeeded && done.iter().any(|(stage, service)| *stage == s.stage && *service == s.service)) {
                s.message = "Not run again, as it already succeeded.".into();
            }
            note(steps)
        };
        execute(&stages, |t| if skip(t) { Box::pin(async { Ok(()) }) } else { Box::pin(self.task(t)) }, &told).await
    }

    async fn task(&self, t: &Task<'_>) -> Result<(), String> {
        match t.work {
            Work::Start(SpecService::Container(c)) => self.container(c).await,
            Work::Start(SpecService::Database(d)) => self.database(d).await,
            Work::Start(SpecService::Job(_)) => Err("a job is not started".into()),
            Work::Job(j, hook) => self.job(j, Some(hook)).await,
            Work::Prune => self.prune().await,
            Work::Verify(c) => self.verify(c).await,
            Work::Schedule(j) => {
                let cron = self.objects.schedule(j);
                persist(|| async { apply(&self.cluster.api::<CronJob>(self.namespace), &j.name, cron.clone()).await }).await
            }
        }
    }

    pub async fn values(&self) -> Result<(), String> {
        let (mut values, labels) = (self.objects.values(), self.objects.labels(APP));
        values.variables.extend(keepsake(self.plan()).map(|p| (PLAN_KEY.to_owned(), p)));
        let mut secret = opaque(&values.secrets);
        secret["metadata"]["labels"] = labels.clone();
        let variables = json!({"metadata": {"labels": labels}, "data": values.variables});
        persist(|| async { apply(&self.cluster.api::<ConfigMap>(self.namespace), APP, variables.clone()).await }).await?;
        persist(|| async { apply(&self.cluster.api::<Secret>(self.namespace), APP, secret.clone()).await }).await
    }

    /// Refuses what would lose a database, or leave its disk behind later.
    async fn keeps_data(&self) -> Result<(), String> {
        let c = self.cluster;
        let asked = self.plan().spec.databases().map(|d| d.storage.class.as_ref());
        let asked = asked.chain(self.plan().spec.services.iter().flat_map(|s| s.volumes()).map(|v| v.class.as_ref()));
        for class in asked.map(|a| storage_class(&c.config, a)).collect::<std::collections::BTreeSet<_>>() {
            let found = persist(|| async { Ok(Api::<StorageClass>::all(c.client.clone()).get(class).await?) }).await?;
            if found.reclaim_policy.is_some_and(|p| p != "Delete") {
                return Err(format!("storage class {class} keeps volumes after they are deleted"));
            }
        }
        for s in persist(|| async { c.owned_by::<StatefulSet>(self.namespace, self.objects.environment).await }).await? {
            let Some(d) = self.plan().spec.databases().find(|d| d.name == s.name_any()) else {
                // shortcut: always refused; let the plan say so once Veyra asks for database.delete.
                return Err(format!("removing the database {} would delete its data; create a new environment", s.name_any()));
            };
            let (old, new) = (s.annotations().get(DATABASE_ANNOTATION), self.objects.database_shape(d));
            if old.is_some_and(|old| *old != new) {
                return Err(format!("the engine, version and storage of {} cannot change once it has data; create a new environment", d.name));
            }
        }
        Ok(())
    }

    async fn container(&self, c: &Container) -> Result<(), String> {
        let (k, ns) = (self.cluster, self.namespace);
        for v in &c.volumes {
            self.volume(&c.name, v).await?;
        }
        let (service, deployment) = (self.objects.service(&c.name, &ports(c)), self.objects.container(c));
        persist(|| async { apply(&k.api::<Service>(ns), &c.name, service.clone()).await }).await?;
        persist(|| async { apply(&k.api::<Deployment>(ns), &c.name, deployment.clone()).await }).await?;
        self.ready(&c.name, || async { rollout(&k.client, ns, &c.name).await }).await?;
        if let Some(host) = self.plan().hostnames.get(&c.name).filter(|_| c.exposure == Exposure::Public) {
            persist(|| async { k.apply_route(ns, &c.name, self.objects.labels(&c.name), host, &paths(&self.plan().spec, c)).await }).await?;
        }
        Ok(())
    }

    /// Makes a disk once. One that no blueprint names any more stays until the environment goes, as it may hold data.
    async fn volume(&self, service: &str, v: &Volume) -> Result<(), String> {
        let name = claim_name(service, v);
        let api = self.cluster.api::<PersistentVolumeClaim>(self.namespace);
        let wanted: PersistentVolumeClaim = serde_json::from_value(self.objects.claim(service, v)).map_err(|e| e.to_string())?;
        // The agent may list claims, not read one.
        let all = persist(|| async { self.cluster.owned_by::<PersistentVolumeClaim>(self.namespace, self.objects.environment).await }).await?;
        let Some(found) = all.into_iter().find(|c| c.name_any() == name) else {
            return persist(|| async { match api.create(&PostParams::default(), &wanted).await {
                Err(kube::Error::Api(s)) if s.code == 409 => Ok(()),
                r => Ok(r.map(drop)?),
            } }).await;
        };
        let shape = |c: PersistentVolumeClaim| c.spec.map(|s| (s.storage_class_name, s.resources.and_then(|r| r.requests)));
        if shape(found) != shape(wanted) {
            return Err(format!("the size and storage class of volume {} cannot change once it exists; create a new environment", v.name));
        }
        Ok(())
    }

    async fn database(&self, d: &Database) -> Result<(), String> {
        let (k, ns) = (self.cluster, self.namespace);
        let (service, set) = (self.objects.service(&d.name, &[d.engine.port()]), self.objects.database(d));
        persist(|| async { apply(&k.api::<Service>(ns), &d.name, service.clone()).await }).await?;
        persist(|| async { apply(&k.api::<StatefulSet>(ns), &d.name, set.clone()).await }).await?;
        self.ready(&d.name, || async { k.rollout_set(ns, &d.name).await }).await
    }

    async fn ready<F: Future<Output = anyhow::Result<Rollout>>>(&self, name: &str, look: impl Fn() -> F) -> Result<(), String> {
        let started = Instant::now();
        loop {
            // A failed look is not a failed service; the time limit covers both.
            let why = match look().await {
                Ok(Rollout::Ready) => return Ok(()),
                Ok(Rollout::Failed(why)) => why,
                _ if started.elapsed() > READY => format!("not ready after {} seconds", READY.as_secs()),
                _ => {
                    sleep(Duration::from_secs(1)).await;
                    continue;
                }
            };
            return Err(self.explain(why, name, &format!("app={name}")).await);
        }
    }

    /// Adds what Kubernetes last complained about and the end of the log.
    async fn explain(&self, why: String, name: &str, selector: &str) -> String {
        let events = self.cluster.api::<Event>(self.namespace).list(&ListParams::default().fields("type=Warning")).await;
        let about = |e: &Event| e.involved_object.name.as_deref().is_some_and(|n| n == name || n.strip_prefix(name).is_some_and(|r| r.starts_with('-')) || n.starts_with(&format!("data-{name}-")));
        let event = events.iter().flatten().filter(|e| about(e)).max_by_key(|e| e.last_timestamp.clone()).and_then(|e| e.message.clone());
        let logs = self.cluster.tail(self.namespace, selector, 40).await.unwrap_or_default();
        let mut text = why;
        for more in event.into_iter().chain(logs.into_iter().map(|(_, log)| log)).filter(|m| !m.trim().is_empty() && !text.contains(m.as_str())).collect::<Vec<_>>() {
            text = format!("{text}\n{}", more.trim_end());
        }
        let end = text.floor_char_boundary(MAX_MESSAGE);
        text.truncate(end);
        text
    }

    fn is_mine(&self, j: &KubeJob) -> bool {
        j.labels().get(DEPLOYMENT_LABEL).is_some_and(|g| *g == self.generation.to_string())
    }

    /// Runs a job once for this generation, however often it is asked to.
    pub async fn job(&self, j: &Job, hook: Option<Hook>) -> Result<(), String> {
        let name = job_name(&j.name, self.generation, hook);
        let api = self.cluster.api::<KubeJob>(self.namespace);
        if persist(|| async { Ok(api.get_opt(&name).await?) }).await?.is_none() {
            if j.exclusive.is_some() {
                // One left by an interrupted deployment is still changing the database.
                self.cluster.exclusive_jobs_end(self.namespace, self.objects.environment).await?;
            }
            let object: KubeJob = serde_json::from_value(self.objects.job(j, &name, self.generation)).map_err(|e| e.to_string())?;
            persist(|| async { match api.create(&PostParams::default(), &object).await {
                Err(kube::Error::Api(s)) if s.code == 409 => Ok(()),
                r => Ok(r.map(drop)?),
            } }).await?;
        }
        let limit = Duration::from_secs(u64::from(j.timeout.0)) + PATIENCE;
        let started = Instant::now();
        let why = loop {
            match api.get_opt(&name).await {
                Ok(Some(found)) => match result(&found) {
                    Some(Ok(())) => return Ok(()),
                    Some(Err(why)) => break why,
                    None => {}
                },
                // Never created again: nobody knows how far it got.
                Ok(None) => return Err("its job was deleted while running".into()),
                Err(_) => {}
            }
            if started.elapsed() > limit {
                break "it ran out of time".into();
            }
            sleep(Duration::from_secs(1)).await;
        };
        Err(self.explain(why, &name, &format!("job-name={name}")).await)
    }

    /// Removes services the plan no longer has. A database never gets here.
    async fn prune(&self) -> Result<(), String> {
        let (k, ns, env) = (self.cluster, self.namespace, self.objects.environment);
        let spec = &self.plan().spec;
        let container = |name: &str| matches!(spec.service(name), Some(SpecService::Container(_)));
        persist(|| async { k.delete_where(&routes(&k.client, ns), env, |n| !self.plan().hostnames.contains_key(n) || !container(n)).await }).await?;
        persist(|| async { k.delete_where(&k.api::<Deployment>(ns), env, |n| !container(n)).await }).await?;
        for old in k.schedules(ns).await.map_err(|e| format!("{e:#}"))?.iter().map(|c| c.name_any()).filter(|n| scheduled(spec).all(|j| j.name != *n)) {
            persist(|| async { Ok(k.api::<CronJob>(ns).delete_opt(&old, &DeleteParams::background()).await.map(drop)?) }).await?;
        }
        persist(|| async { k.delete_where(&k.api::<Service>(ns), env, |n| !container(n) && spec.databases().all(|d| d.name != n)).await }).await
    }

    /// Through the gateway, like a visitor. The agent has no other way in: the network policy
    /// keeps it out of previews like everyone else.
    async fn verify(&self, c: &Container) -> Result<(), String> {
        let host = self.plan().hostnames.get(&c.name).ok_or("it has no hostname")?;
        self.cluster.route_accepted(self.namespace, &c.name).await?;
        let readiness = c.health.readiness.as_ref().filter(|p| p.kind != ProbeKind::Tcp && p.port.is_none_or(|p| p == c.port)).and_then(|p| p.path.clone());
        let (path, wanted) = match (&c.health.verify, readiness) {
            (Some(v), _) => (v.path.clone(), Some(v.expected_status.clone())),
            (None, Some(path)) => (path, Some(Vec::new())),
            // Nothing is known about it, so any answer will do.
            (None, None) => ("/".to_owned(), None),
        };
        let fine = |status: u16| wanted.as_ref().is_none_or(|w| if w.is_empty() { (200..400).contains(&status) } else { w.contains(&status) });
        let (http, url) = self.cluster.visitor(host).await?;
        let started = Instant::now();
        loop {
            let why = match http.get(format!("{url}{path}")).send().await {
                Ok(r) if fine(r.status().as_u16()) => return Ok(()),
                Ok(r) => format!("{path} answered {}", r.status()),
                Err(e) => format!("{:#}", anyhow::Error::from(e)),
            };
            if started.elapsed() > PATIENCE {
                return Err(why);
            }
            sleep(Duration::from_secs(2)).await;
        }
    }
}

impl Cluster {
    async fn owned_by<K>(&self, ns: &str, env: Uuid) -> anyhow::Result<Vec<K>>
    where
        K: kube::Resource<Scope = k8s_openapi::NamespaceResourceScope, DynamicType = ()> + Clone + serde::de::DeserializeOwned + std::fmt::Debug,
    {
        Ok(self.api::<K>(ns).list(&ListParams::default().labels(&format!("{ENVIRONMENT_LABEL}={env}"))).await?.items)
    }

    /// Deletes this environment's objects whose name matches, and nobody else's.
    pub async fn delete_where<K>(&self, api: &Api<K>, env: Uuid, matches: impl Fn(&str) -> bool) -> anyhow::Result<()>
    where
        K: kube::Resource + Clone + serde::de::DeserializeOwned + std::fmt::Debug,
    {
        for o in api.list(&ListParams::default().labels(&format!("{ENVIRONMENT_LABEL}={env}"))).await? {
            if matches(&o.name_any()) {
                api.delete_opt(&o.name_any(), &DeleteParams::background()).await?;
            }
        }
        Ok(())
    }

    /// Deletes jobs. They stay listed until their pods are gone, so nothing starts beside a dying one.
    pub async fn drop_jobs(&self, ns: &str, env: Uuid, matches: impl Fn(&KubeJob) -> bool) -> Result<(), String> {
        let api = self.api::<KubeJob>(ns);
        for j in persist(|| async { self.owned_by::<KubeJob>(ns, env).await }).await?.iter().filter(|j| matches(j)) {
            persist(|| async { Ok(api.delete_opt(&j.name_any(), &DeleteParams::foreground()).await.map(drop)?) }).await?;
        }
        Ok(())
    }

    /// Waits for migrations and the like. They have a time limit of their own.
    async fn exclusive_jobs_end(&self, ns: &str, env: Uuid) -> Result<(), String> {
        loop {
            let jobs = persist(|| async { self.owned_by::<KubeJob>(ns, env).await }).await?;
            if !jobs.iter().any(|j| j.labels().contains_key(EXCLUSIVE_LABEL) && result(j).is_none()) {
                return Ok(());
            }
            sleep(Duration::from_secs(1)).await;
        }
    }

    /// What an interrupted plan left running: jobs are ended, exclusive ones only by force.
    pub async fn settle_jobs(&self, ns: &str, env: Uuid, force: bool) -> Result<(), String> {
        self.drop_jobs(ns, env, |j| result(j).is_none() && (force || !j.labels().contains_key(EXCLUSIVE_LABEL))).await?;
        self.exclusive_jobs_end(ns, env).await
    }

    /// The plan that was put away with the variables.
    pub async fn kept_plan(&self, ns: &str) -> anyhow::Result<Option<Plan>> {
        let text = self.api::<ConfigMap>(ns).get_opt(APP).await?.and_then(|m| m.data).and_then(|mut d| d.remove(PLAN_KEY));
        Ok(text.map(|t| serde_json::from_str(&t)).transpose()?)
    }

    /// Jobs for `before_delete`. A failing one is noted and holds nothing up, or nothing would ever be deleted.
    /// A plan that was `kept` brings no values, and those in the namespace stay.
    pub async fn last_wishes(&self, run: &Run<'_>, kept: bool) -> Vec<String> {
        let mut notes = Vec::new();
        let env = run.objects.environment;
        if let Err(e) = self.drop_jobs(run.namespace, env, |j| result(j).is_none() && !run.is_mine(j)).await {
            notes.push(e);
        }
        if !kept && let Err(e) = run.values().await {
            notes.push(e);
        }
        for j in jobs(&run.plan().spec, Hook::BeforeDelete) {
            if let Err(e) = run.job(j, Some(Hook::BeforeDelete)).await {
                notes.push(format!("{}: {e}", j.name));
            }
        }
        notes
    }

    /// Nothing runs afterwards; volumes, values and routes stay. Databases go last.
    pub async fn stop(&self, ns: &str, env: Uuid) -> Result<(), String> {
        for c in self.schedules(ns).await.map_err(|e| format!("{e:#}"))? {
            let pause = json!({"spec": {"suspend": true}});
            persist(|| async { Ok(self.api::<CronJob>(ns).patch(&c.name_any(), &PatchParams::default(), &Patch::Merge(&pause)).await.map(drop)?) }).await?;
        }
        self.settle_jobs(ns, env, false).await?;
        let zero = json!({"spec": {"replicas": 0}});
        let deployments = persist(|| async { self.owned_by::<Deployment>(ns, env).await }).await?;
        for d in &deployments {
            persist(|| async { Ok(self.api::<Deployment>(ns).patch(&d.name_any(), &PatchParams::default(), &Patch::Merge(&zero)).await.map(drop)?) }).await?;
        }
        self.pods_end(ns, deployments.iter().map(|d| d.name_any()).collect()).await?;
        let sets = persist(|| async { self.owned_by::<StatefulSet>(ns, env).await }).await?;
        for s in &sets {
            persist(|| async { Ok(self.api::<StatefulSet>(ns).patch(&s.name_any(), &PatchParams::default(), &Patch::Merge(&zero)).await.map(drop)?) }).await?;
        }
        self.pods_end(ns, sets.iter().map(|s| s.name_any()).collect()).await
    }

    /// Jobs on a schedule, and how the newest run of each is doing.
    pub async fn last_runs(&self, ns: &str, env: Uuid) -> anyhow::Result<Vec<(String, serde_json::Value)>> {
        let schedules = self.schedules(ns).await?;
        if schedules.is_empty() {
            return Ok(Vec::new());
        }
        let runs = self.owned_by::<KubeJob>(ns, env).await?;
        Ok(schedules.iter().map(|c| c.name_any()).map(|name| {
            let mine = runs.iter().filter(|j| j.labels().get(SERVICE_LABEL) == Some(&name) && j.metadata.owner_references.iter().flatten().any(|o| o.kind == "CronJob"));
            let state = match mine.max_by_key(|j| j.metadata.creation_timestamp.clone()).map(result) {
                None => json!("scheduled"),
                Some(None) => json!("running"),
                Some(Some(Ok(()))) => json!("succeeded"),
                Some(Some(Err(why))) => json!({"failed": why}),
            };
            (name, state)
        }).collect())
    }

    async fn pods_end(&self, ns: &str, services: Vec<String>) -> Result<(), String> {
        if services.is_empty() {
            return Ok(());
        }
        let selector = ListParams::default().labels(&format!("app in ({})", services.join(",")));
        let started = Instant::now();
        while !persist(|| async { Ok(self.api::<Pod>(ns).list(&selector).await?.items) }).await?.is_empty() {
            if started.elapsed() > Duration::from_secs(120) {
                return Err(format!("pods of {} are still stopping", services.join(", ")));
            }
            sleep(Duration::from_secs(1)).await;
        }
        Ok(())
    }

    pub async fn restart(&self, ns: &str, env: Uuid, service: Option<&str>) -> anyhow::Result<()> {
        let named = |n: &str| service.is_none_or(|s| s == n);
        let (mut found, merge) = (false, PatchParams::default());
        for d in self.owned_by::<Deployment>(ns, env).await?.iter().map(|d| d.name_any()).filter(|n| named(n)) {
            self.api::<Deployment>(ns).patch(&d, &merge, &Patch::Merge(&restarted())).await?;
            found = true;
        }
        for s in self.owned_by::<StatefulSet>(ns, env).await?.iter().map(|s| s.name_any()).filter(|n| service == Some(n.as_str())) {
            self.api::<StatefulSet>(ns).patch(&s, &merge, &Patch::Merge(&restarted())).await?;
            found = true;
        }
        anyhow::ensure!(found, "there is nothing to restart");
        Ok(())
    }

    async fn rollout_set(&self, ns: &str, name: &str) -> anyhow::Result<Rollout> {
        let Some(s) = self.api::<StatefulSet>(ns).get_opt(name).await? else { return Ok(Rollout::Missing) };
        let want = s.spec.replicas.unwrap_or(1);
        let status = s.status.unwrap_or_default();
        let count = |n: Option<i32>| n.unwrap_or(0);
        if status.observed_generation >= s.metadata.generation && count(status.updated_replicas) >= want && count(status.ready_replicas) >= want && status.replicas == want {
            return Ok(Rollout::Ready);
        }
        Ok(match waiting(&self.client, ns, &format!("app={name}")).await? {
            Some((why, true)) => Rollout::Failed(why),
            _ => Rollout::Progressing,
        })
    }

    /// Every service by name, and the worst of the required ones.
    pub async fn rollouts(&self, ns: &str, env: Uuid) -> anyhow::Result<(Rollout, BTreeMap<String, Rollout>)> {
        let (mut all, mut optional) = (BTreeMap::new(), Vec::new());
        for d in self.owned_by::<Deployment>(ns, env).await? {
            if d.labels().contains_key(OPTIONAL_LABEL) {
                optional.push(d.name_any());
            }
            all.insert(d.name_any(), rollout(&self.client, ns, &d.name_any()).await?);
        }
        for s in self.owned_by::<StatefulSet>(ns, env).await? {
            all.insert(s.name_any(), self.rollout_set(ns, &s.name_any()).await?);
        }
        Ok((worst(all.iter().filter(|(n, _)| !optional.contains(n))), all))
    }

    /// A client that reaches a preview's host the way people do, and the address to put in front of a path.
    pub async fn visitor(&self, host: &str) -> Result<(reqwest::Client, String), String> {
        let c = &self.config;
        let mut http = reqwest::Client::builder().timeout(Duration::from_secs(5)).redirect(reqwest::redirect::Policy::none());
        let mut url = format!("{}://{host}", c.scheme);
        if let Some(address) = &c.gateway_address {
            let address = tokio::net::lookup_host(address).await.ok().and_then(|mut a| a.next()).ok_or_else(|| format!("the gateway address {address} did not resolve"))?;
            http = http.resolve(host, address);
            url = format!("{url}:{}", address.port());
        }
        Ok((http.build().map_err(|e| e.to_string())?, url))
    }
}

fn worst<'a>(all: impl Iterator<Item = (&'a String, &'a Rollout)>) -> Rollout {
    let (mut seen, mut waiting) = (false, false);
    for (name, r) in all {
        seen = true;
        match r {
            Rollout::Failed(why) => return Rollout::Failed(format!("{name}: {why}")),
            Rollout::Ready => {}
            _ => waiting = true,
        }
    }
    match (seen, waiting) {
        (false, _) => Rollout::Missing,
        (_, true) => Rollout::Progressing,
        _ => Rollout::Ready,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// Runs a plan of `(stage, name, needs, required, lenient)` in which some fail, and returns the order
    /// of starts, the final states and the outcome.
    async fn play(rows: &[(usize, &str, &[usize], bool, bool)], bad: &[&str]) -> (Vec<String>, Vec<StepStatus>, Result<(), String>) {
        let mut stages: Vec<Vec<Task>> = Vec::new();
        for (stage, name, needs, required, lenient) in rows {
            stages.resize_with(stages.len().max(stage + 1), Vec::new);
            stages[*stage].push(Task { stage: "s", service: name, work: Work::Prune, needs: needs.to_vec(), required: *required, lenient: *lenient });
        }
        let (started, last) = (Mutex::new(Vec::new()), Mutex::new(Vec::new()));
        let outcome = execute(&stages, |t| {
            started.lock().unwrap().push(t.service.to_owned());
            let fails = bad.contains(&t.service);
            Box::pin(async move { tokio::task::yield_now().await; if fails { Err("broken\nlog".to_owned()) } else { Ok(()) } })
        }, &|steps| { *last.lock().unwrap() = steps; Box::pin(async {}) }).await;
        let states = last.into_inner().unwrap().into_iter().map(|s: Step| s.status).collect();
        (started.into_inner().unwrap(), states, outcome)
    }

    #[tokio::test]
    async fn steps_follow_stages_and_dependencies() {
        use StepStatus::*;
        let rows: &[(usize, &str, &[usize], bool, bool)] =
            &[(0, "mock", &[1], true, false), (0, "db", &[], true, false), (1, "migrate", &[1], true, false), (2, "seed", &[2], false, true), (2, "web", &[2, 3], true, false)];
        let (order, _, outcome) = play(rows, &[]).await;
        assert_eq!((order, outcome), (["db", "mock", "migrate", "seed", "web"].map(String::from).to_vec(), Ok(())));
        // A failed migration keeps the application from being touched.
        let (order, states, outcome) = play(rows, &["migrate"]).await;
        assert_eq!(order, ["db", "mock", "migrate"]);
        assert_eq!(states, [Succeeded, Succeeded, Failed, Skipped, Skipped]);
        assert_eq!(outcome, Err("migrate: broken".into()));
        // A job that may fail holds up neither the plan nor what follows it.
        let (order, _, outcome) = play(rows, &["seed"]).await;
        assert_eq!((order.len(), outcome), (5, Ok(())));
        // Without an optional service, only what needs it is missing.
        let (_, states, outcome) = play(&[(0, "extra", &[], false, false), (0, "uses", &[0], false, false), (0, "web", &[], true, false)], &["extra"]).await;
        assert_eq!((states, outcome), (vec![Failed, Skipped, Succeeded], Ok(())));
        let (_, _, outcome) = play(&[(0, "extra", &[], false, false), (0, "web", &[0], true, false)], &["extra"]).await;
        assert_eq!(outcome, Err("web: extra did not succeed".into()));
    }

    #[test]
    fn a_job_is_over_only_when_kubernetes_says_so() {
        let job = |c: serde_json::Value| -> KubeJob { serde_json::from_value(json!({"apiVersion": "batch/v1", "kind": "Job", "metadata": {}, "status": {"conditions": c}})).unwrap() };
        assert_eq!(result(&job(json!([]))), None);
        assert_eq!(result(&job(json!([{"type": "FailureTarget", "status": "True"}]))), None, "its pod may still be stopping");
        assert_eq!(result(&job(json!([{"type": "Complete", "status": "True"}]))), Some(Ok(())));
        assert_eq!(result(&job(json!([{"type": "Failed", "status": "True", "reason": "DeadlineExceeded"}]))), Some(Err("it ran out of time".into())));
    }
}
