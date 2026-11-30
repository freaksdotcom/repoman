use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::domain::{Revision, Status, TodoId};

/// One full revision of a todo record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Todo {
    pub todo_id: TodoId,
    pub revision: Revision,
    pub title: String,
    pub description: String,
    pub status: Status,
    /// Stored owner text. New writes normalize through actor identity, but
    /// legacy imports preserve values such as `root` that are not `user@host`.
    pub owner: Option<String>,
    pub sort_order: i64,
    pub verification: Option<String>,
    pub blocking_reason: Option<String>,
    pub review_after: Option<DateTime<Utc>>,
    pub tags: Vec<String>,
    /// Set when the todo is created and never changed.
    pub created_at: DateTime<Utc>,
    /// Set on every edit, including status changes and deletion.
    pub updated_at: DateTime<Utc>,
    /// Set when the todo first enters `in_progress`.
    pub started_at: Option<DateTime<Utc>>,
    /// Set when the todo is done or deleted; cleared on reopen or restore.
    pub completed_at: Option<DateTime<Utc>>,
}

impl Todo {
    /// Returns true when this snapshot is a deletion tombstone.
    pub fn is_deleted(&self) -> bool {
        self.status == Status::Removed
    }

    /// Returns true when this snapshot is not a deletion tombstone.
    pub fn is_live(&self) -> bool {
        self.status.is_live()
    }

    /// Marks this snapshot deleted at `at`.
    ///
    /// Deletion is terminal for the record version: it sets the status to
    /// `removed`, records `at` as the completed time, and bumps `updated_at`.
    /// Callers append the marked snapshot as the next revision.
    pub fn mark_deleted(&mut self, at: DateTime<Utc>) {
        self.status = Status::Removed;
        self.completed_at = Some(at);
        self.updated_at = at;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{Revision, TodoId};
    use chrono::{DateTime, Utc};

    fn open_todo() -> Todo {
        let at = DateTime::<Utc>::from_timestamp(0, 0).expect("unix epoch");
        Todo {
            todo_id: TodoId::new("t1"),
            revision: Revision::FIRST,
            title: "title".to_owned(),
            description: String::new(),
            status: Status::Open,
            owner: None,
            sort_order: 0,
            verification: None,
            blocking_reason: None,
            review_after: None,
            tags: Vec::new(),
            created_at: at,
            updated_at: at,
            started_at: None,
            completed_at: None,
        }
    }

    #[test]
    fn deleting_sets_status_and_completed_time() {
        let mut todo = open_todo();
        let at = DateTime::<Utc>::from_timestamp(5, 0).expect("valid timestamp");
        todo.mark_deleted(at);
        assert!(todo.is_deleted());
        assert!(!todo.is_live());
        assert_eq!(todo.status, Status::Removed);
        assert_eq!(todo.completed_at, Some(at));
        assert_eq!(todo.updated_at, at);
    }
}
