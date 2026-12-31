use anyhow::Result;
use hmac::{Hmac, KeyInit, Mac};
use serde_json::json;
use sha2::Sha256;
use sqlx::{FromRow, PgPool};
use std::time::Duration;
use uuid::Uuid;

use crate::Outside;

pub struct AuditExport {
    outside: Outside,
    url: reqwest::Url,
    secret: String,
}

#[derive(FromRow)]
struct Event {
    id: Uuid,
    occurred_at: chrono::DateTime<chrono::Utc>,
    organization_id: Option<Uuid>,
    actor: String,
    action: String,
    resource_type: String,
    resource_id: String,
    alert: bool,
    attempts: i32,
}

impl AuditExport {
    /// `outside` decides which destinations are allowed, as for notifications.
    pub fn new(outside: Outside, url: &str, secret: String) -> Result<Self> {
        let url = outside.check(url).map_err(anyhow::Error::msg)?;
        Ok(Self { outside, url, secret })
    }

    /// Keeps disabled installations from collecting a delivery backlog.
    pub async fn set_enabled(db: &PgPool, enabled: bool) -> Result<()> {
        sqlx::query("update audit_export_config set enabled = $1 where only_row").bind(enabled).execute(db).await?;
        Ok(())
    }

    /// Delivers the oldest ready event while holding its row lock, so workers never send it together.
    pub async fn run_once(&self, db: &PgPool) -> Result<bool> {
        let mut tx = db.begin().await?;
        let event: Option<Event> = sqlx::query_as(
            "select id, occurred_at, organization_id, actor, action, resource_type, resource_id, alert, attempts
             from audit_export_events where delivered_at is null and next_attempt_at <= now()
             order by occurred_at, id limit 1 for update skip locked",
        )
        .fetch_optional(&mut *tx)
        .await?;
        let Some(event) = event else {
            tx.commit().await?;
            return Ok(false);
        };

        let body = json!({
            "id": event.id,
            "occurred_at": event.occurred_at,
            "organization_id": event.organization_id,
            "actor": event.actor,
            "action": event.action,
            "resource": {"type": event.resource_type, "id": event.resource_id},
            "alert": event.alert
        })
        .to_string();
        let mut mac = Hmac::<Sha256>::new_from_slice(self.secret.as_bytes()).expect("HMAC accepts any key length");
        mac.update(body.as_bytes());
        let signature = format!("sha256={}", hex::encode(mac.finalize().into_bytes()));
        let result = self
            .outside
            .client()
            .post(self.url.clone())
            .header("content-type", "application/json")
            .header("user-agent", "Veyra")
            .header("x-veyra-signature-256", signature)
            .header("x-veyra-delivery", event.id.to_string())
            .body(body)
            .send()
            .await;
        let error = match result {
            Ok(response) if response.status().is_success() => None,
            Ok(response) => Some(format!("endpoint answered {}", response.status().as_u16())),
            Err(error) if error.is_timeout() => Some("endpoint did not answer within 10 seconds".to_owned()),
            Err(_) => Some("request failed".to_owned()),
        };
        if let Some(error) = error {
            let delay = 2_i64.pow((event.attempts + 1).clamp(1, 11) as u32).min(3600);
            sqlx::query(
                "update audit_export_events set attempts = attempts + 1, next_attempt_at = now() + make_interval(secs => $2), last_error = $3 where id = $1",
            )
            .bind(event.id)
            .bind(delay as f64)
            .bind(&error)
            .execute(&mut *tx)
            .await?;
            tracing::warn!(delivery = %event.id, action = %event.action, error, "audit export delivery failed");
        } else {
            sqlx::query("update audit_export_events set delivered_at = now(), last_error = null where id = $1")
                .bind(event.id)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        Ok(true)
    }
}

pub async fn run(export: AuditExport, db: PgPool) {
    loop {
        match export.run_once(&db).await {
            Ok(true) => continue,
            Ok(false) => {}
            Err(error) => tracing::error!("audit export poll failed: {error:#}"),
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_insecure_or_private_destinations() {
        let export = |url| AuditExport::new(Outside::new(false), url, "secret".into());
        assert!(export("http://example.com/hook").is_err());
        assert!(export("https://127.0.0.1/hook").is_err());
        assert!(export("https://hooks.example.com/audit").is_ok());
    }
}
