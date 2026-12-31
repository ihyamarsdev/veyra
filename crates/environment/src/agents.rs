//! Clusters behind an agent: leasing pool namespaces and handing over operations.
//!
//! An operation is a row. Whichever API process holds the agent's connection sends it and stores
//! the answer, so workers need no connection of their own and nothing is lost when one drops.
use crate::{Engine, status::event};
use anyhow::{Context, Result};
use chrono::{DateTime, Duration, Utc};
use veyra_agent_protocol::{Action, Amounts, Check, OFFLINE_SECS, Outcome, Slot, Workload, passed};
use veyra_core::{Error, policy::{Cpu, Memory, Quota}};
use veyra_database::{Cluster, Environment, RegistryConnection, fetch};
use veyra_queue::Job;
use veyra_registry::Connection;
use serde_json::{Value, json};
use sqlx::{PgConnection, types::Json};
use std::time::Duration as Wait;
use uuid::Uuid;

pub fn is_online(c: &Cluster) -> bool {
    c.last_heartbeat_at.is_some_and(|t| t > Utc::now() - Duration::seconds(OFFLINE_SECS))
}

/// Whether the agent changed on a cluster that had passed its checks. Until they pass again, environments
/// that have a place go on there, and the others wait.
pub fn renewing(c: &Cluster) -> bool {
    c.mode == "agent" && c.status == "connected" && c.draining_at.is_none() && is_online(c) && c.verified_fingerprint.is_some()
        && c.report.as_ref().is_some_and(|r| r["domain"] == c.preview_domain.as_str())
}

/// Why a cluster cannot take new deployments, if so.
pub fn blocked(c: &Cluster) -> Option<&'static str> {
    if c.mode != "agent" {
        return None;
    }
    match c.status.as_str() {
        _ if c.draining_at.is_some() => Some("the cluster is being disconnected"),
        "deployed" if is_online(c) => None,
        _ if renewing(c) => None,
        "deployed" | "disconnected" => Some("the cluster's agent is not connected"),
        _ => Some("the cluster has not passed verification yet"),
    }
}

pub(crate) fn connection(r: &RegistryConnection) -> Connection<'_> {
    Connection {
        role_arn: &r.role_arn,
        account_id: &r.account_id,
        region: &r.region,
        external_id: &r.external_id,
        repositories: &r.repositories,
    }
}

impl Engine {
    /// The slot an environment holds, or a free one now held by it. `None` when the pool is full.
    /// Of those that allow `need`, the smallest, so that the large ones are left for who needs them.
    pub(crate) async fn lease(&self, db: &mut PgConnection, cluster: Uuid, environment: Uuid, need: &Quota) -> Result<Option<Slot>> {
        if let Some(slot) = self.leased(db, environment).await? {
            return Ok(Some(slot));
        }
        // `skip locked` lets two workers take different slots; the unique index has the last word.
        let slot: Option<(String, String)> = sqlx::query_as(
            "insert into namespace_leases (cluster_id, namespace, uid, environment_id)
             select cluster_id, namespace, uid, $2 from namespace_slots s
             where cluster_id = $1 and usable and quarantined_at is null
               and not exists (select 1 from namespace_leases l where l.cluster_id = s.cluster_id
                   and l.namespace = s.namespace and l.released_at is null)
               and coalesce(requests_cpu >= $3, true) and coalesce(requests_memory >= $4, true) and coalesce(limits_cpu >= $5, true) and coalesce(limits_memory >= $6, true)
             order by limits_memory, limits_cpu, namespace limit 1 for update of s skip locked
             returning namespace, uid",
        )
        .bind(cluster)
        .bind(environment)
        .bind(need.requests_cpu.map_or(0, |v| v.0))
        .bind(need.requests_memory.map_or(0, |v| v.0))
        .bind(need.limits_cpu.map_or(0, |v| v.0))
        .bind(need.limits_memory.map_or(0, |v| v.0))
        .fetch_optional(db)
        .await?;
        Ok(slot.map(|(namespace, uid)| Slot { namespace, uid }))
    }

    /// Why no namespace of the cluster, or not the one the environment has, can ever hold it.
    pub(crate) async fn too_big(&self, db: &mut PgConnection, cluster: Uuid, need: &Quota, namespace: Option<&str>) -> Result<Option<String>> {
        let sizes: Vec<Vec<i64>> = sqlx::query_scalar(
            "select array[coalesce(requests_cpu, $3), coalesce(requests_memory, $3), coalesce(limits_cpu, $3), coalesce(limits_memory, $3)]
             from namespace_slots where cluster_id = $1 and ($2::text is null or namespace = $2)",
        )
        .bind(cluster)
        .bind(namespace)
        .bind(i64::MAX)
        .fetch_all(db)
        .await?;
        let wants = [need.requests_cpu.map(|v| v.0), need.requests_memory.map(|v| v.0), need.limits_cpu.map(|v| v.0), need.limits_memory.map(|v| v.0)].map(Option::unwrap_or_default);
        if sizes.is_empty() || sizes.iter().any(|s| s.iter().zip(wants).all(|(has, wants)| *has >= wants)) {
            return Ok(None);
        }
        let most = |i: usize| sizes.iter().map(|s| s[i]).max().unwrap_or_default();
        let cpu = |v: i64| Cpu(v).to_string();
        let memory = |v: i64| Memory(v).to_string();
        let lacks: Vec<String> = [("requested CPU", &cpu as &dyn Fn(i64) -> String), ("requested memory", &memory), ("CPU limit", &cpu), ("memory limit", &memory)]
            .into_iter()
            .enumerate()
            .filter(|(i, _)| wants[*i] > most(*i))
            .map(|(i, (what, show))| format!("{} of {what} where {} is allowed", show(wants[i]), show(most(i))))
            .collect();
        let whose = if namespace.is_some() { "its namespace" } else { "any namespace of this cluster" };
        // Each number fits somewhere, and never all in one place.
        let lacks = if lacks.is_empty() { "CPU and memory together".into() } else { lacks.join(", ") };
        Ok(Some(format!("its services need more than {whose} allows: {lacks}. Lower their limits, or have the namespace's quota raised under Clusters")))
    }

    pub(crate) async fn leased(&self, db: &mut PgConnection, environment: Uuid) -> Result<Option<Slot>> {
        let slot: Option<(String, String)> =
            sqlx::query_as("select namespace, uid from namespace_leases where environment_id = $1 and released_at is null")
                .bind(environment)
                .fetch_optional(db)
                .await?;
        Ok(slot.map(|(namespace, uid)| Slot { namespace, uid }))
    }

    /// Gives a slot back, or sets it aside if it did not come clean, and wakes whoever waits for one.
    pub(crate) async fn release(&self, db: &mut PgConnection, cluster: Uuid, environment: Uuid, dirty: Option<&str>) -> Result<()> {
        let namespace: Option<String> = sqlx::query_scalar(
            "update namespace_leases set released_at = now() where environment_id = $1 and released_at is null returning namespace",
        )
        .bind(environment)
        .fetch_optional(&mut *db)
        .await?;
        let Some(namespace) = namespace else { return Ok(()) };
        if let Some(problem) = dirty {
            sqlx::query("update namespace_slots set quarantined_at = now(), problem = $3 where cluster_id = $1 and namespace = $2")
                .bind(cluster)
                .bind(&namespace)
                .bind(problem)
                .execute(&mut *db)
                .await?;
        }
        self.wake_waiting(db, cluster).await
    }

    /// The checks go first if the agent changed: whoever waits needs them, and they need two places.
    pub(crate) async fn wake_waiting(&self, db: &mut PgConnection, cluster: Uuid) -> Result<()> {
        let Some(c) = fetch!(&mut *db, Cluster, "clusters", cluster).await? else { return Ok(()) };
        if renewing(&c) {
            let key = format!("verify:{cluster}");
            let due: bool = sqlx::query_scalar(
                "select count(*) >= 2 and not exists (select 1 from jobs where key = $2 and status in ('queued', 'running'))
                 from namespace_slots s where cluster_id = $1 and usable and quarantined_at is null
                   and not exists (select 1 from namespace_leases l where l.cluster_id = s.cluster_id
                       and l.namespace = s.namespace and l.released_at is null)",
            )
            .bind(cluster)
            .bind(&key)
            .fetch_one(&mut *db)
            .await?;
            if due {
                veyra_queue::enqueue(db, "verify_cluster", &key, json!({"cluster": cluster}), Uuid::new_v4(), Default::default()).await?;
            }
            return Ok(());
        }
        if blocked(&c).is_some() {
            return Ok(());
        }
        let waiting: Vec<Uuid> = sqlx::query_scalar(
            "select id from environments where cluster_id = $1 and status = 'waiting_capacity' order by updated_at limit 20",
        )
        .bind(cluster)
        .fetch_all(&mut *db)
        .await?;
        for id in waiting {
            self.enqueue(db, "deploy", id, Uuid::new_v4()).await?;
        }
        Ok(())
    }

    /// Records an operation for the agent. A change cancels every earlier change of the environment.
    pub(crate) async fn submit(
        &self,
        cluster: Uuid,
        environment: Uuid,
        action: &Action,
        extra: Value,
        seconds: i64,
        correlation: Uuid,
    ) -> Result<Uuid> {
        let mut tx = self.db.begin().await?;
        let generation: Option<i64> = if action.is_change() {
            sqlx::query("update agent_operations set status = 'cancelled', finished_at = now()
                         where environment_id = $1 and status in ('pending', 'sent', 'acknowledged') and action not in ('status', 'logs')")
                .bind(environment)
                .execute(&mut *tx)
                .await?;
            sqlx::query_scalar("update environments set generation = generation + 1 where id = $1 returning generation")
        } else {
            sqlx::query_scalar("select generation from environments where id = $1")
        }
        .bind(environment)
        .fetch_optional(&mut *tx)
        .await?;
        // One that only the agent knows is still counted from where the agent is.
        let generation = match generation {
            None if action.is_change() => sqlx::query_scalar("select held_generation + 1 from namespace_slots where cluster_id = $1 and held_by = $2").bind(cluster).bind(environment).fetch_optional(&mut *tx).await?,
            known => known,
        };
        let mut payload = serde_json::to_value(action)?;
        if let Some(extra) = extra.as_object() {
            payload.as_object_mut().context("action")?.extend(extra.clone());
        }
        let id = sqlx::query_scalar(
            "insert into agent_operations (cluster_id, environment_id, generation, action, payload, correlation_id, deadline)
             values ($1, $2, $3, $4, $5, $6, now() + make_interval(secs => $7)) returning id",
        )
        .bind(cluster)
        .bind(environment)
        .bind(generation.unwrap_or(0))
        .bind(action.name())
        .bind(payload)
        .bind(correlation)
        .bind(seconds as f64)
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(id)
    }

    /// The newest change to an environment if it is one of `actions`, for that deployment or request, and the
    /// agent has it or has ended it. Whoever takes over from a lost worker follows it: asking again would run the jobs twice.
    pub(crate) async fn underway(&self, environment: Uuid, actions: &[&str], deployment: Option<Uuid>) -> Result<Option<Uuid>> {
        Ok(sqlx::query_scalar(
            "select o.id from agent_operations o join environments e on e.id = o.environment_id and e.generation = o.generation
             where e.id = $1 and o.action = any($2) and ($3::text is null or o.payload ->> 'deployment' = $3)
               and (o.status in ('pending', 'sent', 'acknowledged') and o.deadline > now() or o.status = 'done' and o.outcome ->> 'outcome' <> 'retry')",
        )
        .bind(environment)
        .bind(actions)
        .bind(deployment.map(|d| d.to_string()))
        .fetch_optional(&self.db)
        .await?)
    }

    /// The answer to an operation, once there is one. `None` after it was cancelled or timed out.
    pub(crate) async fn answer(&self, id: Uuid) -> Result<std::ops::ControlFlow<Option<Outcome>>> {
        use std::ops::ControlFlow::*;
        let row: Option<(String, Option<Json<Outcome>>, DateTime<Utc>)> =
            sqlx::query_as("select status, outcome, deadline from agent_operations where id = $1")
                .bind(id)
                .fetch_optional(&self.db)
                .await?;
        Ok(match row {
            Some((s, Some(o), _)) if s == "done" => Break(Some(o.0)),
            Some((s, _, deadline)) if s != "cancelled" && deadline > Utc::now() => Continue(()),
            _ => Break(None),
        })
    }

    pub(crate) async fn wait(&self, id: Uuid) -> Result<Option<Outcome>> {
        loop {
            if let std::ops::ControlFlow::Break(o) = self.answer(id).await? {
                return Ok(o);
            }
            tokio::time::sleep(Wait::from_millis(400)).await;
        }
    }

    /// Asks the agent something and forgets the answer, which may be log text, once it is read.
    pub async fn ask(&self, c: &Cluster, env: &Environment, logs: Option<(i64, Option<String>)>) -> veyra_core::Result<Value> {
        let offline = || Error::conflict("the cluster's agent did not answer");
        if !is_online(c) {
            return Err(offline());
        }
        let slot = self.leased(&mut *self.db.acquire().await.context("db")?, env.id).await?;
        let slot = slot.ok_or_else(|| Error::conflict("the environment has no namespace yet"))?;
        let action = match logs {
            Some((lines, service)) => Action::Logs { slot, lines, service },
            None => Action::Status { slot },
        };
        let id = self.submit(c.id, env.id, &action, json!({}), 10, Uuid::new_v4()).await?;
        let answer = self.wait(id).await;
        sqlx::query("delete from agent_operations where id = $1").bind(id).execute(&self.db).await.context("forgetting")?;
        match answer? {
            Some(Outcome::Done { data }) => Ok(data),
            Some(Outcome::Rejected { reason } | Outcome::Failed { reason } | Outcome::Retry { reason }) => Err(Error::Conflict(reason)),
            None => Err(offline()),
        }
    }

    /// A longer life counts only once the agent, which may have to end it alone, knows.
    pub(crate) async fn confirm_expiry(&self, env: &Environment, expires_at: DateTime<Utc>, correlation: Uuid) -> veyra_core::Result<()> {
        let c = self.cluster_of(env).await?;
        if c.mode != "agent" {
            return Ok(());
        }
        let Some(slot) = self.leased(&mut *self.db.acquire().await.context("db")?, env.id).await? else { return Ok(()) };
        if !is_online(&c) {
            return Err(Error::conflict("the cluster's agent is not connected"));
        }
        // A deployment in progress carries its own expiry; interrupting it would strand the environment.
        if !["ready", "health_check_failed", "stopped", "build_failed", "deploy_failed", "cancelled"].contains(&env.status.as_str()) {
            return Err(Error::conflict(format!("the environment is {}, try again when it is ready", env.status)));
        }
        if self.job_underway(&mut *self.db.acquire().await.context("db")?, env.id).await.context("looking for jobs")? {
            return Err(Error::conflict("a job is running, try again when it is done"));
        }
        let id = self.submit(c.id, env.id, &Action::Extend { slot, expires_at }, json!({}), 15, correlation).await?;
        match self.wait(id).await? {
            Some(Outcome::Done { .. }) => Ok(()),
            Some(Outcome::Rejected { reason } | Outcome::Failed { reason } | Outcome::Retry { reason }) => Err(Error::Conflict(reason)),
            None => Err(Error::conflict("the cluster's agent did not confirm in time")),
        }
    }

    pub async fn cluster_of(&self, env: &Environment) -> veyra_core::Result<Cluster> {
        let c = fetch!(&self.db, Cluster, "clusters", env.cluster_id).await.context("loading cluster")?;
        c.ok_or(Error::NotFound("cluster"))
    }

    /// The operation as the agent gets it. Variables are decrypted only here, on their way out.
    pub async fn assemble(&self, environment: Uuid, payload: Value) -> Result<Action> {
        let mut action: Action = serde_json::from_value(payload)?;
        if let Action::Deploy { workload, application_id, .. } = &mut action {
            (workload.variables, workload.secrets) = self.variables(*application_id, environment).await?;
        }
        // Operations recorded by hand, as the tests do, bring values along; the engine's never do.
        match &mut action {
            Action::Apply { plan, .. } | Action::Start { plan, .. } | Action::RunJob { plan, .. } if plan.values.is_empty() => plan.values = self.values(environment, &plan.spec).await?,
            // A secret that can no longer be read costs the last jobs, not the cleanup.
            Action::Cleanup { plan: given @ Some(_), .. } if given.as_ref().is_some_and(|p| p.values.is_empty()) => match self.values(environment, &given.as_ref().context("plan")?.spec).await {
                Ok(values) => given.as_mut().context("plan")?.values = values,
                Err(e) => {
                    tracing::warn!(%environment, "deleting without the jobs before it: {e:#}");
                    *given = None;
                }
            },
            _ => {}
        }
        Ok(action.for_agent())
    }

    /// The image pinned by the digest the registry holds for it.
    pub(crate) async fn pin(&self, c: &Cluster, image: &str, digest: Option<&str>) -> Result<String, String> {
        let registry = match c.registry_id {
            Some(id) => fetch!(&self.db, RegistryConnection, "registry_connections", id).await.map_err(|e| e.to_string())?,
            None => None,
        };
        let registry = registry.filter(|r| r.status == "verified").ok_or("the cluster has no verified registry connection")?;
        connection(&registry).resolve(image, digest).await.map_err(|e| format!("{e:#}"))
    }

    pub(crate) async fn run_verify_registry(&self, job: &Job) -> Result<()> {
        let id: Uuid = serde_json::from_value(job.payload["registry"].clone())?;
        let Some(r) = fetch!(&self.db, RegistryConnection, "registry_connections", id).await? else { return Ok(()) };
        let checks = connection(&r).verify().await;
        let status = if passed(&checks) { "verified" } else { "failed" };
        sqlx::query("update registry_connections set status = $2, checks = $3, verified_at = now() where id = $1")
            .bind(id)
            .bind(status)
            .bind(Json(checks))
            .execute(&self.db)
            .await?;
        Ok(())
    }

    /// Acceptance checks with two borrowed slots. Passing them is what makes a cluster usable.
    pub(crate) async fn run_verify_cluster(&self, job: &Job) -> Result<()> {
        let id: Uuid = serde_json::from_value(job.payload["cluster"].clone())?;
        let Some(c) = fetch!(&self.db, Cluster, "clusters", id).await? else { return Ok(()) };
        let runs = [Uuid::new_v4(), Uuid::new_v4()];
        let mut db = self.db.acquire().await?;
        let mut slots = Vec::new();
        for run in runs {
            slots.extend(self.lease(&mut db, id, run, &Quota::default()).await?);
        }
        use veyra_agent_protocol::Verdict::*;
        let mut dirty = None;
        let mut checks = Vec::new();
        // Too few places say nothing about the cluster, so what is known of it stays.
        let short = slots.len() < 2;
        checks.push(match is_online(&c) {
            true => Check::new("Agent connection", Pass, "heartbeats arrive", ""),
            false => Check::new("Agent connection", Fail, "no recent heartbeat", "Check the agent's pod and its outbound path on port 443."),
        });
        checks.push(match &self.registry_status(&c).await? {
            Some(s) if s == "verified" => Check::new("Registry connection", Pass, "verified", ""),
            _ => Check::new("Registry connection", Fail, "the ECR connection is not verified", "Verify it, then run the checks again."),
        });
        match <[Slot; 2]>::try_from(slots) {
            Err(_) => checks.push(Check::new("Namespace pool", Fail, "two free namespaces are needed", if c.verified_fingerprint.is_some() { "The checks run by themselves once two are free. Until then, environments that have a place can still be deployed." } else { "Add pool namespaces through GitOps, or delete an environment." })),
            Ok(slots) if is_online(&c) => {
                let op = self.submit(id, runs[0], &Action::Verify { slots }, json!({}), 420, job.correlation_id).await?;
                match self.wait(op).await? {
                    Some(Outcome::Done { data }) => checks.extend(serde_json::from_value::<Vec<Check>>(data["checks"].clone())?),
                    Some(Outcome::Failed { reason }) => {
                        checks.push(Check::new("Cleanup", Fail, &reason, "Inspect the two pool namespaces, then release them."));
                        dirty = Some(reason);
                    }
                    Some(Outcome::Rejected { reason } | Outcome::Retry { reason }) => {
                        checks.push(Check::new("Agent checks", Fail, reason, "Read the agent's log."))
                    }
                    // It may still be at work in there.
                    None => {
                        checks.push(Check::new("Agent checks", Unknown, "the agent did not finish in time", "Read the agent's log, then try again."));
                        dirty = Some("verification did not finish".into());
                    }
                }
            }
            Ok(_) => {}
        }
        let mut tx = self.db.begin().await?;
        let ok = passed(&checks);
        // Bound to the configuration that was tested; the agent reporting another one voids it.
        sqlx::query(
            "update clusters set checks = $2, verified_at = now(),
                 verified_fingerprint = case when $3 then report ->> 'fingerprint' when $4 then verified_fingerprint end,
                 status = case when status in ('connected', 'deployed') and not $4 then case when $3 then 'deployed' else 'connected' end else status end
             where id = $1",
        )
        .bind(id)
        .bind(Json(checks))
        .bind(ok)
        .bind(short)
        .execute(&mut *tx)
        .await?;
        // Last, as it wakes whoever waited for the result.
        for run in runs {
            self.release(&mut tx, id, run, dirty.as_deref()).await?;
        }
        Ok(tx.commit().await?)
    }

    async fn registry_status(&self, c: &Cluster) -> Result<Option<String>> {
        Ok(sqlx::query_scalar("select status from registry_connections where id = $1").bind(c.registry_id).fetch_optional(&self.db).await?)
    }

    /// Cleans a quarantined slot again and frees it if that works.
    pub(crate) async fn run_clean_slot(&self, job: &Job) -> Result<()> {
        let cluster: Uuid = serde_json::from_value(job.payload["cluster"].clone())?;
        let namespace = job.payload["namespace"].as_str().context("namespace")?;
        let last: Option<(String, Uuid)> = sqlx::query_as(
            "select s.uid, coalesce(s.held_by, l.environment_id) from namespace_slots s left join namespace_leases l using (cluster_id, namespace)
             where s.cluster_id = $1 and s.namespace = $2 and s.quarantined_at is not null and coalesce(s.held_by, l.environment_id) is not null
             order by l.created_at desc nulls last limit 1",
        )
        .bind(cluster)
        .bind(namespace)
        .fetch_optional(&self.db)
        .await?;
        let Some((uid, environment)) = last else { return Ok(()) };
        let slot = Slot { namespace: namespace.into(), uid };
        let op = self.submit(cluster, environment, &Action::Cleanup { slot, plan: None }, json!({}), 240, job.correlation_id).await?;
        let problem = match self.wait(op).await? {
            Some(Outcome::Done { .. }) => None,
            Some(Outcome::Rejected { reason } | Outcome::Failed { reason } | Outcome::Retry { reason }) => Some(reason),
            None => Some("the agent did not answer".into()),
        };
        let mut db = self.db.acquire().await?;
        if problem.is_none() {
            self.forget(&mut db, environment).await?;
        }
        sqlx::query(
            "update namespace_slots set problem = $3, quarantined_at = case when $3::text is null then null else quarantined_at end, held_by = case when $3::text is null then null else held_by end
             where cluster_id = $1 and namespace = $2",
        )
        .bind(cluster)
        .bind(namespace)
        .bind(problem)
        .execute(&mut *db)
        .await?;
        self.wake_waiting(&mut db, cluster).await
    }

    /// Brings the namespaces asked for in Veyra to the cluster, and forgets the ones that are gone.
    pub(crate) async fn run_pool(&self, job: &Job) -> Result<()> {
        let cluster: Uuid = serde_json::from_value(job.payload["cluster"].clone())?;
        let as_of: DateTime<Utc> = sqlx::query_scalar("select now()").fetch_one(&self.db).await?;
        let rows: Vec<(String, bool, Option<Json<Quota>>)> = sqlx::query_as("select namespace, removing_at is not null, quota from cluster_namespaces where cluster_id = $1").bind(cluster).fetch_all(&self.db).await?;
        let (gone, wanted): (Vec<_>, Vec<_>) = rows.into_iter().partition(|r| r.1);
        let quotas = wanted.iter().filter_map(|r| Some((r.0.clone(), r.2.as_ref()?.0.clone()))).collect();
        let names = |v: Vec<(String, bool, Option<Json<Quota>>)>| v.into_iter().map(|r| r.0).collect::<Vec<_>>();
        let (gone, wanted) = (names(gone), names(wanted));
        let op = self.submit(cluster, Uuid::new_v4(), &Action::Pool { namespaces: wanted.clone(), quotas }, json!({}), 120, job.correlation_id).await?;
        let problem = match self.wait(op).await? {
            Some(Outcome::Done { .. }) => None,
            Some(Outcome::Rejected { reason } | Outcome::Failed { reason }) => Some(reason),
            Some(Outcome::Retry { reason }) if !job.is_last_attempt() => anyhow::bail!(reason),
            None if !job.is_last_attempt() => anyhow::bail!("the cluster's agent did not answer"),
            _ => Some("the cluster's agent did not answer".into()),
        };
        let mut tx = self.db.begin().await?;
        if problem.is_none() {
            for sql in ["delete from namespace_slots where cluster_id = $1 and namespace = any($2)", "delete from cluster_namespaces where cluster_id = $1 and namespace = any($2)"] {
                sqlx::query(sql).bind(cluster).bind(&gone).execute(&mut *tx).await?;
            }
        }
        // Those that were fine stay fine, whatever became of the others.
        sqlx::query(
            "update cluster_namespaces set problem = $3, ready_at = case when $3::text is null then coalesce(ready_at, now()) else ready_at end,
                 quota_changed_at = case when $3::text is null then null else quota_changed_at end
             where cluster_id = $1 and namespace = any($2) and (ready_at is null or removing_at is not null or quota_changed_at <= $4)",
        )
        .bind(cluster)
        .bind([wanted, gone].concat())
        .bind(problem)
        .bind(as_of)
        .execute(&mut *tx)
        .await?;
        self.wake_waiting(&mut tx, cluster).await?;
        Ok(tx.commit().await?)
    }

    pub(crate) async fn note(&self, env: Uuid, kind: &str, message: &str, correlation: Uuid) -> Result<()> {
        Ok(event(&mut *self.db.acquire().await?, env, kind, message, correlation).await?)
    }
}

pub(crate) fn amounts(v: (veyra_core::policy::Cpu, veyra_core::policy::Memory)) -> Amounts {
    Amounts { cpu: v.0.to_string(), memory: v.1.to_string() }
}

/// Everything about a workload except the variables, which are never written to the operation.
pub(crate) fn workload(image: String, d: &veyra_database::Deploy, p: &veyra_core::policy::Resolved) -> Workload {
    Workload {
        image,
        port: d.port,
        replicas: d.replicas,
        health_path: d.health_path.clone(),
        run_as_user: d.run_as_user,
        command: d.command.clone(),
        requests: amounts(p.requests),
        limits: amounts(p.limits),
        variables: Default::default(),
        secrets: Default::default(),
    }
}
