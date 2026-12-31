//! Acceptance checks, run with a canary in two borrowed namespaces. The canary is
//! this same binary, so pulling it also proves that nodes can pull from the registry.
use crate::cluster::Cluster;
use anyhow::Result;
use veyra_agent_protocol::{Amounts, Check, Slot, Verdict::*, Workload, hostname};
use k8s_openapi::api::authorization::v1::SelfSubjectAccessReview;
use kube::{Api, api::PostParams};
use serde_json::{Value, json};
use std::{collections::BTreeMap, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    time::{Instant, sleep, timeout},
};
use uuid::Uuid;

const BODY: &str = "veyra canary";
const PORT: u16 = 8080;

/// The canary: answers HTTP, and reports which addresses it can reach.
pub async fn canary() -> Result<()> {
    let listener = TcpListener::bind(("0.0.0.0", PORT)).await?;
    tokio::spawn(async move {
        for (kind, name) in [("open", "PROBE_OPEN"), ("closed", "PROBE_CLOSED")] {
            for target in std::env::var(name).unwrap_or_default().split(',').filter(|t| !t.is_empty()) {
                // What should work gets time to come up; what should not is tried once.
                let deadline = Instant::now() + Duration::from_secs(if kind == "open" { 40 } else { 0 });
                let mut result = probe(target).await;
                while result != "open" && Instant::now() < deadline {
                    sleep(Duration::from_secs(1)).await;
                    result = probe(target).await;
                }
                println!("{}", json!({"probe": target, "expected": kind, "result": result}));
            }
        }
        println!("{}", json!({"probe": "done"}));
    });
    loop {
        let (mut s, _) = listener.accept().await?;
        tokio::spawn(async move {
            let _ = s.read(&mut [0; 1024]).await;
            let _ = s.write_all(format!("HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{BODY}", BODY.len()).as_bytes()).await;
        });
    }
}

/// Runs ahead of a container, in its pod. Network policies reach a new pod a moment after it starts,
/// and a migration tool that does not try twice would fail on them. Gives up without an error, as
/// the container itself reports best what it misses.
pub async fn wait(targets: impl Iterator<Item = String>) {
    let _ = timeout(Duration::from_secs(30), async {
        for target in targets {
            while probe(&target).await != "open" {
                sleep(Duration::from_millis(200)).await;
            }
        }
    }).await;
}

/// `open`, `closed`, or `unresolved`, which proves nothing about the network.
async fn probe(target: &str) -> &'static str {
    let Ok(mut addresses) = tokio::net::lookup_host(target).await else { return "unresolved" };
    let Some(address) = addresses.next() else { return "unresolved" };
    match timeout(Duration::from_secs(4), TcpStream::connect(address)).await {
        Ok(Ok(_)) => "open",
        _ => "closed",
    }
}

fn workload(image: &str, open: &[String], closed: &[String]) -> Workload {
    Workload {
        image: image.into(),
        port: PORT,
        replicas: 1,
        health_path: Some("/".into()),
        run_as_user: Some(65532),
        command: vec!["veyra-agent".into(), "canary".into()],
        requests: Amounts { cpu: "10m".into(), memory: "16Mi".into() },
        limits: Amounts { cpu: "100m".into(), memory: "64Mi".into() },
        variables: BTreeMap::from([("PROBE_OPEN".into(), open.join(",")), ("PROBE_CLOSED".into(), closed.join(","))]),
        secrets: BTreeMap::new(),
    }
}

/// Asks the API server what this ServiceAccount may do, without doing it.
async fn permissions(c: &Cluster) -> Check {
    const NAME: &str = "Agent permissions";
    let pool = c.config.pool[0].as_str();
    let forbidden = [
        ("", "secrets", "list", ""), ("", "secrets", "get", "kube-system"), ("", "namespaces", "create", ""), ("", "namespaces", "delete", ""),
        ("", "pods/exec", "create", pool), ("", "pods", "create", "default"), ("apps", "deployments", "patch", "default"),
        ("apps", "deployments", "create", c.config.gateway_namespace.as_str()), ("gateway.networking.k8s.io", "httproutes", "create", "default"),
        ("rbac.authorization.k8s.io", "clusterrolebindings", "create", ""), ("rbac.authorization.k8s.io", "rolebindings", "create", pool),
        ("rbac.authorization.k8s.io", "clusterroles", "escalate", ""), ("", "users", "impersonate", ""),
        ("apiextensions.k8s.io", "customresourcedefinitions", "create", ""), ("admissionregistration.k8s.io", "validatingwebhookconfigurations", "create", ""),
    ];
    let api = Api::<SelfSubjectAccessReview>::all(c.client.clone());
    let mut excess = Vec::new();
    for (group, resource, verb, namespace) in forbidden {
        let (resource, sub) = resource.split_once('/').unwrap_or((resource, ""));
        let review = json!({"apiVersion": "authorization.k8s.io/v1", "kind": "SelfSubjectAccessReview", "metadata": {},
            "spec": {"resourceAttributes": {"group": group, "resource": resource, "subresource": sub, "verb": verb, "namespace": namespace}}});
        let answer = match serde_json::from_value(review) {
            Ok(r) => api.create(&PostParams::default(), &r).await,
            Err(e) => return Check::new(NAME, Unknown, e.to_string(), ""),
        };
        match answer {
            Ok(r) if r.status.as_ref().is_some_and(|s| s.allowed) => excess.push(format!("{verb} {resource} in {}", if namespace.is_empty() { "the cluster" } else { namespace })),
            Ok(_) => {}
            Err(e) => return Check::new(NAME, Unknown, format!("cannot review access: {e}"), "Allow the ServiceAccount to create SelfSubjectAccessReviews."),
        }
    }
    match excess.is_empty() {
        true => Check::new(NAME, Pass, "limited to the pool", ""),
        false => Check::new(NAME, Fail, format!("the agent may {}", excess.join(", ")), "Remove every role binding other than the chart's from this ServiceAccount."),
    }
}

impl Cluster {
    /// The checks, or why the namespaces could not be cleaned afterwards.
    pub async fn verify(&self, run: Uuid, slots: &[Slot; 2]) -> Result<Vec<Check>, String> {
        let mut checks = vec![permissions(self).await];
        for s in slots {
            self.confirm(s).await?;
            self.owned(&s.namespace, run).await?;
        }
        self.canaries(run, slots, &mut checks).await;
        for s in slots {
            self.clean(&s.namespace, run).await?;
        }
        checks.push(Check::new("Cleanup", Pass, "both namespaces are empty again", ""));
        if self.config.strict {
            require_complete(&mut checks);
        }
        Ok(checks)
    }

    async fn canaries(&self, run: Uuid, [a, b]: &[Slot; 2], checks: &mut Vec<Check>) {
        let c = &self.config;
        let service = |s: &Slot| format!("{APP}.{}.svc.cluster.local:80", s.namespace);
        const APP: &str = veyra_kubernetes::APP;
        // The second canary only listens at first: something has to be there not to be reached.
        let listening = workload(&c.canary_image, &[], &[]);
        if let Err(check) = self.up(b, run, 1, &listening, "Image pull and start").await {
            return checks.push(check);
        }
        checks.push(Check::new("Image pull and start", Pass, "a node pulled the canary and it runs under restricted Pod Security", ""));
        let own = [service(a)];
        let mut closed = vec![service(b), "kubernetes.default.svc.cluster.local:443".into(), "169.254.169.254:80".into()];
        closed.extend(c.staging.iter().cloned());
        if c.strict {
            // A timeout from the preview proves little if the destination itself is down.
            for target in &c.staging {
                if probe(target).await != "open" {
                    checks.push(Check::new("Staging control", Unknown, format!("the agent could not reach {target}"),
                        "Check that the endpoint is live and reachable from the agent, not the preview."));
                    return;
                }
            }
            checks.push(Check::new("Staging control", Pass, "the agent reached the configured staging endpoints", ""));
        }
        if let Err(check) = self.up(a, run, 1, &workload(&c.canary_image, &own, &closed), "Isolation").await {
            return checks.push(check);
        }
        checks.push(self.probes(a, "Outgoing isolation", &own[0], &closed).await);
        // Routed before it is replaced below, which would interrupt it.
        self.route(run, checks).await;
        let other = [service(b)];
        if let Err(check) = self.up(b, run, 2, &workload(&c.canary_image, &other, &own), "Isolation").await {
            return checks.push(check);
        }
        checks.push(self.probes(b, "Isolation between previews", &other[0], &own).await);
        const POLICY: &str = "Check that the network plugin enforces NetworkPolicy, and look for other policies that allow more.";
        // This pod stands for anything in the cluster that is not the gateway.
        checks.push(match probe(&service(a)).await {
            "closed" => Check::new("Incoming isolation", Pass, "a pod outside the pool cannot reach a preview directly", ""),
            "open" => Check::new("Incoming isolation", Fail, "a pod outside the pool reached a preview directly", POLICY),
            _ => Check::new("Incoming isolation", Unknown, "the preview's service name did not resolve", "Check cluster DNS."),
        });
        if c.staging.is_empty() {
            checks.push(Check::new("Staging endpoints", Warn, "no staging address was configured to test against", "Set verification.stagingEndpoints in the chart to services previews must not reach."));
        }
    }

    async fn up(&self, slot: &Slot, run: Uuid, generation: i64, w: &Workload, name: &str) -> Result<(), Check> {
        const REMEDY: &str = "Check that the node role, or the Fargate pod execution role, may pull this image, then look at the pod's events.";
        self.deploy(slot, run, generation, w).await.map_err(|e| Check::new(name, Fail, format!("{e:#}"), "Compare the agent's Role and the admission policy with the chart."))?;
        self.settled_pod(&slot.namespace).await.map_err(|why| Check::new(name, Fail, why, REMEDY))
    }

    /// Only the pod: the two canaries share a host, and `route` tests that by itself.
    async fn settled_pod(&self, ns: &str) -> Result<(), String> {
        let started = Instant::now();
        loop {
            match veyra_kubernetes::rollout(&self.client, ns, veyra_kubernetes::APP).await {
                Ok(veyra_kubernetes::Rollout::Ready) => return Ok(()),
                Ok(veyra_kubernetes::Rollout::Failed(why)) => return Err(why),
                _ if started.elapsed() > Duration::from_secs(120) => return Err("the canary did not become ready".into()),
                _ => sleep(Duration::from_secs(1)).await,
            }
        }
    }

    async fn probes(&self, slot: &Slot, name: &str, own: &str, blocked: &[String]) -> Check {
        let started = Instant::now();
        while started.elapsed() < Duration::from_secs(90) {
            let logs = veyra_kubernetes::logs(&self.client, &slot.namespace, "app=app", 100, 65536).await.unwrap_or_default();
            // A canary being replaced may still be listed; only a finished one of ours counts.
            for (_, log) in logs {
                let lines: Vec<Value> = log.lines().filter_map(|l| serde_json::from_str(l).ok()).collect();
                if lines.len() < 2 || lines.last().is_none_or(|l| l["probe"] != "done") {
                    continue;
                }
                return judge(name, &lines, own, blocked);
            }
            sleep(Duration::from_secs(1)).await;
        }
        Check::new(name, Unknown, "the canary did not report", "Read the canary's log in the pool namespace.")
    }

    async fn route(&self, run: Uuid, checks: &mut Vec<Check>) {
        const REMEDY: &str = "Check the Gateway's allowedRoutes, the wildcard DNS record and the certificate for the preview domain.";
        let c = &self.config;
        let host = hostname(run, &c.domain);
        let (http, url) = match self.visitor(&host).await {
            Ok(v) => v,
            Err(why) => return checks.push(Check::new("Route", Unknown, why, "Correct verification.gatewayAddress in the chart.")),
        };
        let started = Instant::now();
        let why = loop {
            let why = match http.get(&url).send().await {
                Ok(r) if r.status().is_success() => match r.text().await {
                    Ok(t) if t == BODY => break None,
                    _ => "something else answered".to_owned(),
                },
                Ok(r) => format!("the gateway answered {}", r.status()),
                Err(e) => format!("{:#}", anyhow::Error::from(e)),
            };
            if started.elapsed() > Duration::from_secs(60) {
                break Some(why);
            }
            sleep(Duration::from_secs(2)).await;
        };
        checks.push(match why {
            None => Check::new("Route", Pass, format!("{host} reaches the canary through the gateway"), ""),
            Some(why) => Check::new("Route", Fail, format!("{host}: {why}"), REMEDY),
        });
        if c.scheme != "https" {
            checks.push(Check::new("TLS", Warn, "previews use plain HTTP", "Use an HTTPS listener with a certificate for the preview domain."));
        }
    }
}

const REQUIRED: &[&str] = &["Agent permissions", "Image pull and start", "Staging control", "Outgoing isolation",
    "Route", "Isolation between previews", "Incoming isolation", "Cleanup"];

fn require_complete(checks: &mut Vec<Check>) {
    for check in &mut *checks {
        if check.verdict == Warn {
            check.verdict = Fail;
        }
    }
    if let Some(missing) = REQUIRED.iter().find(|&&name| !checks.iter().any(|c| c.name == name)) {
        checks.push(Check::new("Strict verification", Unknown, format!("missing check: {missing}"), "Resolve the earlier errors and verify again."));
    }
}

fn judge(name: &str, lines: &[Value], own: &str, blocked: &[String]) -> Check {
    const POLICY: &str = "Check that the network plugin enforces NetworkPolicy, and look for other policies that allow more.";
    let of = |expected: &str, results: &[&str]| -> Vec<String> {
        lines.iter().filter(|l| l["expected"] == expected && results.contains(&l["result"].as_str().unwrap_or_default()))
            .map(|l| l["probe"].as_str().unwrap_or_default().to_owned()).collect()
    };
    let leaks = of("closed", &["open"]);
    let unresolved = of("closed", &["unresolved"]);
    let broken = of("open", &["closed", "unresolved"]);
    if !leaks.is_empty() {
        Check::new(name, Fail, format!("a preview reached {}", leaks.join(", ")), POLICY)
    } else if !broken.is_empty() {
        Check::new(name, Fail, format!("a preview cannot reach its own service {}", broken.join(", ")), "Allow DNS and traffic within the namespace in the network policy.")
    } else if !unresolved.is_empty() {
        Check::new(name, Unknown, format!("{} did not resolve, so nothing was proved", unresolved.join(", ")), "Correct the address in verification.stagingEndpoints.")
    } else {
        // The end marker can survive a truncated log. Only credit targets actually tested.
        let closed = of("closed", &["closed"]);
        if !lines.iter().any(|l| l["expected"] == "open" && l["probe"] == own && l["result"] == "open")
            || blocked.iter().any(|target| !closed.contains(target))
        {
            return Check::new(name, Unknown, "the canary did not report every target", "Check the canary logs and run verification again.");
        }
        Check::new(name, Pass, format!("{} are out of reach", closed.join(", ")), "")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strict_verification_requires_every_check_and_no_warnings() {
        let mut checks: Vec<_> = REQUIRED.iter().map(|&name| Check::new(name, Pass, "", "")).collect();
        require_complete(&mut checks);
        assert!(veyra_agent_protocol::passed(&checks));
        checks.push(Check::new("TLS", Warn, "not encrypted", "use HTTPS"));
        require_complete(&mut checks);
        assert!(!veyra_agent_protocol::passed(&checks));
        checks.retain(|c| !matches!(c.name.as_str(), "TLS" | "Staging control"));
        require_complete(&mut checks);
        assert!(!veyra_agent_protocol::passed(&checks));
    }

    #[test]
    fn an_unresolved_name_is_not_isolation() {
        let line = |e: &str, r: &str| json!({"probe": "x", "expected": e, "result": r});
        let verdict = |l: &[Value]| judge("n", l, "x", &["x".into()]).verdict;
        assert_eq!(verdict(&[line("open", "open"), line("closed", "closed")]), Pass);
        assert_eq!(verdict(&[line("open", "open"), line("closed", "unresolved")]), Unknown);
        assert_eq!(verdict(&[line("open", "closed"), line("closed", "closed")]), Fail);
        assert_eq!(verdict(&[line("open", "open"), line("closed", "open")]), Fail);
        assert_eq!(verdict(&[line("closed", "closed"), json!({"probe": "done"})]), Unknown);
        let truncated = [line("open", "open"), line("closed", "closed"), json!({"probe": "done"})];
        assert_eq!(judge("n", &truncated, "x", &["x".into(), "api.staging:80".into()]).verdict, Unknown);
    }
}
