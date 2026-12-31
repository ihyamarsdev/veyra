//! Compares one cluster with the database, which is the source of truth.
use crate::{Engine, is_online, transition};
use anyhow::{Context, Result};
use chrono::Utc;
use veyra_agent_protocol::NOT_HERE;
use veyra_core::{Error, spec::Service};
use veyra_database::{Cluster, Environment, fetch};
use veyra_kubernetes::{Rollout, kube::Client};
use veyra_queue::Job;
use tracing::{info, warn};
use uuid::Uuid;

const ACTOR: &str = "reconciler";

impl Engine {
    pub(crate) async fn run_reconcile(&self, job: &Job) -> Result<()> {
        let id: Uuid = serde_json::from_value(job.payload["cluster"].clone())?;
        let cluster = fetch!(&self.db, Cluster, "clusters", id).await?.context("cluster is gone")?;
        if cluster.deleted_at.is_some() {
            return Ok(());
        }
        if cluster.mode == "agent" {
            sqlx::query("update clusters set last_checked_at = now() where id = $1").bind(id).execute(&self.db).await?;
            // Orphans cannot exist here: a slot without a lease is cleaned before it is free.
            if is_online(&cluster) {
                self.wake_waiting(&mut *self.db.acquire().await?, id).await?;
                self.settle_idle(&cluster, None).await?;
            }
            return Ok(());
        }
        let client = self.cluster_client(&cluster)?;
        let seen = veyra_kubernetes::inspect(&client).await;
        let (status, message) = match &seen {
            Ok(_) => ("connected", None),
            Err(e) => ("unreachable", Some(format!("{e:#}"))),
        };
        let (version, capacity) = seen.ok().unzip();
        sqlx::query(
            "update clusters set status = $2, status_message = $3, kubernetes_version = coalesce($4, kubernetes_version),
                 capacity = coalesce($5, capacity), last_checked_at = now() where id = $1",
        )
        .bind(id)
        .bind(status)
        .bind(&message)
        .bind(version)
        .bind(capacity)
        .execute(&self.db)
        .await?;
        if let Some(m) = message {
            warn!(cluster = %id, "unreachable: {m}");
            return Ok(());
        }

        for ns in veyra_kubernetes::managed_namespaces(&client, self.platform).await? {
            let old = ns.created_at.is_some_and(|t| t < Utc::now() - self.orphan_grace);
            if ns.terminating || !old {
                continue;
            }
            let wanted: bool = sqlx::query_scalar(
                "select exists (select 1 from environments where id = $1 and namespace = $2 and deleted_at is null)",
            )
            .bind(ns.environment)
            .bind(&ns.name)
            .fetch_one(&self.db)
            .await?;
            if !wanted {
                info!(namespace = ns.name, "deleting orphan");
                veyra_kubernetes::delete_namespace(&client, &ns.name).await?;
            }
        }

        self.settle_idle(&cluster, Some(&client)).await
    }

    /// Environments nothing is working on, whose state should therefore be settled.
    async fn settle_idle(&self, cluster: &Cluster, client: Option<&Client>) -> Result<()> {
        let idle: Vec<Environment> = sqlx::query_as(
            "select * from environments e where cluster_id = $1 and deleted_at is null
               and updated_at < now() - interval '1 minute'
               and not exists (select 1 from jobs where key = e.id::text and status in ('queued', 'running'))",
        )
        .bind(cluster.id)
        .fetch_all(&self.db)
        .await?;
        for env in idle {
            if let Err(e) = self.reconcile_environment(cluster, client, &env).await {
                warn!(environment = %env.id, "cannot reconcile: {e:#}");
            }
        }
        Ok(())
    }

    /// What jobs that run once had made is lost, so the next deployment runs them again.
    async fn forget_jobs(&self, db: &mut sqlx::PgConnection, env: Uuid) -> Result<()> {
        sqlx::query("update namespace_leases set jobs_done = '{}' where environment_id = $1 and released_at is null").bind(env).execute(db).await?;
        Ok(())
    }

    async fn reconcile_environment(&self, cluster: &Cluster, client: Option<&Client>, env: &Environment) -> Result<()> {
        let correlation = Uuid::new_v4();
        let mut db = self.db.acquire().await?;
        match &*env.status {
            "deleting" => self.enqueue(&mut db, "cleanup", env.id, correlation).await?,
            "stopping" => self.enqueue(&mut db, "stop", env.id, correlation).await?,
            "pending" | "provisioning" | "building" | "deploying" | "updating" => {
                self.redeploy(env.id, None, "reconcile", ACTOR, correlation).await?;
            }
            "ready" | "health_check_failed" | "stopped" => {
                let rollout = match client {
                    Some(client) => veyra_kubernetes::rollout(client, &env.namespace, veyra_kubernetes::APP).await?,
                    None => {
                        let status = match self.ask(cluster, env, None).await {
                            // Ended by the agent as its time was up, which the scheduler is about to notice.
                            Err(Error::Conflict(why)) if why == NOT_HERE && env.expires_at <= Utc::now() => return Ok(()),
                            // Deleted after the backup that Veyra was restored from, most likely. Whoever did that meant it.
                            Err(Error::Conflict(why)) if why == NOT_HERE => {
                                let why = "it is no longer in the cluster; deploying again starts it anew, with an empty database";
                                self.forget_jobs(&mut db, env.id).await?;
                                transition(&mut db, env.id, "health_check_failed", why, correlation).await?;
                                return Ok(());
                            }
                            answer => answer?,
                        };
                        // Made again it would be empty, which nobody should have to find out by accident.
                        let lost = env.spec.iter().flat_map(|s| &s.services).find(|s| matches!(s, Service::Database(_)) && status["services"].get(s.name()).is_none());
                        if lost.is_some() {
                            self.forget_jobs(&mut db, env.id).await?;
                        }
                        match lost {
                            Some(s) => Rollout::Failed(format!("the database {} is gone; deploying again starts with an empty one", s.name())),
                            None => serde_json::from_value(status["rollout"].clone())?,
                        }
                    }
                };
                match (rollout, &*env.status) {
                    (Rollout::Missing, "ready") => {
                        self.redeploy(env.id, None, "reconcile", ACTOR, correlation).await?;
                    }
                    (Rollout::Failed(m), "ready") => {
                        transition(&mut db, env.id, "health_check_failed", &m, correlation).await?;
                    }
                    (Rollout::Ready, "health_check_failed") => {
                        transition(&mut db, env.id, "ready", "recovered", correlation).await?;
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        Ok(())
    }
}
