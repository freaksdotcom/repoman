use serde::{Deserialize, Serialize};

use crate::domain::{Revision, Timestamp, TodoId, TodoStatus};

/// One full revision of a todo record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Todo {
    pub todo_id: TodoId,
    pub revision: Revision,
    pub title: String,
    pub description: String,
    pub status: TodoStatus,
    /// Stored owner text. New writes normalize through actor identity, but
    /// legacy imports preserve values such as `root` that are not `user@host`.
    pub owner: Option<String>,
    pub sort_order: i64,
    pub verification: Option<String>,
    pub blocking_reason: Option<String>,
    pub review_after: Option<Timestamp>,
    pub tags: Vec<String>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    pub completed_at: Option<Timestamp>,
    pub deleted_at: Option<Timestamp>,
}

impl Todo {
    /// Returns true when this snapshot is not a tombstone.
    pub fn is_live(&self) -> bool {
        self.deleted_at.is_none() && self.status.is_live()
    }
}
