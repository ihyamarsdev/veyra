//! What the cluster's administrators allow, set through GitOps. The control plane cannot change it.
use anyhow::{Context, Result, ensure};
use k8s_openapi::api::core::v1::Toleration;
use serde::Deserialize;
use veyra_agent_protocol::Provision;
use veyra_core::{
    config::{optional, or, required, url},
    crypto::sha256_hex,
    policy::{Cpu, Memory},
    spec::Resources,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;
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
    /// Set if the chart also installed the provisioner.
    pub provision: Option<Provision>,
    /// What a container gets that asks for nothing.
    pub defaults: Option<Resources>,
    /// `registry/repository`, exactly.
    pub images: Vec<String>,
    pub max_replicas: u32,
    pub max_cpu: Cpu,
    pub max_memory: Memory,
    /// Where databases may keep their data, the default first. Empty: no databases here.
    pub storage_classes: Vec<String>,
    pub max_storage: Memory,
    /// The user of the PostgreSQL image. That of Redis is the same in all its images.
    pub database_user: i64,
    pub offline_cleanup: bool,
    pub canary_image: String,
    /// `host:port` of staging services previews must not reach.
    pub staging: Vec<String>,
    pub strict: bool,
    /// Changing the chart's network policy invalidates the previous verification.
    pub network_revision: String,
    /// `host:port` of the gateway for testing, if the preview domain does not resolve in the cluster.
    pub gateway_address: Option<String>,
    /// Which nodes previews run on. Without it, an image for one architecture may land on another.
    pub node_selector: BTreeMap<String, String>,
    /// Nodes that a service of a blueprint may ask for, by name.
    pub placements: BTreeMap<String, Placement>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct Placement {
    pub node_selector: BTreeMap<String, String>,
    pub tolerations: Vec<Toleration>,
}

fn list(name: &str) -> Vec<String> {
    or(name, "").split(',').map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()).collect()
}

pub fn json_of<T: serde::de::DeserializeOwned>(name: &str) -> Result<Option<T>> {
    optional(name).map(|t| serde_json::from_str(&t).with_context(|| name.to_owned())).transpose()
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
            provision: optional("PROVISION_PREFIX").map(|prefix| anyhow::Ok(Provision { prefix, max: required("PROVISION_MAX")?.parse()?, quota: json_of("PROVISION_QUOTA")? })).transpose()?,
            defaults: json_of("CONTAINER_DEFAULTS")?,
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
            strict: match or("VERIFICATION_PROFILE", "standard").as_str() {
                "standard" => false,
                "strict" => true,
                _ => anyhow::bail!("VERIFICATION_PROFILE must be standard or strict"),
            },
            network_revision: or("NETWORK_REVISION", ""),
            gateway_address: optional("GATEWAY_ADDRESS"),
            node_selector: list("NODE_SELECTOR").iter()
                .map(|l| l.split_once('=').map(|(k, v)| (k.to_owned(), v.to_owned())).with_context(|| format!("NODE_SELECTOR: '{l}' is not label=value")))
                .collect::<Result<_>>()?,
            placements: json_of("PLACEMENTS")?.unwrap_or_default(),
        };
        let secure = c.url.starts_with("https://");
        ensure!(secure || (c.url.starts_with("http://") && or("ALLOW_HTTP", "false") == "true"), "VEYRA_URL must use https");
        ensure!(!c.strict || (secure && c.scheme == "https"), "strict verification requires HTTPS for Veyra and previews");
        ensure!(!c.strict || !c.staging.is_empty(), "strict verification requires STAGING_ENDPOINTS");
        ensure!(!c.pool.is_empty(), "POOL_NAMESPACES is empty");
        ensure!(!c.images.is_empty(), "ALLOWED_IMAGES is empty");
        ensure!(!c.pool.contains(&c.namespace), "the agent's own namespace cannot be in the pool");
        Ok(c)
    }

    /// Nothing is added without a selector, so that running previews are not rolled out again.
    pub fn place(&self, pod: &mut Value, asked: Option<&str>) {
        let special = asked.and_then(|name| self.placements.get(name));
        let mut nodes = self.node_selector.clone();
        nodes.extend(special.iter().flat_map(|p| p.node_selector.clone()));
        if !nodes.is_empty() {
            pod["nodeSelector"] = json!(nodes);
        }
        if let Some(p) = special.filter(|p| !p.tolerations.is_empty()) {
            pod["tolerations"] = json!(p.tolerations);
        }
    }

    /// Identifies what a verification vouched for.
    pub fn fingerprint(&self, version: &str) -> String {
        sha256_hex(&format!("{version} {} {self:?}", self.network_revision))[..16].into()
    }
}
