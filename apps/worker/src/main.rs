use anyhow::Result;
use veyra_core::{config, telemetry};
use veyra_environment::Engine;

#[tokio::main]
async fn main() -> Result<()> {
    let _telemetry = telemetry::init("worker")?;
    let engine = Engine::from_env().await?;
    let db = engine.db.clone();
    let concurrency = config::or("WORKER_CONCURRENCY", "8").parse()?;
    let handler = move |job| engine.clone().handle(job);
    veyra_queue::run(db, concurrency, telemetry::set_parent, handler, telemetry::shutdown_signal()).await;
    Ok(())
}
