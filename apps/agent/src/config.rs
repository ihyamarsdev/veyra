//! What the cluster's administrators allow, set through GitOps. The control plane cannot change it.
use anyhow::{Result, ensure};
use eph_core::{
    config::{optional, or, required, url},
    crypto::sha256_hex,
    policy::{Cpu, Memory},
};
use std::net::SocketAddr;
use uuid::Uuid;

#[derive(Clone, Debug)]
pub struct Config {
    pub url: String,
    pub cluster_id: Uuid,
    /// The agent's own namespace, holding its identity and ledger.
    pub namespace: String,
    pub token_file: String,
    pub domain: String,
    pub scheme: String,
    pub gateway: String,
    pub gateway_namespace: String,
    pub gateway_section: Option<String>,
    pub pool: Vec<String>,
    /// `registry/repository`, exactly.
    pub images: Vec<String>,
    pub max_replicas: u32,
    pub max_cpu: Cpu,
    pub max_memory: Memory,
    /// Where databases may keep their data, the default first. Empty: no databases here.
    pub storage_classes: Vec<String>,
    pub max_storage: Memory,
    /// The user of the PostgreSQL image.
    pub database_user: i64,
    pub offline_cleanup: bool,
    pub canary_image: String,
    /// `host:port` of staging services previews must not reach.
    pub staging: Vec<String>,
    /// Where to reach the gateway when testing, if the preview domain does not resolve in the cluster.
    pub gateway_address: Option<SocketAddr>,
}

fn list(name: &str) -> Vec<String> {
    or(name, "").split(',').map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()).collect()
}

impl Config {
    pub fn from_env() -> Result<Self> {
        let quantity = |name: &str, default: &str| or(name, default);
        let c = Self {
            url: url("VEYRA_URL", ""),
            cluster_id: required("CLUSTER_ID")?.parse()?,
            namespace: required("AGENT_NAMESPACE")?,
            token_file: or("ENROLLMENT_TOKEN_FILE", "/enrollment/token"),
            domain: required("PREVIEW_DOMAIN")?,
            scheme: or("PREVIEW_SCHEME", "https"),
            gateway: required("GATEWAY_NAME")?,
            gateway_namespace: required("GATEWAY_NAMESPACE")?,
            gateway_section: optional("GATEWAY_SECTION"),
            pool: list("POOL_NAMESPACES"),
            images: list("ALLOWED_IMAGES"),
            max_replicas: or("MAX_REPLICAS", "2").parse()?,
            max_cpu: quantity("MAX_CPU", "1").try_into().map_err(anyhow::Error::msg)?,
            max_memory: quantity("MAX_MEMORY", "1Gi").try_into().map_err(anyhow::Error::msg)?,
            storage_classes: list("STORAGE_CLASSES"),
            max_storage: quantity("MAX_STORAGE", "10Gi").try_into().map_err(anyhow::Error::msg)?,
            database_user: or("DATABASE_USER", "999").parse()?,
            offline_cleanup: or("OFFLINE_CLEANUP", "true") == "true",
            canary_image: required("CANARY_IMAGE")?,
            staging: list("STAGING_ENDPOINTS"),
            gateway_address: optional("GATEWAY_ADDRESS").map(|a| a.parse()).transpose()?,
        };
        let secure = c.url.starts_with("https://");
        ensure!(secure || (c.url.starts_with("http://") && or("ALLOW_HTTP", "false") == "true"), "VEYRA_URL must use https");
        ensure!(!c.pool.is_empty(), "POOL_NAMESPACES is empty");
        ensure!(!c.images.is_empty(), "ALLOWED_IMAGES is empty");
        ensure!(!c.pool.contains(&c.namespace), "the agent's own namespace cannot be in the pool");
        Ok(c)
    }

    /// Identifies what a verification vouched for.
    pub fn fingerprint(&self, version: &str) -> String {
        sha256_hex(&format!("{version} {self:?}"))[..16].into()
    }
}
