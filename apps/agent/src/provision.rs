//! Makes and removes namespaces for previews when the agent asks for it (PRD 15.5). It runs apart from the
//! agent, under a ServiceAccount of its own, and hears of nothing but a list of names: what goes into a
//! namespace comes from the chart, and an admission policy holds it to its prefix and label.
use crate::{cluster::POOL_LABEL, config::json_of};
use anyhow::{Context, Result, ensure};
use eph_agent_protocol::QuotaRules;
use eph_core::{policy::Quota, config::required, naming::is_slug, telemetry};
use k8s_openapi::api::core::v1::{ConfigMap, Namespace};
use kube::{Api, Client, ResourceExt, api::{ApiResource, DeleteParams, DynamicObject, Patch, PatchParams}, core::GroupVersionKind};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::{BTreeMap, BTreeSet}, time::Duration};
use tracing::{info, warn};

/// The agent writes the names it wants here.
pub const WANTED: &str = "veyra-pool";
/// And reads here how far they are.
pub const STATE: &str = "veyra-pool-state";
const LABEL: &str = "veyra.dev/provisioned";
const PLACEHOLDER: &str = "VEYRA_NAMESPACE";

#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct State {
    /// Everything it may have made, noted before it is begun, and the only names it ever deletes.
    pub made: BTreeSet<String>,
    pub problems: BTreeMap<String, String>,
    /// The quotas in force that differ from the template's.
    #[serde(default)]
    pub quotas: BTreeMap<String, Quota>,
}

/// What the agent asks for.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(from = "Stored")]
pub struct Wanted {
    pub namespaces: BTreeSet<String>,
    pub quotas: BTreeMap<String, Quota>,
}

/// Before 0.3.2 it was the names alone.
#[derive(Deserialize)]
#[serde(untagged)]
enum Stored {
    Names(BTreeSet<String>),
    Full { namespaces: BTreeSet<String>, quotas: BTreeMap<String, Quota> },
}
impl From<Stored> for Wanted {
    fn from(s: Stored) -> Self {
        match s {
            Stored::Names(namespaces) => Self { namespaces, quotas: BTreeMap::new() },
            Stored::Full { namespaces, quotas } => Self { namespaces, quotas },
        }
    }
}

/// The template's quota with other numbers.
fn with_quota(object: &mut Value, quota: &Quota) -> Result<()> {
    let hard = object["spec"]["hard"].as_object_mut().context("a quota without limits")?;
    hard.extend(serde_json::to_value(quota)?.as_object().into_iter().flatten().filter(|(_, v)| !v.is_null()).map(|(k, v)| (k.clone(), v.clone())));
    Ok(())
}

pub fn allowed(name: &str, prefix: &str) -> bool {
    name.len() <= 63 && is_slug(name) && name.strip_prefix(prefix).is_some_and(|rest| !rest.is_empty())
}

pub async fn read<T: serde::de::DeserializeOwned>(client: &Client, ns: &str, name: &str) -> Result<Option<T>> {
    let map = Api::<ConfigMap>::namespaced(client.clone(), ns).get_opt(name).await?;
    Ok(map.and_then(|m| m.data).and_then(|mut d| d.remove("value")).map(|t| serde_json::from_str(&t)).transpose()?)
}

pub async fn write(client: &Client, ns: &str, name: &str, value: &impl Serialize) -> Result<()> {
    eph_kubernetes::apply(&Api::<ConfigMap>::namespaced(client.clone(), ns), name, json!({"data": {"value": serde_json::to_string(value)?}})).await
}

struct Provisioner {
    client: Client,
    namespace: String,
    prefix: String,
    max: usize,
    quota: Option<QuotaRules>,
    template: Vec<Value>,
}

pub async fn run() -> Result<()> {
    let _telemetry = telemetry::init("provisioner")?;
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let p = Provisioner {
        client: Client::try_default().await?,
        namespace: required("AGENT_NAMESPACE")?,
        prefix: required("PROVISION_PREFIX")?,
        max: required("PROVISION_MAX")?.parse()?,
        quota: json_of("PROVISION_QUOTA")?,
        template: serde_json::from_str(&std::fs::read_to_string(required("TEMPLATE_FILE")?)?).context("the template")?,
    };
    // Made whole again once after each start, so that a newer chart reaches the ones that exist.
    let mut whole = BTreeMap::new();
    let shutdown = telemetry::shutdown_signal();
    tokio::pin!(shutdown);
    loop {
        if let Err(e) = p.round(&mut whole).await {
            warn!("{e:#}");
        }
        tokio::select! { _ = &mut shutdown => return Ok(()), _ = tokio::time::sleep(Duration::from_secs(2)) => {} }
    }
}

impl Provisioner {
    async fn round(&self, whole: &mut BTreeMap<String, Option<Quota>>) -> Result<()> {
        // Nobody has asked for anything yet, which is not the same as asking for none.
        let Some(asked) = read::<Wanted>(&self.client, &self.namespace, WANTED).await? else { return Ok(()) };
        let before: State = read(&self.client, &self.namespace, STATE).await?.unwrap_or_default();
        let mut state = State { made: before.made.clone(), problems: BTreeMap::new(), quotas: before.quotas.clone() };
        let wanted: BTreeSet<String> = asked.namespaces.iter().filter(|n| allowed(n, &self.prefix)).take(self.max).cloned().collect();
        state.made.extend(wanted.iter().cloned());
        if state.made != before.made {
            write(&self.client, &self.namespace, STATE, &state).await?;
        }
        for name in &wanted {
            let quota = asked.quotas.get(name);
            if whole.get(name).map(Option::as_ref) != Some(quota) {
                match self.make(name, quota).await {
                    Ok(()) => {
                        info!(namespace = name, "made");
                        whole.insert(name.clone(), quota.cloned());
                        match quota { Some(q) => state.quotas.insert(name.clone(), q.clone()), None => state.quotas.remove(name) };
                    }
                    Err(e) => { warn!(namespace = name, "{e:#}"); state.problems.insert(name.clone(), format!("{e:#}")); }
                }
            }
        }
        for name in before.made.difference(&wanted) {
            whole.remove(name);
            match self.remove(name).await {
                Ok(true) => { info!(namespace = name, "removed"); state.made.remove(name); state.quotas.remove(name); }
                Ok(false) => {}
                Err(e) => { warn!(namespace = name, "{e:#}"); state.problems.insert(name.clone(), format!("{e:#}")); }
            }
        }
        if state != before {
            write(&self.client, &self.namespace, STATE, &state).await?;
        }
        Ok(())
    }

    async fn make(&self, name: &str, quota: Option<&Quota>) -> Result<()> {
        if let Some(q) = quota {
            let rules = self.quota.as_ref().context("the chart allows no other quota")?;
            q.within(&rules.max).map_err(anyhow::Error::msg)?;
        }
        if let Some(found) = Api::<Namespace>::all(self.client.clone()).get_opt(name).await? {
            ensure!(ours(&found), "a namespace {name} exists already, and Veyra did not make it");
            ensure!(found.metadata.deletion_timestamp.is_none(), "{name} is still being deleted");
        }
        // The agent's binding comes last, so it sees a namespace only once that is complete.
        for object in &self.template {
            let mut object: Value = serde_json::from_str(&object.to_string().replace(PLACEHOLDER, name))?;
            if let Some(q) = quota.filter(|_| object["kind"] == "ResourceQuota") {
                with_quota(&mut object, q)?;
            }
            let object: DynamicObject = serde_json::from_value(object)?;
            let kind = object.types.clone().context("kind")?;
            let resource = ApiResource::from_gvk(&GroupVersionKind::try_from(&kind)?);
            let api: Api<DynamicObject> = match kind.kind.as_str() {
                "Namespace" => Api::all_with(self.client.clone(), &resource),
                _ => Api::namespaced_with(self.client.clone(), name, &resource),
            };
            api.patch(&object.name_any(), &PatchParams::apply("veyra-provisioner").force(), &Patch::Apply(&object)).await.with_context(|| format!("{} of {name}", kind.kind))?;
        }
        Ok(())
    }

    /// Whether it is gone.
    async fn remove(&self, name: &str) -> Result<bool> {
        let api = Api::<Namespace>::all(self.client.clone());
        let Some(found) = api.get_opt(name).await? else { return Ok(true) };
        // Somebody else's by now; it is only forgotten.
        if !ours(&found) {
            return Ok(true);
        }
        if found.metadata.deletion_timestamp.is_none() {
            api.delete(name, &DeleteParams::background()).await?;
        }
        Ok(false)
    }
}

fn ours(n: &Namespace) -> bool {
    [LABEL, POOL_LABEL].iter().all(|l| n.labels().get(*l).is_some_and(|v| v == "true"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotas_replace_the_templates() {
        let old: Wanted = serde_json::from_str(r#"["a"]"#).unwrap();
        assert!(old.namespaces.contains("a") && old.quotas.is_empty(), "written by an earlier agent");
        let q: Quota = serde_json::from_value(json!({"requests.cpu": "2", "requests.memory": "4Gi", "limits.cpu": "6", "limits.memory": "8Gi"})).unwrap();
        let wanted = Wanted { quotas: [("a".into(), q.clone())].into(), ..old };
        let again: Wanted = serde_json::from_str(&serde_json::to_string(&wanted).unwrap()).unwrap();
        assert_eq!(again.quotas["a"], q);
        let mut object = json!({"kind": "ResourceQuota", "spec": {"hard": {"limits.cpu": "3", "pods": "10", "services.nodeports": "0"}}});
        with_quota(&mut object, &q).unwrap();
        assert_eq!(object["spec"]["hard"], json!({"requests.cpu": "2000m", "requests.memory": "4Gi", "limits.cpu": "6000m", "limits.memory": "8Gi", "pods": "10", "services.nodeports": "0"}));
    }

    #[test]
    fn only_names_under_the_prefix() {
        for (name, fine) in [("veyra-preview-06", true), ("veyra-preview-", false), ("staging", false), ("kube-system", false), ("veyra-preview-A", false), ("veyra-preview-a.b", false), ("x-veyra-preview-1", false)] {
            assert_eq!(allowed(name, "veyra-preview-"), fine, "{name}");
        }
        assert!(!allowed(&format!("veyra-preview-{}", "a".repeat(60)), "veyra-preview-"));
    }
}
