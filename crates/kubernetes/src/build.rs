//! Image builds: one rootless BuildKit Job per deployment, in a namespace of its own,
//! never in a platform process.
use crate::{MANAGER, apply, egress};
use anyhow::Result;
use base64::{Engine, prelude::BASE64_STANDARD};
use k8s_openapi::api::{
    batch::v1::Job,
    core::v1::{Namespace, Pod, Secret},
    networking::v1::NetworkPolicy,
};
use kube::{
    Api, Client, ResourceExt,
    api::{DeleteParams, ListParams, LogParams, PostParams},
};
use serde_json::{Value, json};
use uuid::Uuid;

const NAMESPACE: &str = "ephemeral-builds";
const IMAGE: &str = "moby/buildkit:v0.35.2-rootless";
const TIMEOUT_SECS: i64 = 1800;

pub struct BuildSpec<'a> {
    pub deployment: Uuid,
    /// `https://host/owner/repo.git#<commit>[:<directory>]`
    pub git_context: String,
    pub git_token: Option<&'a str>,
    pub dockerfile: &'a str,
    pub image: &'a str,
    pub insecure_registry: bool,
    pub registry_config: Option<&'a str>,
    pub allowed_cidrs: &'a [String],
}

#[derive(Debug, PartialEq)]
pub enum BuildStatus {
    Running,
    Succeeded,
    Failed,
}

fn name(deployment: Uuid) -> String {
    format!("build-{deployment}")
}

fn job(b: &BuildSpec) -> Value {
    let name = name(b.deployment);
    let insecure = if b.insecure_registry { ",registry.insecure=true" } else { "" };
    let mut args = vec![
        "build".to_string(),
        "--progress=plain".into(),
        "--frontend=dockerfile.v0".into(),
        format!("--opt=context={}", b.git_context),
        format!("--opt=filename={}", b.dockerfile),
        format!("--output=type=image,name={},push=true{insecure}", b.image),
    ];
    if b.git_token.is_some() {
        args.push("--secret=id=GIT_AUTH_TOKEN,src=/credentials/git-token".into());
    }
    json!({
        "metadata": {"name": name, "labels": {"app.kubernetes.io/managed-by": MANAGER}},
        "spec": {
            "backoffLimit": 0,
            "activeDeadlineSeconds": TIMEOUT_SECS,
            "ttlSecondsAfterFinished": 3600,
            "template": {"spec": {
                "restartPolicy": "Never",
                "automountServiceAccountToken": false,
                "enableServiceLinks": false,
                "containers": [{
                    "name": "build",
                    "image": IMAGE,
                    "command": ["buildctl-daemonless.sh"],
                    "args": args,
                    "env": [
                        {"name": "BUILDKITD_FLAGS", "value": "--oci-worker-no-process-sandbox"},
                        {"name": "DOCKER_CONFIG", "value": "/credentials"},
                    ],
                    "resources": {"requests": {"cpu": "250m", "memory": "512Mi"}, "limits": {"cpu": "2", "memory": "4Gi"}},
                    // Rootless, not privileged: it only needs to create user namespaces.
                    "securityContext": {
                        "runAsUser": 1000, "runAsGroup": 1000,
                        "seccompProfile": {"type": "Unconfined"}, "appArmorProfile": {"type": "Unconfined"},
                    },
                    "volumeMounts": [
                        {"name": "state", "mountPath": "/home/user/.local/share/buildkit"},
                        {"name": "credentials", "mountPath": "/credentials", "readOnly": true},
                    ],
                }],
                "volumes": [
                    {"name": "state", "emptyDir": {"sizeLimit": "20Gi"}},
                    {"name": "credentials", "secret": {"secretName": name}},
                ],
            }},
        },
    })
}

/// Starts the build, or does nothing if this deployment's build already exists.
pub async fn start(client: &Client, b: &BuildSpec<'_>) -> Result<()> {
    apply(
        &Api::<Namespace>::all(client.clone()),
        NAMESPACE,
        json!({"metadata": {"labels": {"app.kubernetes.io/managed-by": MANAGER}}}),
    )
    .await?;
    apply(
        &Api::<NetworkPolicy>::namespaced(client.clone(), NAMESPACE),
        "builds",
        json!({"spec": {"podSelector": {}, "policyTypes": ["Ingress", "Egress"], "egress": egress(b.allowed_cidrs)}}),
    )
    .await?;
    let name = name(b.deployment);
    let mut data = json!({"config.json": BASE64_STANDARD.encode(b.registry_config.unwrap_or("{}"))});
    if let Some(token) = b.git_token {
        data["git-token"] = BASE64_STANDARD.encode(token).into();
    }
    apply(&Api::<Secret>::namespaced(client.clone(), NAMESPACE), &name, json!({"type": "Opaque", "data": data})).await?;
    let jobs = Api::<Job>::namespaced(client.clone(), NAMESPACE);
    match jobs.create(&PostParams::default(), &serde_json::from_value(job(b))?).await {
        Err(kube::Error::Api(e)) if e.code == 409 => Ok(()),
        r => Ok(r.map(drop)?),
    }
}

pub async fn status(client: &Client, deployment: Uuid) -> Result<BuildStatus> {
    let job = Api::<Job>::namespaced(client.clone(), NAMESPACE).get_opt(&name(deployment)).await?;
    let Some(job) = job else { return Ok(BuildStatus::Failed) };
    let status = job.status.unwrap_or_default();
    let is = |t: &str| status.conditions.iter().flatten().any(|c| c.type_ == t && c.status == "True");
    Ok(if is("Complete") {
        BuildStatus::Succeeded
    } else if is("Failed") {
        BuildStatus::Failed
    } else {
        BuildStatus::Running
    })
}

pub async fn logs(client: &Client, deployment: Uuid) -> Result<String> {
    let api = Api::<Pod>::namespaced(client.clone(), NAMESPACE);
    let pods = api.list(&ListParams::default().labels(&format!("job-name={}", name(deployment)))).await?;
    let Some(pod) = pods.items.first() else { return Ok(String::new()) };
    let params = LogParams { limit_bytes: Some(4 << 20), ..Default::default() };
    Ok(api.logs(&pod.name_any(), &params).await.unwrap_or_else(|e| format!("logs unavailable: {e}")))
}

/// Removes the Job and the credentials it used.
pub async fn cleanup(client: &Client, deployment: Uuid) -> Result<()> {
    let name = name(deployment);
    Api::<Job>::namespaced(client.clone(), NAMESPACE).delete_opt(&name, &DeleteParams::background()).await?;
    Api::<Secret>::namespaced(client.clone(), NAMESPACE).delete_opt(&name, &DeleteParams::default()).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_job_is_valid_and_unprivileged() {
        let j: Job = serde_json::from_value(job(&BuildSpec {
            deployment: Uuid::nil(),
            git_context: "https://github.com/a/b.git#abc".into(),
            git_token: Some("s3cret"),
            dockerfile: "Dockerfile",
            image: "r/x:1",
            insecure_registry: false,
            registry_config: None,
            allowed_cidrs: &[],
        }))
        .unwrap();
        let text = serde_json::to_string(&j).unwrap();
        assert!(!text.contains("s3cret") && !text.contains("privileged"));
    }
}
