//! Policies of agents' tokens, in Rego. They see one request and answer whether it may go on.
use anyhow::{Context, bail};
use regorus::{Engine, Value};
use serde_json::json;
use std::{num::NonZeroU32, time::Duration};
use veyra_core::{Error, Result};

pub const MAX_LENGTH: usize = 65_536;
/// Far more than an honest policy needs. One that runs longer refuses.
const TIME: Duration = Duration::from_millis(200);

fn engine(policy: &str) -> anyhow::Result<Engine> {
    let mut engine = Engine::new();
    engine.set_execution_timer_config(regorus::utils::limits::ExecutionTimerConfig { limit: TIME, check_interval: NonZeroU32::new(100).expect("not zero") });
    engine.add_policy("policy".into(), format!("package veyra.policy\n{policy}"))?;
    Ok(engine)
}

/// Whether a policy can be used at all, said in words its author can act on.
pub fn check(policy: &str) -> Result<()> {
    if policy.trim().is_empty() {
        return Err(Error::invalid("the policy cannot be empty"));
    }
    if policy.len() > MAX_LENGTH {
        return Err(Error::invalid(format!("the policy cannot be longer than {MAX_LENGTH} characters")));
    }
    if policy.lines().any(|l| l.trim_start().strip_prefix("package").is_some_and(|r| r.is_empty() || r.starts_with(char::is_whitespace))) {
        return Err(Error::invalid("leave out the package line, Veyra adds its own"));
    }
    let probe = json!({"request": {"method": "GET", "path": [], "body": null}, "veyra_metadata": {}, "token": {}});
    decide(policy, &probe).map(drop).map_err(|e| Error::invalid(format!("the policy does not work: {}", explain(&format!("{e:#}")))))
}

/// The engine draws the place below its message. What the author needs is their own line, which has
/// one less than the engine's, and the reason.
fn explain(e: &str) -> String {
    let line = e.split("--> policy:").nth(1).and_then(|r| r.split(':').next()?.parse::<usize>().ok());
    let reason = e.rsplit("error: ").next().unwrap_or(e).trim();
    match line {
        Some(n) => format!("line {}: {reason}", n.saturating_sub(1).max(1)),
        None => reason.into(),
    }
}

fn decide(policy: &str, input: &serde_json::Value) -> anyhow::Result<bool> {
    let mut engine = engine(policy)?;
    engine.set_input(Value::from_json_str(&input.to_string())?);
    match engine.eval_rule("data.veyra.policy.allow".into()).context("allow")? {
        Value::Bool(answer) => Ok(answer),
        Value::Undefined => Ok(false),
        _ => bail!("allow must be true or false"),
    }
}

/// Only a plain `true` allows. An error refuses too.
pub async fn allows(policy: String, input: serde_json::Value) -> bool {
    let judged = tokio::task::spawn_blocking(move || decide(&policy, &input)).await;
    match judged {
        Ok(Ok(answer)) => answer,
        Ok(Err(e)) => {
            tracing::warn!("a policy gave no answer: {e:#}");
            false
        }
        Err(e) => {
            tracing::error!("judging a policy: {e}");
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(method: &str, environment: Option<&str>) -> serde_json::Value {
        json!({"request": {"method": method, "path": ["environments", "e1", "deploy"], "body": {"key": "FEATURE_X"}},
            "veyra_metadata": {"environment_id": environment}, "token": {"id": "t", "name": "n"}})
    }

    #[test]
    fn only_true_allows() {
        let read = "default allow := false\n\nallow if {\n\tinput.request.method in {\"GET\", \"HEAD\"}\n\tinput.veyra_metadata.environment_id == \"e1\"\n}";
        assert!(decide(read, &input("GET", Some("e1"))).unwrap());
        assert!(!decide(read, &input("DELETE", Some("e1"))).unwrap());
        assert!(!decide(read, &input("GET", Some("e2"))).unwrap());
        assert!(!decide(read, &input("GET", None)).unwrap());
        // Nothing defined, or something that is not a boolean.
        assert!(!decide("other := true", &input("GET", None)).unwrap_or(false));
        assert!(!decide("allow := \"yes\"", &input("GET", None)).unwrap_or(false));
        let body = "allow if startswith(input.request.body.key, \"FEATURE_\")";
        assert!(decide(body, &input("POST", None)).unwrap());
        let path = "allow if input.request.path == [\"environments\", \"e1\", \"deploy\"]";
        assert!(decide(path, &input("POST", None)).unwrap());
    }

    #[test]
    fn unusable_policies_are_refused() {
        for bad in ["", "  ", "package x\nallow := true", "allow if {", "allow if nonsense(1)", "allow := http.send({\"method\": \"get\", \"url\": \"http://x\"})", "allow := opa.runtime()"] {
            assert!(check(bad).is_err(), "{bad}");
        }
        assert!(check(&"#".repeat(MAX_LENGTH + 1)).is_err());
        let e = check("default allow := false\nallow if {\n  nonsense(1)\n}").unwrap_err().to_string();
        assert!(e.contains("line 3: "), "{e}");
        check("# comment first\ndefault allow := false\nallow if input.request.method == \"GET\"").unwrap();
    }

    #[test]
    fn an_endless_policy_refuses() {
        let slow = "allow if count([1 | some a in numbers.range(1, 3000); some b in numbers.range(1, 3000); a * b == -1]) == 0";
        let started = std::time::Instant::now();
        assert!(!decide(slow, &input("GET", None)).unwrap_or(false));
        assert!(started.elapsed() < Duration::from_secs(5));
    }
}
