//! Periodic work: expiry, cron environments, reconciliation requests and housekeeping.
use crate::{ACTIVE, DeployRequest, Engine, Scope, Source, Trigger, status::event, transition};
use anyhow::Result;
use chrono::{DateTime, Utc};
use croner::Cron;
use veyra_core::policy::Policy;
use serde_json::json;
use std::{collections::BTreeMap, str::FromStr};
use tracing::warn;
use uuid::Uuid;

const ACTOR: &str = "scheduler";

impl Engine {
    /// Runs one round. Any number of schedulers may run; a lock lets one work at a time.
    pub async fn tick(&self) -> Result<()> {
        let mut lock = self.db.begin().await?;
        let leader: bool = sqlx::query_scalar("select pg_try_advisory_xact_lock(7236401)").fetch_one(&mut *lock).await?;
        if !leader {
            return Ok(());
        }
        // Independent parts: one failing must not stop the others.
        for (part, result) in [
            ("expiry", self.expire().await),
            ("warnings", self.warn_of_expiry().await),
            ("agents", self.watch_agents().await),
            ("clusters", self.watch_clusters().await),
            ("schedule", self.run_schedules().await),
            ("reconcile", self.request_reconciliation().await),
            ("purge", self.purge().await),
        ] {
            if let Err(e) = result {
                warn!(part, "scheduler part failed: {e:#}");
            }
        }
        Ok(lock.commit().await?)
    }

    async fn expire(&self) -> Result<()> {
        let due: Vec<(Uuid, Uuid)> =
            sqlx::query_as("select id, application_id from environments where expires_at <= now() and status = any($1)")
                .bind(ACTIVE)
                .fetch_all(&self.db)
                .await?;
        for (id, app) in due {
            let correlation = Uuid::new_v4();
            let mut tx = self.db.begin().await?;
            let scope = Scope::load(&mut tx, app).await?;
            let env = self.active(&mut tx, id).await?;
            // Extended between the query and the lock.
            if env.expires_at > Utc::now() {
                continue;
            }
            self.supersede(&mut tx, id).await?;
            transition(&mut tx, id, "expired", "TTL reached", correlation).await?;
            tx.commit().await?;
            if scope.policy(&env.policy).cleanup_on_expiration {
                self.delete(id, "TTL reached", ACTOR, correlation).await?;
            }
        }
        Ok(())
    }

    /// Says once per end that an environment has an hour left. Short-lived ones need no telling.
    async fn warn_of_expiry(&self) -> Result<()> {
        let mut tx = self.db.begin().await?;
        let due: Vec<Uuid> = sqlx::query_scalar(
            "update environments set warned_of = expires_at
             where status = any($1) and expires_at between now() and now() + interval '1 hour'
               and expires_at - created_at > interval '2 hours' and warned_of is distinct from expires_at returning id",
        )
        .bind(ACTIVE)
        .fetch_all(&mut *tx)
        .await?;
        for id in due {
            event(&mut tx, id, "expiring", "less than an hour left; extend it to keep it", Uuid::new_v4()).await?;
        }
        Ok(tx.commit().await?)
    }

    async fn watch_agents(&self) -> Result<()> {
        sqlx::query(
            "update clusters set status = 'disconnected' where mode = 'agent' and deleted_at is null
               and status in ('connected', 'deployed') and last_heartbeat_at < now() - make_interval(secs => $1)",
        )
        .bind(veyra_agent_protocol::OFFLINE_SECS as f64)
        .execute(&self.db)
        .await?;
        // An agent that was upgraded gets its checks without anyone asking for them.
        let changed: Vec<Uuid> = sqlx::query_scalar(
            "select id from clusters where mode = 'agent' and deleted_at is null and status = 'connected' and verified_fingerprint is not null",
        )
        .fetch_all(&self.db)
        .await?;
        let mut db = self.db.acquire().await?;
        for id in changed {
            self.wake_waiting(&mut db, id).await?;
        }
        Ok(())
    }

    async fn run_schedules(&self) -> Result<()> {
        // shortcut: reads every application each round, index enabled schedules past a few thousand.
        let apps: Vec<(Uuid, Option<DateTime<Utc>>)> = sqlx::query_as(
            "select a.id, a.scheduled_at from applications a join projects p on p.id = a.project_id
             where a.deleted_at is null and p.archived_at is null",
        )
        .fetch_all(&self.db)
        .await?;
        for (id, last) in apps {
            let scope = Scope::load(&mut *self.db.acquire().await?, id).await?;
            let schedule = scope.policy(&Policy::default()).scheduled;
            let now = Utc::now();
            let due = match (schedule.enabled, last) {
                (false, None) => continue,
                (false, Some(_)) => None,
                // Just enabled: count from now, do not catch up.
                (true, None) => Some(false),
                (true, Some(last)) => {
                    Some(Cron::from_str(&schedule.cron)?.find_next_occurrence(&last, false)? <= now)
                }
            };
            if due == Some(false) && last.is_some() {
                continue;
            }
            sqlx::query("update applications set scheduled_at = $2 where id = $1")
                .bind(id)
                .bind(due.map(|_| now))
                .execute(&self.db)
                .await?;
            if due != Some(true) {
                continue;
            }
            let request = DeployRequest {
                source: Source::Scheduled,
                branch: schedule.branch.unwrap_or(scope.application.default_branch),
                commit: None,
                verify_commit: false,
                digest: None,
                trigger: Trigger::Schedule,
                ttl: None,
                max_ttl: None,
                policy: Policy::default(),
                blueprint: None,
                overrides: Default::default(),
                variables: BTreeMap::new(),
                actor: ACTOR.into(),
                at: None,
                run: None,
                correlation_id: Uuid::new_v4(),
            };
            if let Err(e) = self.deploy(id, request).await {
                warn!(application = %id, "scheduled deployment refused: {e}");
            }
        }
        Ok(())
    }

    async fn request_reconciliation(&self) -> Result<()> {
        let clusters: Vec<Uuid> = sqlx::query_scalar(
            "select id from clusters where deleted_at is null
               and (last_checked_at is null or last_checked_at < now() - interval '5 minutes')",
        )
        .fetch_all(&self.db)
        .await?;
        let mut db = self.db.acquire().await?;
        for id in clusters {
            veyra_queue::enqueue(&mut db, "reconcile", &format!("cluster:{id}"), json!({"cluster": id}), Uuid::new_v4(), Default::default())
                .await?;
        }
        Ok(())
    }

    async fn purge(&self) -> Result<()> {
        for sql in [
            "delete from user_sessions where expires_at < now()",
            "delete from ci_sessions where expires_at < now()",
            "delete from user_tokens where expires_at < now()",
            "delete from sign_in_failures where since < now() - interval '15 minutes'",
            "delete from device_logins where expires_at < now()",
            "delete from idempotency_keys where created_at < now() - interval '1 day'",
            "delete from agent_operations where created_at < now() - interval '30 days'",
            "delete from enrollment_tokens where expires_at < now() - interval '30 days'",
            "delete from webhook_deliveries where received_at < now() - interval '30 days'",
            "delete from jobs where status in ('done', 'failed') and finished_at < now() - interval '7 days'",
        ] {
            sqlx::query(sql).execute(&self.db).await?;
        }
        Ok(())
    }
}
