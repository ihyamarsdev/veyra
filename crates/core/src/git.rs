//! What a Git provider can tell the platform, in terms no provider owns.
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GitEvent {
    /// `owner/name`
    pub repository: String,
    pub repository_id: i64,
    /// When the provider saw the change; orders events that arrive out of order.
    pub at: DateTime<Utc>,
    pub change: Change,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Change {
    Pushed { branch: String, commit: String },
    BranchDeleted { branch: String },
    PullRequestUpdated { number: i64, branch: String, commit: String, from_fork: bool },
    PullRequestClosed { number: i64 },
}
