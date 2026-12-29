use anyhow::Result;
use eph_core::telemetry;
use eph_environment::Engine;
use std::time::Duration;

#[tokio::main]
async fn main() -> Result<()> {
    let _telemetry = telemetry::init("scheduler")?;
    let engine = Engine::from_env().await?;
    let shutdown = telemetry::shutdown_signal();
    tokio::pin!(shutdown);
    let mut interval = tokio::time::interval(Duration::from_secs(20));
    loop {
        tokio::select! {
            _ = &mut shutdown => return Ok(()),
            _ = interval.tick() => {
                if let Err(e) = engine.tick().await {
                    tracing::error!("tick failed: {e:#}");
                }
            }
        }
    }
}
