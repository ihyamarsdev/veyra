//! What the agent must still know after a restart: the newest generation of each environment, where
//! it lives, when it ends, and tombstones for the ones that ended. Kept in a ConfigMap; no secrets.
use anyhow::Result;
use chrono::{DateTime, Duration, Utc};
use veyra_agent_protocol::{Held, NOT_HERE, Operation, Outcome, Slot};
use k8s_openapi::api::core::v1::ConfigMap;
use kube::{Api, Client};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;
use uuid::Uuid;

const NAME: &str = "veyra-agent-ledger";
/// Longer than any operation's deadline, so nothing can slip past a forgotten tombstone.
const TOMBSTONE_DAYS: i64 = 7;

#[derive(Clone, Serialize, Deserialize)]
pub struct Entry {
    pub generation: i64,
    pub operation: Uuid,
    pub slot: Slot,
    pub expires_at: DateTime<Utc>,
    /// The environment is gone; only newer generations count.
    pub gone: bool,
    pub outcome: Option<Outcome>,
    pub updated_at: DateTime<Utc>,
    /// Set once the environment is being ended.
    #[serde(default)]
    pub farewell: Option<Farewell>,
}

/// The jobs for `before_delete`, which run once however often, and by whomever, the end is started.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Farewell {
    /// The one its jobs carry, so that whoever takes over finds them.
    pub generation: i64,
    /// What went wrong, once they are over.
    pub notes: Option<Vec<String>>,
}

#[derive(Default, Serialize, Deserialize)]
pub struct Ledger {
    pub environments: BTreeMap<Uuid, Entry>,
}

#[derive(Debug, PartialEq)]
pub enum Admission {
    /// Newly written down; carry it out.
    Accepted,
    /// Seen before and unfinished.
    Again,
    /// Seen before; this was the answer.
    Answered(Outcome),
    Refused(String),
}

impl Ledger {
    pub async fn load(client: &Client, namespace: &str) -> Result<Self> {
        let map = Api::<ConfigMap>::namespaced(client.clone(), namespace).get_opt(NAME).await?;
        let text = map.and_then(|m| m.data).and_then(|mut d| d.remove("ledger"));
        Ok(text.map(|t| serde_json::from_str(&t)).transpose()?.unwrap_or_default())
    }

    pub async fn save(&mut self, client: &Client, namespace: &str) -> Result<()> {
        let old = Utc::now() - Duration::days(TOMBSTONE_DAYS);
        self.environments.retain(|_, e| !e.gone || e.updated_at > old);
        let api = Api::<ConfigMap>::namespaced(client.clone(), namespace);
        veyra_kubernetes::apply(&api, NAME, json!({"data": {"ledger": serde_json::to_string(self)?}})).await
    }

    pub fn holder(&self, namespace: &str) -> Option<Uuid> {
        self.environments.iter().find(|(_, e)| !e.gone && e.slot.namespace == namespace).map(|(id, _)| *id)
    }

    pub fn held(&self) -> Vec<Held> {
        let held = |(id, e): (&Uuid, &Entry)| Held { environment: *id, namespace: e.slot.namespace.clone(), generation: e.generation, expires_at: e.expires_at, gone: e.gone };
        self.environments.iter().map(held).collect()
    }

    /// Decides about a change and records it. Order comes from generations, not from arrival.
    pub fn admit(&mut self, op: &Operation, slot: &Slot, expires_at: Option<DateTime<Utc>>, cleanup: bool) -> Admission {
        if let Some(e) = self.environments.get(&op.environment_id) {
            if e.operation == op.operation_id {
                return e.outcome.clone().map_or(Admission::Again, Admission::Answered);
            }
            if op.generation <= e.generation {
                return Admission::Refused(format!("generation {} is not newer than {}", op.generation, e.generation));
            }
            if !e.gone && e.slot != *slot {
                return Admission::Refused("the environment holds another namespace".into());
            }
        }
        if let Some(other) = self.holder(&slot.namespace).filter(|o| *o != op.environment_id) {
            return Admission::Refused(format!("namespace {} belongs to environment {other}", slot.namespace));
        }
        let previous = self.environments.get(&op.environment_id);
        if expires_at.is_none() && !cleanup && previous.is_none_or(|e| e.gone) {
            return Admission::Refused(NOT_HERE.into());
        }
        let farewell = cleanup.then(|| match previous {
            // Nothing is left for them to work with.
            Some(Entry { gone: true, farewell: None, generation, .. }) => Farewell { generation: *generation, notes: Some(Vec::new()) },
            Some(Entry { farewell: Some(f), .. }) => f.clone(),
            _ => Farewell { generation: op.generation, notes: None },
        });
        let entry = Entry {
            farewell,
            generation: op.generation,
            operation: op.operation_id,
            slot: slot.clone(),
            expires_at: expires_at.or(previous.map(|e| e.expires_at)).unwrap_or_else(Utc::now),
            gone: false,
            outcome: None,
            updated_at: Utc::now(),
        };
        self.environments.insert(op.environment_id, entry);
        Admission::Accepted
    }

    pub fn finish(&mut self, environment: Uuid, operation: Uuid, outcome: &Outcome, gone: bool) {
        if let Some(e) = self.environments.get_mut(&environment).filter(|e| e.operation == operation) {
            e.outcome = Some(outcome.clone());
            e.gone = gone;
            e.updated_at = Utc::now();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use veyra_agent_protocol::Action;

    fn op(env: Uuid, generation: i64) -> Operation {
        let slot = Slot { namespace: "p1".into(), uid: "u".into() };
        Operation {
            operation_id: Uuid::new_v4(), organization_id: Uuid::nil(), cluster_id: Uuid::nil(), environment_id: env, generation,
            issued_at: Utc::now(), deadline: Utc::now(), action: Action::Cleanup { slot, plan: None },
        }
    }

    #[test]
    fn order_ownership_and_replay() {
        let (mut l, a, b) = (Ledger::default(), Uuid::new_v4(), Uuid::new_v4());
        let slot = |n: &str, u: &str| Slot { namespace: n.into(), uid: u.into() };
        let (p1, later) = (slot("p1", "u"), Some(Utc::now()));
        let refused = |r| matches!(r, Admission::Refused(_));
        assert!(refused(l.admit(&op(a, 1), &p1, None, false)), "restart of nothing");
        let first = op(a, 2);
        assert_eq!(l.admit(&first, &p1, later, false), Admission::Accepted);
        assert_eq!(l.admit(&first, &p1, later, false), Admission::Again);
        let done = Outcome::Done { data: json!(null) };
        l.finish(a, first.operation_id, &done, false);
        assert_eq!(l.admit(&first, &p1, later, false), Admission::Answered(done.clone()));
        assert!(refused(l.admit(&op(a, 2), &p1, later, false)), "same generation");
        assert!(refused(l.admit(&op(a, 1), &p1, later, false)), "older");
        assert!(refused(l.admit(&op(a, 3), &slot("p1", "other"), None, true)), "recreated namespace");
        assert!(refused(l.admit(&op(b, 1), &p1, later, false)), "occupied");
        let end = op(a, 4);
        assert_eq!(l.admit(&end, &p1, None, true), Admission::Accepted);
        l.finish(a, end.operation_id, &done, true);
        assert!(refused(l.admit(&op(a, 3), &p1, later, false)), "a late deploy after cleanup");
        assert_eq!(l.admit(&op(b, 1), &p1, later, false), Admission::Accepted);
    }

    #[test]
    fn the_last_jobs_belong_to_the_first_end() {
        let (mut l, a) = (Ledger::default(), Uuid::new_v4());
        let (p1, later) = (Slot { namespace: "p1".into(), uid: "u".into() }, Some(Utc::now()));
        let farewell = |l: &Ledger| l.environments[&a].farewell.clone();
        l.admit(&op(a, 1), &p1, later, false);
        assert_eq!(farewell(&l), None);
        // Begun while Veyra was away; its cleanup goes on with the same jobs.
        l.environments.get_mut(&a).unwrap().farewell = Some(Farewell { generation: 1, notes: None });
        l.admit(&op(a, 2), &p1, None, true);
        assert_eq!(farewell(&l), Some(Farewell { generation: 1, notes: None }));
        // Kept after all: the next end is another one.
        l.admit(&op(a, 3), &p1, later, false);
        assert_eq!(farewell(&l), None);
        l.admit(&op(a, 4), &p1, None, true);
        assert_eq!(farewell(&l), Some(Farewell { generation: 4, notes: None }));
        // Ended by an agent that did not know of them.
        let e = l.environments.get_mut(&a).unwrap();
        (e.gone, e.farewell) = (true, None);
        l.admit(&op(a, 5), &p1, None, true);
        assert_eq!(farewell(&l).unwrap().notes, Some(Vec::new()));
        let old = json!({"generation": 1, "operation": a, "slot": p1, "expires_at": Utc::now(), "gone": false, "outcome": null, "updated_at": Utc::now()});
        assert!(serde_json::from_value::<Entry>(old).is_ok(), "a ledger from before");
    }
}
