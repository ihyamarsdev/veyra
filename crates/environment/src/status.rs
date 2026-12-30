use sqlx::PgConnection;
use uuid::Uuid;

/// Statuses in which an environment holds its identity and accepts operations.
pub const ACTIVE: &[&str] = &[
    "pending",
    // No pool namespace is free.
    "waiting_capacity",
    "provisioning",
    "building",
    "deploying",
    "updating",
    "ready",
    "provision_failed",
    "build_failed",
    "deploy_failed",
    "health_check_failed",
    // Made, and never deployed. From here on in this order, because the slices below count on it.
    "created",
    "stopping",
    // Without pods, but with its namespace and data.
    "stopped",
    // The last deployment was called off; what ran before it still runs.
    "cancelled",
];

/// Statuses that may lead to `to`.
fn sources(to: &str) -> &'static [&'static str] {
    match to {
        "pending" => &["created"],
        "waiting_capacity" => &["pending"],
        "provisioning" => &["pending", "waiting_capacity"],
        "building" => &["provisioning", "updating"],
        "deploying" => &["provisioning", "updating", "building"],
        "ready" => &["deploying", "health_check_failed"],
        "updating" => &[
            "provisioning", "building", "deploying", "updating", "ready", "provision_failed", "build_failed", "deploy_failed",
            "health_check_failed", "stopped", "cancelled",
        ],
        "stopping" => &["ready", "health_check_failed", "deploy_failed", "cancelled"],
        "stopped" => &["stopping"],
        // A retried job starts over, so any step can fail from any of these.
        "provision_failed" | "build_failed" | "deploy_failed" | "cancelled" => &ACTIVE[..6],
        "health_check_failed" => &["deploying", "ready", "stopping", "stopped"],
        "expired" => ACTIVE,
        "deleting" => &[
            "created", "stopping", "stopped", "pending", "waiting_capacity", "provisioning", "building", "deploying", "ready", "updating", "provision_failed",
            "build_failed", "deploy_failed", "health_check_failed", "cancelled", "expired",
        ],
        "deleted" => &["deleting"],
        _ => &[],
    }
}

/// Moves an environment to `to` and records it. Returns false, changing nothing, if the
/// environment is not in a state that leads there.
pub async fn transition(db: &mut PgConnection, id: Uuid, to: &str, message: &str, correlation: Uuid) -> sqlx::Result<bool> {
    let from: Option<String> = sqlx::query_scalar(
        "with old as (select id, status from environments where id = $1 and status = any($3) for update)
         update environments e set status = $2, status_message = nullif($4, ''), updated_at = now(),
             deleted_at = case when $2 = 'deleted' then now() end
         from old where e.id = old.id returning old.status",
    )
    .bind(id)
    .bind(to)
    .bind(sources(to))
    .bind(message)
    .fetch_optional(&mut *db)
    .await?;
    let Some(from) = from else { return Ok(false) };
    if from != to {
        insert(db, id, "status", Some((&from, to)), message, correlation).await?;
    }
    Ok(true)
}

pub async fn event(db: &mut PgConnection, id: Uuid, kind: &str, message: &str, correlation: Uuid) -> sqlx::Result<()> {
    insert(db, id, kind, None, message, correlation).await
}

async fn insert(
    db: &mut PgConnection,
    id: Uuid,
    kind: &str,
    change: Option<(&str, &str)>,
    message: &str,
    correlation: Uuid,
) -> sqlx::Result<()> {
    sqlx::query(
        "insert into environment_events (environment_id, kind, from_status, to_status, message, correlation_id)
         values ($1, $2, $3, $4, $5, $6)",
    )
    .bind(id)
    .bind(kind)
    .bind(change.map(|c| c.0))
    .bind(change.map(|c| c.1))
    .bind(message)
    .bind(correlation)
    .execute(&mut *db)
    .await?;
    crate::announce::environment(db, id, kind, change.map(|c| c.1), message).await
}
