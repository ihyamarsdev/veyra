//! Runs inside a cluster the platform team owns. Dials out to Veyra, accepts operations from a
//! fixed list, and carries them out in the namespaces it was given.
mod cluster;
mod config;
mod ledger;
mod plan;
mod provision;
mod run;
mod verify;

use anyhow::{Context, Result, bail};
use chrono::Utc;
use cluster::Cluster;
use config::Config;
use veyra_agent_protocol::{Action, FromAgent, HEARTBEAT_SECS, NOT_HERE, OFFLINE_SECS, Operation, Outcome, Plan, Report, Slot, ToAgent, VERSION};
use veyra_core::{crypto::random_token, naming::is_slug, spec::{Hook, Service}, telemetry};
use futures::{SinkExt, StreamExt, future::BoxFuture};
use ledger::{Admission, Entry, Farewell, Ledger};
use plan::Objects;
use run::Run;
use serde_json::{Value, json};
use std::{collections::{BTreeMap, HashMap}, sync::Arc, time::Duration};
use tokio::{sync::{Mutex, mpsc}, task::AbortHandle, time::{Instant, interval, sleep, timeout}};
use tokio_tungstenite::{connect_async, tungstenite::{Message, client::IntoClientRequest}};
use tracing::{error, info, warn};
use uuid::Uuid;

const IDENTITY: &str = "veyra-agent-identity";
const ROTATE_AFTER_SECS: i64 = 30 * 24 * 60 * 60;
/// A clock further off than this is not trusted to end anything alone.
const MAX_SKEW_SECS: i64 = 60;

struct Agent {
    cluster: Cluster,
    version: String,
    ledger: Mutex<Ledger>,
    running: Mutex<HashMap<Uuid, (Uuid, AbortHandle)>>,
    /// Present while connected.
    outbox: Mutex<Option<mpsc::Sender<FromAgent>>>,
    /// When the control plane was last heard, and whether the clocks agreed then.
    contact: Mutex<(Instant, bool)>,
}

#[tokio::main]
async fn main() -> Result<()> {
    if std::env::args().nth(1).as_deref() == Some("canary") {
        return verify::canary().await;
    }
    if std::env::args().nth(1).as_deref() == Some("wait") {
        verify::wait(std::env::args().skip(2)).await;
        return Ok(());
    }
    if std::env::args().nth(1).as_deref() == Some("provision") {
        return provision::run().await;
    }
    let _telemetry = telemetry::init("agent")?;
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let config = Config::from_env()?;
    let client = veyra_kubernetes::kube::Client::try_default().await.context("no in-cluster credentials")?;
    let ledger = Ledger::load(&client, &config.namespace).await.context("reading the ledger")?;
    info!(environments = ledger.environments.values().filter(|e| !e.gone).count(), "ledger loaded");
    let made = match &config.provision {
        Some(_) => provision::read(&client, &config.namespace, provision::WANTED).await.context("reading the pool")?.unwrap_or_default(),
        None => provision::Wanted::default(),
    };
    let version = client.apiserver_version().await?.git_version;
    let agent = Arc::new(Agent {
        cluster: Cluster { made: std::sync::RwLock::new(made), client, config },
        version,
        ledger: Mutex::new(ledger),
        running: Mutex::default(),
        outbox: Mutex::new(None),
        // Not trusted until the first contact, so a restart while offline ends nothing by itself.
        contact: Mutex::new((Instant::now(), false)),
    });
    tokio::spawn(agent.clone().expire_offline());
    let shutdown = telemetry::shutdown_signal();
    tokio::pin!(shutdown);
    let mut failures = 0u32;
    loop {
        let started = Instant::now();
        tokio::select! {
            _ = &mut shutdown => return Ok(()),
            r = agent.clone().session() => match r {
                Ok(()) => info!("connection closed"),
                Err(e) => warn!("connection failed: {e:#}"),
            },
        }
        *agent.outbox.lock().await = None;
        failures = if started.elapsed() > Duration::from_secs(60) { 0 } else { failures + 1 };
        let ceiling = (1u64 << failures.min(6)).min(60) * 1000;
        let pause = Duration::from_millis(500 + rand::random_range(0..ceiling));
        tokio::select! { _ = &mut shutdown => return Ok(()), _ = sleep(pause) => {} }
    }
}

impl Agent {
    /// The credential, enrolling first if there is none. It is saved before it is offered, so an
    /// answer lost on the way can be asked for again.
    async fn credential(&self) -> Result<(String, i64)> {
        let c = &self.cluster;
        let mut saved = c.secret(IDENTITY).await.context("reading the identity")?.unwrap_or_default();
        let known = saved.get("cluster").is_some_and(|id| *id == c.config.cluster_id.to_string());
        if known && saved.get("enrolled").is_some_and(|e| e == "true") {
            let due = saved.get("rotated_at").and_then(|v| chrono::DateTime::parse_from_rfc3339(v).ok())
                .map_or(0, |t| t.timestamp() + ROTATE_AFTER_SECS);
            let current = saved.get("credential").context("enrolled identity without a credential")?.clone();
            if due > Utc::now().timestamp() && !saved.contains_key("pending") {
                return Ok((current, due));
            }
            // Persist before sending. A lost answer or interrupted Secret write
            // must retry the exact same replacement, even after a Pod restart.
            if !saved.contains_key("pending") {
                saved.insert("pending".into(), random_token("veya_"));
                c.save_secret(IDENTITY, &saved).await?;
            }
            let replacement = saved.remove("pending").context("missing replacement")?;
            self.rotate_credential(&current, &replacement).await?;
            saved.insert("credential".into(), replacement.clone());
            saved.insert("rotated_at".into(), Utc::now().to_rfc3339());
            c.save_secret(IDENTITY, &saved).await?;
            return Ok((replacement, Utc::now().timestamp() + ROTATE_AFTER_SECS));
        }
        let token = std::fs::read_to_string(&c.config.token_file).unwrap_or_default().trim().to_owned();
        let digest = veyra_core::crypto::sha256_hex(&token);
        if token.is_empty() {
            bail!("no identity yet, and no enrollment token at {}", c.config.token_file);
        }
        // An unfinished attempt with this very token is repeated with the same credential.
        let credential = match saved.get("credential") {
            Some(v) if known && saved.get("token").is_some_and(|t| *t == digest) => v.clone(),
            _ => random_token("veya_"),
        };
        let mut identity = BTreeMap::from([
            ("cluster".to_owned(), c.config.cluster_id.to_string()),
            ("credential".to_owned(), credential.clone()),
            ("token".to_owned(), digest),
            ("enrolled".to_owned(), "false".to_owned()),
        ]);
        c.save_secret(IDENTITY, &identity).await?;
        let r = reqwest::Client::builder().timeout(Duration::from_secs(20)).build()?
            .post(format!("{}/api/v1/agent/enroll", c.config.url))
            .json(&json!({"cluster_id": c.config.cluster_id, "token": token, "credential": credential}))
            .send()
            .await?;
        if !r.status().is_success() {
            bail!("enrollment was refused with {}; issue a new token and sync it", r.status());
        }
        identity.insert("enrolled".into(), "true".into());
        identity.insert("rotated_at".into(), Utc::now().to_rfc3339());
        c.save_secret(IDENTITY, &identity).await?;
        info!("enrolled");
        Ok((credential, Utc::now().timestamp() + ROTATE_AFTER_SECS))
    }

    async fn report(&self) -> Report {
        let c = &self.cluster.config;
        Report {
            cluster_id: c.cluster_id,
            kubernetes_version: self.version.clone(),
            fingerprint: c.fingerprint(env!("CARGO_PKG_VERSION")),
            domain: c.domain.clone(),
            scheme: c.scheme.clone(),
            gateway: format!("{}/{}", c.gateway_namespace, c.gateway),
            registries: c.images.clone(),
            slots: self.cluster.slots().await,
            provision: c.provision.clone(),
            defaults: c.defaults.clone(),
            held: Some(self.ledger.lock().await.held()),
        }
    }

    async fn session(self: Arc<Self>) -> Result<()> {
        let (credential, rotate_at) = self.credential().await?;
        let url = format!("{}/api/v1/agent/connect", self.cluster.config.url.replacen("http", "ws", 1));
        let mut request = url.into_client_request()?;
        request.headers_mut().insert("authorization", format!("Bearer {credential}").parse()?);
        let connected = timeout(Duration::from_secs(20), connect_async(request)).await?;
        let (socket, _) = match connected {
            Err(tokio_tungstenite::tungstenite::Error::Http(r)) if r.status() == 401 => {
                // Revoked or replaced. Only a fresh token, put there by an administrator, helps.
                self.forget_identity().await?;
                bail!("the control plane no longer accepts this agent's identity");
            }
            r => r?,
        };
        let (mut write, mut read) = socket.split();
        let (tx, mut rx) = mpsc::channel::<FromAgent>(1024);
        let hello = FromAgent::Hello { protocol: VERSION, agent_version: env!("CARGO_PKG_VERSION").into(), report: self.report().await };
        write.send(Message::Text(serde_json::to_string(&hello)?.into())).await?;
        *self.outbox.lock().await = Some(tx);
        let mut heartbeat = interval(Duration::from_secs(HEARTBEAT_SECS));
        heartbeat.tick().await;
        let mut heard = Instant::now();
        loop {
            tokio::select! {
                m = read.next() => {
                    let text = match m {
                        Some(Ok(Message::Text(t))) => t,
                        Some(Ok(Message::Close(_))) | None => return Ok(()),
                        Some(Ok(_)) => continue,
                        Some(Err(e)) => return Err(e.into()),
                    };
                    heard = Instant::now();
                    match serde_json::from_str(&text)? {
                        ToAgent::Alive { time } => {
                            let skew = (time - Utc::now()).num_seconds().abs();
                            if skew > MAX_SKEW_SECS { warn!(skew, "this node's clock is off, previews will not be ended while offline"); }
                            *self.contact.lock().await = (Instant::now(), skew <= MAX_SKEW_SECS);
                        }
                        ToAgent::Operation(op) => self.clone().receive(*op).await,
                    }
                }
                Some(m) = rx.recv() => write.send(Message::Text(serde_json::to_string(&m)?.into())).await?,
                _ = heartbeat.tick() => {
                    if heard.elapsed().as_secs() as i64 > OFFLINE_SECS { bail!("the control plane went silent"); }
                    if Utc::now().timestamp() >= rotate_at {
                        return Ok(()); // Reconnect with a rotated credential.
                    }
                    let m = FromAgent::Heartbeat { report: self.report().await };
                    write.send(Message::Text(serde_json::to_string(&m)?.into())).await?;
                }
            }
        }
    }

    async fn rotate_credential(&self, current: &str, replacement: &str) -> Result<()> {
        let r = reqwest::Client::builder().timeout(Duration::from_secs(20)).build()?
            .post(format!("{}/api/v1/agent/rotate", self.cluster.config.url))
            .header("authorization", format!("Bearer {current}"))
            .json(&json!({"cluster_id": self.cluster.config.cluster_id, "credential": replacement}))
            .send().await?;
        if r.status() == 401 {
            self.forget_identity().await?;
        }
        if !r.status().is_success() {
            bail!("credential rotation was refused with {}", r.status());
        }
        Ok(())
    }

    async fn forget_identity(&self) -> Result<()> {
        let mut saved = self.cluster.secret(IDENTITY).await?.unwrap_or_default();
        saved.insert("enrolled".into(), "false".into());
        saved.remove("pending");
        saved.remove("credential");
        saved.remove("rotated_at");
        self.cluster.save_secret(IDENTITY, &saved).await
    }

    async fn send(&self, m: FromAgent) {
        // Without a connection the answer waits in the ledger until the operation is sent again.
        let sender = self.outbox.lock().await.clone();
        if let Some(tx) = sender {
            let _ = tx.send(m).await;
        }
    }

    async fn answer(&self, op: Uuid, outcome: Outcome) {
        self.send(FromAgent::Result { operation_id: op, outcome }).await;
    }

    async fn receive(self: Arc<Self>, op: Operation) {
        let id = op.operation_id;
        if let Err(reason) = self.acceptable(&op) {
            warn!(operation = %id, "refused: {reason}");
            return self.answer(id, Outcome::Rejected { reason }).await;
        }
        let mut running = self.running.lock().await;
        if op.action.is_change() {
            let (slot, expires_at) = match &op.action {
                Action::Deploy { slot, expires_at, .. } | Action::Apply { slot, expires_at, .. } | Action::Start { slot, expires_at, .. } | Action::Extend { slot, expires_at } => (slot.clone(), Some(*expires_at)),
                Action::Restart { slot, .. } | Action::Cleanup { slot, .. } | Action::Stop { slot } | Action::Cancel { slot, .. } | Action::RunJob { slot, .. } => (slot.clone(), None),
                _ => unreachable!("not a change"),
            };
            let mut ledger = self.ledger.lock().await;
            if matches!(op.action, Action::Extend { .. }) && ledger.holder(&slot.namespace) != Some(op.environment_id) {
                return self.answer(id, Outcome::Rejected { reason: NOT_HERE.into() }).await;
            }
            match ledger.admit(&op, &slot, expires_at, matches!(op.action, Action::Cleanup { .. })) {
                Admission::Answered(outcome) => return self.answer(id, outcome).await,
                Admission::Refused(reason) => {
                    warn!(operation = %id, "refused: {reason}");
                    return self.answer(id, Outcome::Rejected { reason }).await;
                }
                Admission::Again => {}
                Admission::Accepted => {
                    if let Err(e) = ledger.save(&self.cluster.client, &self.cluster.config.namespace).await {
                        error!("cannot write the ledger: {e:#}");
                        // Unwritten means not accepted; the control plane will try again.
                        *ledger = Ledger::load(&self.cluster.client, &self.cluster.config.namespace).await.unwrap_or_default();
                        return self.answer(id, Outcome::Retry { reason: "the agent could not record the operation".into() }).await;
                    }
                }
            }
        }
        self.send(FromAgent::Ack { operation_id: id }).await;
        // Reads run beside a change; a newer change replaces an older one.
        if op.action.is_change() || matches!(op.action, Action::Verify { .. } | Action::Pool { .. }) {
            match running.remove(&op.environment_id) {
                Some((same, handle)) if same == id && !handle.is_finished() => {
                    running.insert(op.environment_id, (same, handle));
                    return;
                }
                Some((_, old)) => old.abort(),
                None => {}
            }
            let environment = op.environment_id;
            let task = tokio::spawn(self.clone().execute(op));
            running.insert(environment, (id, task.abort_handle()));
        } else {
            tokio::spawn(self.clone().execute(op));
        }
    }

    fn acceptable(&self, op: &Operation) -> Result<(), String> {
        let c = &self.cluster.config;
        if op.cluster_id != c.cluster_id {
            return Err("the operation is for another cluster".into());
        }
        if op.deadline < Utc::now() {
            return Err("the operation is past its deadline".into());
        }
        let slots: Vec<&Slot> = match &op.action {
            Action::Deploy { slot, .. } | Action::Apply { slot, .. } | Action::Start { slot, .. } | Action::Stop { slot } | Action::Cancel { slot, .. }
            | Action::RunJob { slot, .. } | Action::Restart { slot, .. } | Action::Extend { slot, .. } | Action::Cleanup { slot, .. } | Action::Status { slot } | Action::Logs { slot, .. } => vec![slot],
            Action::Verify { slots } => slots.iter().collect(),
            Action::Pool { .. } => Vec::new(),
        };
        let pool = self.cluster.pool();
        if let Some(s) = slots.iter().find(|s| !pool.contains(&s.namespace)) {
            return Err(format!("{} is not a pool namespace", s.namespace));
        }
        match &op.action {
            Action::Deploy { workload, expires_at, .. } => {
                if *expires_at <= Utc::now() {
                    return Err("the environment has already expired".into());
                }
                cluster::check(c, workload)
            }
            Action::Apply { expires_at, .. } | Action::Start { expires_at, .. } if *expires_at <= Utc::now() => {
                Err("the environment has already expired".into())
            }
            Action::Apply { plan, .. } | Action::Start { plan, .. } | Action::Cleanup { plan: Some(plan), .. } => plan::check(c, plan),
            Action::RunJob { plan, job, .. } => match plan.spec.service(job) {
                Some(Service::Job(_)) => plan::check(c, plan),
                _ => Err(format!("there is no job '{job}'")),
            },
            Action::Logs { service: Some(s), .. } | Action::Restart { service: Some(s), .. } if !is_slug(s) => Err(format!("'{s}' is not a service")),
            _ => Ok(()),
        }
    }

    async fn execute(self: Arc<Self>, op: Operation) {
        let (id, env, name, change) = (op.operation_id, op.environment_id, op.action.name(), op.action.is_change());
        info!(operation = %id, environment = %env, action = name, "started");
        let cleanup = matches!(op.action, Action::Cleanup { .. });
        let outcome = self.perform(op).await;
        match &outcome {
            Outcome::Done { .. } => info!(operation = %id, action = name, "done"),
            Outcome::Rejected { reason } | Outcome::Failed { reason } | Outcome::Retry { reason } => warn!(operation = %id, action = name, "{reason}"),
        }
        if change {
            let gone = cleanup && matches!(outcome, Outcome::Done { .. });
            self.finish(env, id, &outcome, gone).await;
        }
        self.answer(id, outcome).await;
    }

    async fn finish(&self, env: Uuid, op: Uuid, outcome: &Outcome, gone: bool) {
        let mut ledger = self.ledger.lock().await;
        ledger.finish(env, op, outcome, gone);
        if let Err(e) = ledger.save(&self.cluster.client, &self.cluster.config.namespace).await {
            error!("cannot write the ledger: {e:#}");
        }
    }

    async fn perform(&self, op: Operation) -> Outcome {
        let c = &self.cluster;
        let env = op.environment_id;
        let retry = |e: anyhow::Error| Outcome::Retry { reason: format!("{e:#}") };
        let done = |r: Result<(), String>| r.map_or_else(|reason| Outcome::Failed { reason }, |()| Outcome::Done { data: Value::Null });
        let data = |r: Result<Value>| r.map_or_else(retry, |data| Outcome::Done { data });
        match op.action {
            Action::Verify { slots } => match c.verify(env, &slots).await {
                Ok(checks) => Outcome::Done { data: json!({"checks": checks}) },
                Err(reason) => Outcome::Failed { reason },
            },
            Action::Pool { namespaces, quotas } => done(self.furnish(provision::Wanted { namespaces: namespaces.into_iter().collect(), quotas }).await),
            // Only the ledger changes, and it already has.
            Action::Extend { .. } => Outcome::Done { data: Value::Null },
            Action::Deploy { slot, workload, .. } => {
                if let Err(reason) = c.confirm(&slot).await {
                    return Outcome::Rejected { reason };
                }
                if let Err(reason) = c.owned(&slot.namespace, env).await {
                    return Outcome::Rejected { reason };
                }
                if let Err(e) = c.deploy(&slot, env, op.generation, &workload).await {
                    return retry(e);
                }
                match c.settled(&slot.namespace, Duration::from_secs(420)).await {
                    Ok(()) => Outcome::Done { data: Value::Null },
                    Err(Ok(reason)) => Outcome::Failed { reason },
                    Err(Err(e)) => retry(e),
                }
            }
            Action::Apply { ref slot, ref plan, .. } | Action::Start { ref slot, ref plan, .. } => {
                for r in [c.confirm(slot).await, c.owned(&slot.namespace, env).await] {
                    if let Err(reason) = r {
                        return Outcome::Rejected { reason };
                    }
                }
                let (hook, jobs_done) = match &op.action {
                    Action::Apply { done, .. } => (Hook::BeforeDeploy, done.as_slice()),
                    _ => (Hook::BeforeStart, [].as_slice()),
                };
                let note = |steps| -> BoxFuture<'_, ()> { Box::pin(self.send(FromAgent::Progress { operation_id: op.operation_id, steps })) };
                let left = (op.deadline - Utc::now()).to_std().unwrap_or_default();
                let result = match self.key().await {
                    Ok(key) => timeout(left, self.run(slot, plan, env, op.generation, &key).all(hook, jobs_done, &note)).await,
                    Err(e) => return retry(e),
                };
                done(result.unwrap_or_else(|_| Err("the deployment ran out of time".into())))
            }
            Action::RunJob { slot, plan, job } => {
                if let Err(reason) = c.owned(&slot.namespace, env).await {
                    return Outcome::Rejected { reason };
                }
                let Some(Service::Job(j)) = plan.spec.service(&job) else { return Outcome::Rejected { reason: format!("there is no job '{job}'") } };
                let run = self.run(&slot, &plan, env, op.generation, "");
                if let Err(reason) = run.values().await {
                    return Outcome::Failed { reason };
                }
                // Its earlier runs only crowd the log.
                if let Err(reason) = c.drop_jobs(&slot.namespace, env, |old| run::ended(old, &job)).await {
                    return Outcome::Failed { reason };
                }
                done(run.job(j, None).await)
            }
            Action::Stop { slot } => done(c.stop(&slot.namespace, env).await),
            // The plan itself ended when this operation took its place.
            Action::Cancel { slot, force } => done(c.settle_jobs(&slot.namespace, env, force).await),
            Action::Restart { slot, service } => match c.owned(&slot.namespace, env).await {
                Ok(()) => data(c.restart(&slot.namespace, env, service.as_deref()).await.map(|()| Value::Null)),
                Err(reason) => Outcome::Rejected { reason },
            },
            Action::Cleanup { slot, plan } => {
                let notes = self.farewell(&slot, env, plan, false).await;
                match self.clean(&slot, env).await {
                    Outcome::Done { .. } => Outcome::Done { data: json!({"notes": notes}) },
                    other => other,
                }
            }
            Action::Status { slot } | Action::Logs { slot, .. } if self.ledger.lock().await.holder(&slot.namespace) != Some(env) => {
                Outcome::Rejected { reason: NOT_HERE.into() }
            }
            Action::Status { slot } => data(c.status(&slot.namespace, env).await),
            Action::Logs { slot, lines, service } => data(c.logs(&slot.namespace, service.as_deref(), lines).await),
        }
    }

    /// Has the provisioner make and remove namespaces until there are exactly these besides the chart's.
    async fn furnish(&self, asked: provision::Wanted) -> Result<(), String> {
        let c = &self.cluster;
        let Some(rules) = &c.config.provision else { return Err("the agent was installed without provisioner.enabled".into()) };
        let wanted = &asked.namespaces;
        if let Some(n) = wanted.iter().find(|n| !provision::allowed(n, &rules.prefix) || c.config.pool.contains(n)) {
            return Err(format!("{n} is not a name under {} that is still free", rules.prefix));
        }
        for (n, q) in &asked.quotas {
            let rules = rules.quota.as_ref().ok_or("the agent was installed without provisioner.maxQuota")?;
            q.within(&rules.max).map_err(|why| format!("{n}: {why}"))?;
        }
        if wanted.len() > rules.max {
            return Err(format!("this cluster allows {} namespaces besides the installed ones", rules.max));
        }
        let text = |e: anyhow::Error| format!("{e:#}");
        // The state counts as well: it knows what an interrupted removal left.
        let state = async || provision::read::<provision::State>(&c.client, &c.config.namespace, provision::STATE).await.map(Option::unwrap_or_default).map_err(text);
        let known = state().await?.made;
        let gone: Vec<String> = c.pool().into_iter().filter(|n| !c.config.pool.contains(n)).chain(known).filter(|n| !wanted.contains(n)).collect();
        {
            let mut ledger = self.ledger.lock().await;
            let inside = |e: &Entry| !e.gone && gone.contains(&e.slot.namespace);
            if let Some((env, e)) = ledger.environments.iter().find(|(_, e)| inside(e) && e.farewell.is_none()) {
                return Err(format!("{} still holds environment {env}", e.slot.namespace));
            }
            // Those left could not be cleaned; whatever remains of them goes with the namespace.
            ledger.environments.values_mut().filter(|e| inside(e)).for_each(|e| e.gone = true);
            ledger.save(&c.client, &c.config.namespace).await.map_err(text)?;
        }
        *c.made.write().expect("lock") = asked.clone();
        provision::write(&c.client, &c.config.namespace, provision::WANTED, &asked).await.map_err(text)?;
        let started = Instant::now();
        loop {
            let state = state().await?;
            let mut left: Vec<String> = gone.iter().filter(|n| state.made.contains(*n)).map(|n| format!("{n} is still being deleted")).collect();
            for n in wanted {
                if state.quotas.get(n) != asked.quotas.get(n) {
                    left.push(format!("{n}: its quota is being changed"));
                }
                if let Err(e) = c.inspect(n).await {
                    left.push(format!("{n}: {e:#}"));
                }
            }
            if left.is_empty() {
                // So that Veyra knows them before it hears that they are there.
                self.send(FromAgent::Heartbeat { report: self.report().await }).await;
                return Ok(());
            }
            let problem = wanted.iter().chain(&gone).find_map(|n| state.problems.get(n));
            if started.elapsed() > Duration::from_secs(if problem.is_some() { 15 } else { 90 }) {
                return Err(problem.cloned().unwrap_or_else(|| left.join(", ")));
            }
            sleep(Duration::from_secs(1)).await;
        }
    }

    fn run<'a>(&'a self, slot: &'a Slot, plan: &'a Plan, environment: Uuid, generation: i64, key: &'a str) -> Run<'a> {
        Run { cluster: &self.cluster, namespace: &slot.namespace, generation, objects: Objects { config: &self.cluster.config, plan, environment, key } }
    }

    /// Known to this agent and Veyra only, and the same after a restart.
    async fn key(&self) -> Result<String> {
        self.cluster.secret(IDENTITY).await?.and_then(|mut s| s.remove("credential")).context("the agent has no identity")
    }

    /// Runs the jobs for `before_delete`, unless this end already did, and says what went wrong.
    async fn farewell(&self, slot: &Slot, env: Uuid, plan: Option<Plan>, kept: bool) -> Vec<String> {
        let c = &self.cluster;
        let Some(begun) = self.ledger.lock().await.environments.get(&env).and_then(|e| e.farewell.clone()) else { return Vec::new() };
        if let Some(notes) = begun.notes {
            return notes;
        }
        let mut notes = Vec::new();
        if let Some(plan) = plan.filter(|p| plan::jobs(&p.spec, Hook::BeforeDelete).next().is_some())
            && c.confirm(slot).await.is_ok()
            && c.owned(&slot.namespace, env).await.is_ok()
        {
            notes = c.last_wishes(&self.run(slot, &plan, env, begun.generation, ""), kept).await;
            for n in &notes {
                warn!(environment = %env, "before delete: {n}");
            }
        }
        self.record(env, |e| e.farewell = Some(Farewell { generation: begun.generation, notes: Some(notes.clone()) })).await;
        notes
    }

    async fn record(&self, env: Uuid, change: impl FnOnce(&mut Entry)) {
        let mut ledger = self.ledger.lock().await;
        if let Some(e) = ledger.environments.get_mut(&env) {
            change(e);
            e.updated_at = Utc::now();
        }
        if let Err(e) = ledger.save(&self.cluster.client, &self.cluster.config.namespace).await {
            error!("cannot write the ledger: {e:#}");
        }
    }

    async fn clean(&self, slot: &Slot, env: Uuid) -> Outcome {
        let c = &self.cluster;
        // A namespace that was recreated, or holds someone else's workload, is not ours to empty.
        for r in [c.confirm(slot).await, c.owned(&slot.namespace, env).await] {
            if let Err(reason) = r {
                return Outcome::Rejected { reason };
            }
        }
        match c.clean(&slot.namespace, env).await {
            Ok(()) => Outcome::Done { data: Value::Null },
            Err(reason) => Outcome::Failed { reason },
        }
    }

    /// Ends expired previews when the control plane has been away too long to do it.
    async fn expire_offline(self: Arc<Self>) {
        let mut tick = interval(Duration::from_secs(15));
        loop {
            tick.tick().await;
            let (contact, clock) = *self.contact.lock().await;
            if contact.elapsed().as_secs() as i64 <= OFFLINE_SECS || !self.cluster.config.offline_cleanup {
                continue;
            }
            let now = Utc::now();
            // Held throughout, so an operation arriving now either comes first or takes over.
            let mut running = self.running.lock().await;
            let due: Vec<(Uuid, Slot, bool)> = {
                let ledger = self.ledger.lock().await;
                ledger.environments.iter().filter(|(_, e)| !e.gone && e.expires_at <= now).map(|(id, e)| (*id, e.slot.clone(), e.farewell.is_some())).collect()
            };
            if !due.is_empty() && !clock {
                warn!(due = due.len(), "expired previews are kept: the clock was never confirmed");
                continue;
            }
            for (env, slot, ending) in due {
                match running.remove(&env) {
                    Some(end) if ending && !end.1.is_finished() => {
                        running.insert(env, end);
                        continue;
                    }
                    Some((_, late)) => late.abort(),
                    None => {}
                }
                info!(environment = %env, "its time is up and the control plane is away, cleaning");
                // Its last jobs may take a while, and hold up nobody else's.
                let task = tokio::spawn(self.clone().end(env, slot));
                running.insert(env, (Uuid::nil(), task.abort_handle()));
            }
        }
    }

    async fn end(self: Arc<Self>, env: Uuid, slot: Slot) {
        self.record(env, |e| { e.farewell.get_or_insert(Farewell { generation: e.generation, notes: None }); }).await;
        let plan = self.cluster.kept_plan(&slot.namespace).await.unwrap_or_else(|e| {
            warn!(environment = %env, "ending without its last jobs: {e:#}");
            None
        });
        self.farewell(&slot, env, plan, true).await;
        match self.clean(&slot, env).await {
            Outcome::Done { .. } => self.record(env, |e| e.gone = true).await,
            Outcome::Rejected { reason } | Outcome::Failed { reason } | Outcome::Retry { reason } => warn!(environment = %env, "kept: {reason}"),
        }
    }
}
