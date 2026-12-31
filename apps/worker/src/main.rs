use anyhow::Result;
use veyra_core::{config, telemetry};
use veyra_environment::{Engine, Outside, audit::{self, AuditExport}};

#[tokio::main]
async fn main() -> Result<()> {
    let _telemetry = telemetry::init("worker")?;
    let (key, previous) = config::master_keys()?;
    let engine = Engine::from_env(veyra_core::crypto::Cipher::new(&key)?.reading(previous.as_deref())?).await?;
    drop((key, previous));
    let db = engine.db.clone();
    let concurrency = config::or("WORKER_CONCURRENCY", "8").parse()?;
    let export_url = config::optional("AUDIT_EXPORT_URL");
    let export_secret = config::optional("AUDIT_EXPORT_SECRET");
    anyhow::ensure!(export_url.is_some() == export_secret.is_some(), "AUDIT_EXPORT_URL and AUDIT_EXPORT_SECRET must be set together");
    if let (Some(url), Some(secret)) = (export_url, export_secret) {
        // Never to internal addresses, whatever PRIVATE_WEBHOOKS allows notifications.
        let export = AuditExport::new(Outside::new(false), &url, secret)?;
        AuditExport::set_enabled(&engine.db, true).await?;
        tokio::spawn(audit::run(export, engine.db.clone()));
    } else {
        AuditExport::set_enabled(&engine.db, false).await?;
    }
    let handler = move |job| engine.clone().handle(job);
    veyra_queue::run(db, concurrency, telemetry::set_parent, handler, telemetry::shutdown_signal()).await;
    Ok(())
}
