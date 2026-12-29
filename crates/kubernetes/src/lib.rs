//! Everything the platform does to a cluster. Objects are server-side applied, so
//! every operation can be repeated safely.
pub mod build;
pub use kube;

use anyhow::{Context, Result};
use base64::{Engine, prelude::BASE64_STANDARD};
use chrono::{DateTime, Utc};
use eph_core::policy::{Cpu, Memory, Resolved};
use k8s_openapi::{
    api::{
        apps::v1::Deployment,
        core::v1::{ConfigMap, LimitRange, Namespace, Node, Pod, ResourceQuota, Secret, Service, ServiceAccount},
        networking::v1::{Ingress, NetworkPolicy},
    },
};
use kube::{
    Api, Client, Config, Resource, ResourceExt,
    api::{DeleteParams, ListParams, LogParams, Patch, PatchParams},
    config::AuthInfo,
};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::{collections::BTreeMap, fmt::Debug, time::Duration};
use uuid::Uuid;

pub const MANAGER: &str = "ephemeral-platform";
const PLATFORM_LABEL: &str = "ephemeral.platform/installation";
pub const ENVIRONMENT_LABEL: &str = "ephemeral.platform/environment";
pub const DEPLOYMENT_LABEL: &str = "ephemeral.platform/deployment";
pub const APP: &str = "app";
/// Private, link-local and carrier-grade NAT ranges: other tenants, nodes and cloud metadata.
const PRIVATE_V4: &[&str] = &["10.0.0.0/8", "172.16.0.0/12", "192.168.0.0/16", "169.254.0.0/16", "100.64.0.0/10"];
const PRIVATE_V6: &[&str] = &["fc00::/7", "fe80::/10"];

pub fn connect(api_server: &str, ca_pem: &str, token: String) -> Result<Client> {
    let mut config = Config::new(api_server.parse().context("invalid API server URL")?);
    config.root_cert = Some(pem_certificates(ca_pem)?);
    config.connect_timeout = Some(Duration::from_secs(10));
    config.read_timeout = Some(Duration::from_secs(30));
    config.auth_info = AuthInfo { token: Some(token.into()), ..Default::default() };
    Ok(Client::try_from(config)?)
}

/// DER bytes of each certificate in a PEM bundle.
pub fn pem_certificates(pem: &str) -> Result<Vec<Vec<u8>>> {
    let certs = pem
        .split("-----BEGIN CERTIFICATE-----")
        .skip(1)
        .map(|part| {
            let body = part.split("-----END CERTIFICATE-----").next().unwrap_or_default();
            BASE64_STANDARD.decode(body.split_whitespace().collect::<String>()).context("invalid CA certificate")
        })
        .collect::<Result<Vec<_>>>()?;
    anyhow::ensure!(!certs.is_empty(), "no certificate in the CA bundle");
    Ok(certs)
}

pub async fn apply<K>(api: &Api<K>, name: &str, mut object: Value) -> Result<()>
where
    K: Resource<DynamicType = ()> + Clone + DeserializeOwned + Debug,
{
    object["apiVersion"] = K::api_version(&()).into();
    object["kind"] = K::kind(&()).into();
    object["metadata"]["name"] = name.into();
    api.patch(name, &PatchParams::apply(MANAGER).force(), &Patch::Apply(&object))
        .await
        .with_context(|| format!("applying {} {name}", K::kind(&())))?;
    Ok(())
}

pub struct EnvironmentSpec<'a> {
    pub platform: Uuid,
    pub environment: Uuid,
    pub namespace: &'a str,
    pub policy: &'a Resolved,
    pub port: u16,
    pub ingress_namespace: &'a str,
}

pub struct WorkloadSpec<'a> {
    pub environment: &'a EnvironmentSpec<'a>,
    pub deployment_number: i32,
    pub image: &'a str,
    pub replicas: u32,
    pub health_path: Option<&'a str>,
    pub run_as_user: Option<i64>,
    pub command: &'a [String],
    pub variables: BTreeMap<String, String>,
    pub secrets: BTreeMap<String, String>,
    pub registry_config: Option<String>,
    pub hostname: &'a str,
    pub ingress_class: &'a str,
    pub tls_cluster_issuer: Option<&'a str>,
}

fn amounts((cpu, memory): (Cpu, Memory)) -> Value {
    json!({"cpu": cpu, "memory": memory})
}

fn egress(extra_cidrs: &[String]) -> Value {
    let mut to = vec![
        json!({"ipBlock": {"cidr": "0.0.0.0/0", "except": PRIVATE_V4}}),
        json!({"ipBlock": {"cidr": "::/0", "except": PRIVATE_V6}}),
    ];
    to.extend(extra_cidrs.iter().map(|c| json!({"ipBlock": {"cidr": c}})));
    json!([
        {"to": [{"namespaceSelector": {"matchLabels": {"kubernetes.io/metadata.name": "kube-system"}}}],
         "ports": [{"protocol": "UDP", "port": 53}, {"protocol": "TCP", "port": 53}]},
        {"to": to},
    ])
}

/// The namespace and every guard rail, in place before any workload can start.
pub async fn apply_foundation(client: &Client, s: &EnvironmentSpec<'_>) -> Result<()> {
    let ns = s.namespace;
    apply(
        &Api::<Namespace>::all(client.clone()),
        ns,
        json!({"metadata": {"labels": {
            "app.kubernetes.io/managed-by": MANAGER,
            PLATFORM_LABEL: s.platform,
            ENVIRONMENT_LABEL: s.environment,
            "pod-security.kubernetes.io/enforce": "restricted",
        }}}),
    )
    .await?;
    let (quota, limits) = (s.policy.quota_requests, s.policy.quota_limits);
    apply(
        &Api::<ResourceQuota>::namespaced(client.clone(), ns),
        "environment",
        json!({"spec": {"hard": {
            "requests.cpu": quota.0, "requests.memory": quota.1, "limits.cpu": limits.0, "limits.memory": limits.1,
            "pods": s.policy.quota_pods.to_string(), "services.loadbalancers": "0", "services.nodeports": "0",
        }}}),
    )
    .await?;
    apply(
        &Api::<LimitRange>::namespaced(client.clone(), ns),
        "environment",
        json!({"spec": {"limits": [{"type": "Container",
            "default": amounts(s.policy.limits), "defaultRequest": amounts(s.policy.requests)}]}}),
    )
    .await?;
    let policies = Api::<NetworkPolicy>::namespaced(client.clone(), ns);
    apply(&policies, "default-deny", json!({"spec": {"podSelector": {}, "policyTypes": ["Ingress", "Egress"]}})).await?;
    let mut out = egress(&[]);
    out.as_array_mut().expect("array").push(json!({"to": [{"podSelector": {}}]}));
    apply(
        &policies,
        "allow-preview",
        json!({"spec": {"podSelector": {}, "policyTypes": ["Ingress", "Egress"],
            "ingress": [
                {"from": [{"podSelector": {}}]},
                {"from": [{"namespaceSelector": {"matchLabels": {"kubernetes.io/metadata.name": s.ingress_namespace}}}],
                 "ports": [{"protocol": "TCP", "port": s.port}]},
            ],
            "egress": out}}),
    )
    .await?;
    apply(
        &Api::<ServiceAccount>::namespaced(client.clone(), ns),
        APP,
        json!({"automountServiceAccountToken": false}),
    )
    .await
}

/// One application, however it got here.
pub struct AppSpec<'a> {
    /// Changes with every deployment, so that each one rolls out.
    pub number: i64,
    pub image: &'a str,
    pub port: u16,
    pub replicas: u32,
    pub health_path: Option<&'a str>,
    pub run_as_user: Option<i64>,
    pub command: &'a [String],
    pub requests: Value,
    pub limits: Value,
    pub service_account: &'a str,
    pub pull_secret: bool,
}

pub fn deployment(a: &AppSpec) -> Value {
    let probe = match a.health_path {
        Some(path) => json!({"httpGet": {"path": path, "port": a.port}}),
        None => json!({"tcpSocket": {"port": a.port}}),
    };
    let with = |mut probe: Value, threshold: u32| {
        probe["periodSeconds"] = 5.into();
        probe["failureThreshold"] = threshold.into();
        probe
    };
    let mut container = json!({
        "name": APP,
        "image": a.image,
        // Tags are mutable; a redeploy must see the current image. A digest is the same either way.
        "imagePullPolicy": if a.image.contains("@sha256:") { "IfNotPresent" } else { "Always" },
        "ports": [{"containerPort": a.port, "protocol": "TCP"}],
        "env": [{"name": "PORT", "value": a.port.to_string()}],
        "envFrom": [{"configMapRef": {"name": APP}}, {"secretRef": {"name": APP}}],
        "resources": {"requests": a.requests, "limits": a.limits},
        "startupProbe": with(probe.clone(), 48),
        "readinessProbe": with(probe, 3),
        "securityContext": {"allowPrivilegeEscalation": false, "capabilities": {"drop": ["ALL"]}},
    });
    if !a.command.is_empty() {
        container["command"] = json!(a.command);
    }
    let mut security = json!({"runAsNonRoot": true, "seccompProfile": {"type": "RuntimeDefault"}});
    if let Some(user) = a.run_as_user {
        security["runAsUser"] = user.into();
    }
    let mut pod = json!({
        "serviceAccountName": a.service_account,
        "automountServiceAccountToken": false,
        "enableServiceLinks": false,
        "securityContext": security,
        "containers": [container],
    });
    if a.pull_secret {
        pod["imagePullSecrets"] = json!([{"name": "registry"}]);
    }
    json!({"spec": {
        "replicas": a.replicas,
        "progressDeadlineSeconds": 300,
        "revisionHistoryLimit": 2,
        "selector": {"matchLabels": {"app": APP}},
        "template": {
            "metadata": {"labels": {"app": APP, DEPLOYMENT_LABEL: a.number.to_string()}},
            "spec": pod,
        },
    }})
}

impl WorkloadSpec<'_> {
    fn app(&self) -> AppSpec<'_> {
        let s = self.environment;
        AppSpec {
            number: self.deployment_number.into(),
            image: self.image,
            port: s.port,
            replicas: self.replicas,
            health_path: self.health_path,
            run_as_user: self.run_as_user,
            command: self.command,
            requests: amounts(s.policy.requests),
            limits: amounts(s.policy.limits),
            service_account: APP,
            pull_secret: self.registry_config.is_some(),
        }
    }
}

pub fn service(port: u16) -> Value {
    json!({"spec": {"type": "ClusterIP", "selector": {"app": APP}, "ports": [{"port": 80, "targetPort": port, "protocol": "TCP"}]}})
}

pub fn opaque(values: &BTreeMap<String, String>) -> Value {
    let encoded: BTreeMap<_, _> = values.iter().map(|(k, v)| (k, BASE64_STANDARD.encode(v))).collect();
    json!({"type": "Opaque", "data": encoded})
}

pub async fn apply_workload(client: &Client, w: &WorkloadSpec<'_>) -> Result<()> {
    let ns = w.environment.namespace;
    apply(&Api::<ConfigMap>::namespaced(client.clone(), ns), APP, json!({"data": w.variables})).await?;
    let secrets = Api::<Secret>::namespaced(client.clone(), ns);
    apply(&secrets, APP, opaque(&w.secrets)).await?;
    if let Some(config) = &w.registry_config {
        apply(&secrets, "registry", registry_secret(config)).await?;
    }
    apply(&Api::<Deployment>::namespaced(client.clone(), ns), APP, deployment(&w.app())).await?;
    apply(&Api::<Service>::namespaced(client.clone(), ns), APP, service(w.environment.port)).await?;
    let mut ingress = json!({"metadata": {"annotations": {}}, "spec": {
        "ingressClassName": w.ingress_class,
        "rules": [{"host": w.hostname, "http": {"paths": [
            {"path": "/", "pathType": "Prefix", "backend": {"service": {"name": APP, "port": {"number": 80}}}}]}}],
    }});
    if let Some(issuer) = w.tls_cluster_issuer {
        ingress["metadata"]["annotations"]["cert-manager.io/cluster-issuer"] = issuer.into();
        ingress["spec"]["tls"] = json!([{"hosts": [w.hostname], "secretName": "preview-tls"}]);
    }
    apply(&Api::<Ingress>::namespaced(client.clone(), ns), APP, ingress).await
}

fn registry_secret(config: &str) -> Value {
    json!({"type": "kubernetes.io/dockerconfigjson", "data": {".dockerconfigjson": BASE64_STANDARD.encode(config)}})
}

pub fn docker_config(server: &str, username: &str, password: &str) -> String {
    // Docker Hub credentials live under a legacy key.
    let server = if server == "docker.io" { "https://index.docker.io/v1/" } else { server };
    json!({"auths": {server: {"auth": BASE64_STANDARD.encode(format!("{username}:{password}"))}}}).to_string()
}

#[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Rollout {
    Missing,
    Progressing,
    Ready,
    Failed(String),
}

pub async fn rollout(client: &Client, namespace: &str, name: &str) -> Result<Rollout> {
    let Some(d) = Api::<Deployment>::namespaced(client.clone(), namespace).get_opt(name).await? else {
        return Ok(Rollout::Missing);
    };
    let spec = &d.spec;
    let want = spec.replicas.unwrap_or(1);
    let status = d.status.clone().unwrap_or_default();
    if status.observed_generation < d.metadata.generation {
        return Ok(Rollout::Progressing);
    }
    let count = |n: Option<i32>| n.unwrap_or(0);
    if count(status.updated_replicas) >= want
        && count(status.available_replicas) >= want
        && count(status.replicas) == count(status.updated_replicas)
    {
        return Ok(Rollout::Ready);
    }
    let labels = spec.template.metadata.as_ref().and_then(|m| m.labels.as_ref());
    let number = labels.and_then(|l| l.get(DEPLOYMENT_LABEL)).map(String::as_str).unwrap_or_default();
    let waiting = waiting(client, namespace, &format!("app={name},{DEPLOYMENT_LABEL}={number}")).await?;
    if let Some((message, true)) = waiting {
        return Ok(Rollout::Failed(message));
    }
    let stalled = status.conditions.iter().flatten().find(|c| {
        matches!(
            (c.type_.as_deref(), c.status.as_deref()),
            (Some("Progressing"), Some("False")) | (Some("ReplicaFailure"), Some("True"))
        )
    });
    Ok(match stalled {
        Some(c) => Rollout::Failed(
            waiting.map(|w| w.0).or(c.message.clone()).unwrap_or_else(|| "the rollout stalled".into()),
        ),
        None => Rollout::Progressing,
    })
}

/// Why one of these pods is not running, and whether waiting longer is pointless.
pub async fn waiting(client: &Client, namespace: &str, selector: &str) -> Result<Option<(String, bool)>> {
    let pods = Api::<Pod>::namespaced(client.clone(), namespace).list(&ListParams::default().labels(selector)).await?;
    Ok(pods.iter().find_map(waiting_reason))
}

fn waiting_reason(pod: &Pod) -> Option<(String, bool)> {
    let container = pod.status.as_ref()?.container_statuses.as_ref()?.first()?;
    let waiting = container.state.as_ref()?.waiting.as_ref()?;
    let reason = waiting.reason.as_deref()?;
    let terminal = matches!(reason, "CreateContainerConfigError" | "InvalidImageName")
        || (reason == "CrashLoopBackOff" && container.restart_count >= 3);
    Some((format!("{reason}: {}", waiting.message.as_deref().unwrap_or("no details")), terminal))
}

/// Merged into a Deployment or StatefulSet, replaces its pods one by one.
pub fn restarted() -> Value {
    json!({"spec": {"template": {"metadata": {"annotations": {"ephemeral.platform/restarted-at": Utc::now().to_rfc3339()}}}}})
}

pub async fn restart(client: &Client, namespace: &str) -> Result<()> {
    Api::<Deployment>::namespaced(client.clone(), namespace)
        .patch(APP, &PatchParams::default(), &Patch::Merge(&restarted()))
        .await?;
    Ok(())
}

/// Requests deletion; true once the namespace is really gone.
pub async fn delete_namespace(client: &Client, namespace: &str) -> Result<bool> {
    let api = Api::<Namespace>::all(client.clone());
    Ok(api.delete_opt(namespace, &DeleteParams::default()).await?.is_none())
}

pub struct ManagedNamespace {
    pub name: String,
    pub environment: Option<Uuid>,
    pub created_at: Option<DateTime<Utc>>,
    pub terminating: bool,
}

pub async fn managed_namespaces(client: &Client, platform: Uuid) -> Result<Vec<ManagedNamespace>> {
    let list = Api::<Namespace>::all(client.clone())
        .list(&ListParams::default().labels(&format!("{PLATFORM_LABEL}={platform},{ENVIRONMENT_LABEL}")))
        .await?;
    Ok(list
        .iter()
        .map(|n| ManagedNamespace {
            name: n.name_any(),
            environment: n.labels().get(ENVIRONMENT_LABEL).and_then(|v| v.parse().ok()),
            created_at: n
                .creation_timestamp()
                .and_then(|t| DateTime::from_timestamp(t.0.as_second(), 0)),
            terminating: n.metadata.deletion_timestamp.is_some(),
        })
        .collect())
}

pub async fn logs(client: &Client, namespace: &str, selector: &str, tail: i64, bytes: i64) -> Result<Vec<(String, String)>> {
    let api = Api::<Pod>::namespaced(client.clone(), namespace);
    let mut out = Vec::new();
    for pod in api.list(&ListParams::default().labels(selector)).await? {
        let name = pod.name_any();
        let params = LogParams { tail_lines: Some(tail), limit_bytes: Some(bytes), ..Default::default() };
        let text = api.logs(&name, &params).await.unwrap_or_else(|e| format!("logs unavailable: {e}"));
        out.push((name, text));
    }
    Ok(out)
}

/// `(used, hard)` of the environment's quota.
pub async fn usage(client: &Client, namespace: &str) -> Result<Value> {
    let quota = Api::<ResourceQuota>::namespaced(client.clone(), namespace).get_opt("environment").await?;
    let status = quota.and_then(|q| q.status).unwrap_or_default();
    Ok(json!({"used": status.used, "hard": status.hard}))
}

pub async fn inspect(client: &Client) -> Result<(String, Value)> {
    let version = client.apiserver_version().await?.git_version;
    let nodes = Api::<Node>::all(client.clone()).list(&ListParams::default()).await?;
    let nodes: Vec<_> = nodes
        .iter()
        .map(|n| json!({"name": n.name_any(), "allocatable": n.status.as_ref().and_then(|s| s.allocatable.as_ref())}))
        .collect();
    Ok((version, json!({"nodes": nodes})))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workload_is_restricted_and_typed_correctly() {
        let policy = Resolved::default();
        let env = EnvironmentSpec {
            platform: Uuid::nil(),
            environment: Uuid::nil(),
            namespace: "n",
            policy: &policy,
            port: 8080,
            ingress_namespace: "kube-system",
        };
        let spec = WorkloadSpec {
            environment: &env,
            deployment_number: 3,
            image: "x:1",
            replicas: 1,
            health_path: Some("/healthz"),
            run_as_user: Some(1000),
            command: &[],
            variables: BTreeMap::new(),
            secrets: BTreeMap::new(),
            registry_config: None,
            hostname: "h",
            ingress_class: "traefik",
            tls_cluster_issuer: None,
        };
        let d: Deployment = serde_json::from_value(deployment(&spec.app())).unwrap();
        let pod = d.spec.template.spec.unwrap();
        assert_eq!(pod.automount_service_account_token, Some(false));
        assert_eq!(pod.security_context.unwrap().run_as_non_root, Some(true));
        let c = &pod.containers[0];
        assert_eq!(c.security_context.as_ref().unwrap().allow_privilege_escalation, Some(false));
        assert!(c.resources.as_ref().unwrap().limits.is_some());
    }
}
