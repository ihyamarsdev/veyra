use crate::error::Result;
use axum::extract::State;
use sqlx::PgPool;
use std::fmt::Write;

/// Prometheus text, computed from the database so it is right whichever process did the work.
pub async fn metrics(State(db): State<PgPool>) -> Result<String> {
    let mut out = String::new();
    let mut family = |name: &str, kind: &str, help: &str, rows: Vec<(String, f64)>| {
        let _ = writeln!(out, "# HELP {name} {help}\n# TYPE {name} {kind}");
        for (labels, value) in rows {
            let _ = writeln!(out, "{name}{labels} {value}");
        }
    };
    macro_rules! query {
        ($sql:literal) => {
            sqlx::query_as::<_, (String, f64)>($sql).fetch_all(&db).await?
        };
    }
    family("ephemeral_environments", "gauge", "Live environments by status.", query!(
        "select format('{status=\"%s\"}', status), count(*)::float8 from environments where deleted_at is null group by status"));
    family("ephemeral_environments_expired_total", "counter", "Environments that reached their TTL.", query!(
        "select '', count(*)::float8 from environment_events where to_status = 'expired'"));
    family("ephemeral_deployments_total", "counter", "Finished deployments by result.", query!(
        "select format('{status=\"%s\"}', status), count(*)::float8 from deployments where finished_at is not null group by status"));
    family("ephemeral_queue_jobs", "gauge", "Jobs by kind and status.", query!(
        "select format('{kind=\"%s\",status=\"%s\"}', kind, status), count(*)::float8 from jobs where status <> 'done' group by kind, status"));
    family("ephemeral_clusters", "gauge", "Clusters by status.", query!(
        "select format('{status=\"%s\"}', status), count(*)::float8 from clusters where deleted_at is null group by status"));
    // Sum and count per phase; a dashboard divides their rates for the mean duration.
    let phases = query!(
        "select format('%s{phase=\"%s\"}', part, phase), value from (
            select phase, coalesce(sum(s), 0)::float8 as sum, count(s)::float8 as count from (
                select 'provision' as phase, extract(epoch from coalesce(build_started_at, finished_at) - created_at) as s
                    from deployments where status = 'succeeded'
                union all select 'build', extract(epoch from build_finished_at - build_started_at)
                    from deployments where build_finished_at is not null
                union all select 'deploy', extract(epoch from finished_at - coalesce(build_finished_at, started_at))
                    from deployments where status = 'succeeded'
                union all select 'cleanup', extract(epoch from g.created_at - d.created_at)
                    from environment_events d join environment_events g using (environment_id)
                    where d.to_status = 'deleting' and g.to_status = 'deleted'
            ) x group by phase
        ) y cross join lateral (values ('_sum', sum), ('_count', count)) v (part, value)");
    family("ephemeral_phase_duration_seconds", "summary", "Time spent per phase.", phases);
    Ok(out)
}
