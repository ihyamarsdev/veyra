//! PostgreSQL job queue. Enqueueing joins the caller's transaction, so state and
//! work commit together, and jobs with the same key never overlap.
use anyhow::Result;
use serde_json::Value;
use sqlx::{FromRow, PgConnection, PgPool, types::Json};
use std::{collections::HashMap, future::Future, time::Duration};
use tracing::{Instrument, error, info, info_span, warn};
use uuid::Uuid;

const LEASE_SECS: f64 = 60.0;

#[derive(FromRow, Clone, Debug)]
pub struct Job {
    pub id: Uuid,
    pub kind: String,
    pub key: String,
    pub payload: Value,
    pub attempts: i32,
    pub max_attempts: i32,
    pub correlation_id: Uuid,
    pub trace_context: Json<HashMap<String, String>>,
}

impl Job {
    pub fn is_last_attempt(&self) -> bool {
        self.attempts >= self.max_attempts
    }
}

/// A job already waiting with the same kind and key absorbs this one and runs as
/// soon as either asked for.
pub async fn enqueue(
    db: &mut PgConnection,
    kind: &str,
    key: &str,
    payload: Value,
    correlation_id: Uuid,
    trace_context: HashMap<String, String>,
) -> sqlx::Result<()> {
    sqlx::query(
        "insert into jobs (kind, key, payload, correlation_id, trace_context) values ($1, $2, $3, $4, $5)
         on conflict (kind, key) where status = 'queued' do update
         set run_at = least(jobs.run_at, excluded.run_at), attempts = 0, payload = excluded.payload,
             correlation_id = excluded.correlation_id, trace_context = excluded.trace_context",
    )
    .bind(kind)
    .bind(key)
    .bind(payload)
    .bind(correlation_id)
    .bind(Json(trace_context))
    .execute(db)
    .await?;
    Ok(())
}

async fn claim(db: &PgPool, worker: Uuid) -> sqlx::Result<Option<Job>> {
    // A worker that died leaves its lease behind. Requeue it, unless the same work is already queued.
    sqlx::query(
        "update jobs j set status = case when attempts >= max_attempts then 'failed'
                when exists (select 1 from jobs q where q.status = 'queued' and q.kind = j.kind and q.key = j.key)
                then 'done' else 'queued' end,
             locked_by = null, finished_at = now(), last_error = 'worker lost'
         where status = 'running' and locked_until < now()",
    )
    .execute(db)
    .await?;
    let claimed = sqlx::query_as(
        "update jobs set status = 'running', attempts = attempts + 1, locked_by = $1,
             locked_until = now() + make_interval(secs => $2)
         where id = (select id from jobs j where status = 'queued' and run_at <= now()
             and not exists (select 1 from jobs r where r.key = j.key and r.status = 'running')
             order by run_at limit 1 for update skip locked)
         returning *",
    )
    .bind(worker)
    .bind(LEASE_SECS)
    .fetch_optional(db)
    .await;
    match claimed {
        // Another worker started a job with this key in between; the index caught it.
        Err(sqlx::Error::Database(e)) if e.is_unique_violation() => Ok(None),
        r => r,
    }
}

async fn finish(db: &PgPool, job: &Job, worker: Uuid, result: Result<()>) -> sqlx::Result<()> {
    let Err(e) = result else {
        sqlx::query("update jobs set status = 'done', finished_at = now() where id = $1 and locked_by = $2")
            .bind(job.id)
            .bind(worker)
            .execute(db)
            .await?;
        return Ok(());
    };
    let backoff = f64::from(5 * 3i32.pow(job.attempts.clamp(1, 6) as u32 - 1));
    warn!(attempt = job.attempts, "job failed: {e:#}");
    sqlx::query(
        "update jobs j set last_error = $3, finished_at = now(), run_at = now() + make_interval(secs => $4),
             locked_by = null,
             status = case when attempts >= max_attempts then 'failed'
                 when exists (select 1 from jobs q where q.status = 'queued' and q.kind = j.kind and q.key = j.key)
                 then 'done' else 'queued' end
         where id = $1 and locked_by = $2",
    )
    .bind(job.id)
    .bind(worker)
    .bind(format!("{e:#}"))
    .bind(backoff)
    .execute(db)
    .await?;
    Ok(())
}

/// Runs jobs until `shutdown` resolves, then waits for the ones in flight.
/// `parent` links a job's span to the request that enqueued it.
pub async fn run<F, Fut>(
    db: PgPool,
    concurrency: usize,
    parent: fn(&tracing::Span, &HashMap<String, String>),
    handler: F,
    shutdown: impl Future<Output = ()>,
) where
    F: Fn(Job) -> Fut + Clone + Send + 'static,
    Fut: Future<Output = Result<()>> + Send + 'static,
{
    let mut running = tokio::task::JoinSet::new();
    tokio::pin!(shutdown);
    loop {
        while running.try_join_next().is_some() {}
        let mut idle = true;
        if running.len() < concurrency {
            // One id per execution, so a job that outlived its lease cannot settle a later attempt.
            let worker = Uuid::new_v4();
            match claim(&db, worker).await {
                Ok(Some(job)) => {
                    idle = false;
                    let span = info_span!("job", kind = %job.kind, key = %job.key, correlation_id = %job.correlation_id);
                    parent(&span, &job.trace_context);
                    running.spawn(execute(db.clone(), worker, job, handler.clone()).instrument(span));
                }
                Ok(None) => {}
                Err(e) => error!("cannot claim a job: {e}"),
            }
        }
        // shortcut: polls once a second, switch to LISTEN/NOTIFY if that latency matters.
        let pause = Duration::from_secs(u64::from(idle));
        tokio::select! {
            _ = &mut shutdown => break,
            _ = tokio::time::sleep(pause) => {}
        }
    }
    info!(jobs = running.len(), "draining");
    while running.join_next().await.is_some() {}
}

async fn execute<F, Fut>(db: PgPool, worker: Uuid, job: Job, handler: F)
where
    F: Fn(Job) -> Fut,
    Fut: Future<Output = Result<()>> + Send + 'static,
{
    info!("started");
    // In its own task, so a panic becomes a failed attempt.
    let mut work = tokio::spawn(handler(job.clone()).in_current_span());
    let result = loop {
        tokio::select! {
            r = &mut work => break r.unwrap_or_else(|e| Err(anyhow::anyhow!("job panicked: {e}"))),
            _ = tokio::time::sleep(Duration::from_secs(15)) => {
                let renewed = sqlx::query(
                    "update jobs set locked_until = now() + make_interval(secs => $3) where id = $1 and locked_by = $2",
                )
                .bind(job.id).bind(worker).bind(LEASE_SECS).execute(&db).await;
                if matches!(renewed, Ok(r) if r.rows_affected() == 0) {
                    work.abort();
                    warn!("lease lost, stopped");
                    return;
                }
            }
        }
    };
    if let Err(e) = finish(&db, &job, worker, result).await {
        error!("cannot record the job result, its lease will expire: {e}");
    }
    info!("finished");
}
