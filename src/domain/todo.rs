use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::domain::impl_record_access;
use crate::domain::{RecordMeta, RecordRevision, RecordTags, Revision, Status, TodoId};

/// One full revision of a todo record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Todo {
    #[serde(flatten)]
    pub meta: RecordMeta<TodoId>,
    pub revision: Revision,
    pub description: String,
    /// Stored owner text. New writes normalize through actor identity, but
    /// legacy imports preserve values such as `root` that are not `user@host`.
    pub owner: Option<String>,
    pub sort_order: i64,
    pub verification: Option<String>,
    pub blocking_reason: Option<String>,
    pub review_after: Option<DateTime<Utc>>,
    pub tags: Vec<String>,
}

impl Todo {
    /// Returns true when this snapshot is a deletion tombstone.
    pub fn is_deleted(&self) -> bool {
        self.meta.status == Status::Removed
    }

    /// Returns true when this snapshot is not a deletion tombstone.
    pub fn is_live(&self) -> bool {
        self.meta.is_live()
    }

    /// Marks this snapshot deleted at `at`.
    ///
    /// Deletion is terminal for the record version: it sets the status to
    /// `removed`, records `at` as the completed time, and bumps `updated_at`.
    /// Callers append the marked snapshot as the next revision.
    pub fn mark_deleted(&mut self, at: DateTime<Utc>) {
        self.meta.mark_removed(at);
    }
}

impl_record_access!(Todo, TodoId);

impl RecordRevision for Todo {
    fn revision(&self) -> Revision {
        self.revision
    }
}

impl RecordTags for Todo {
    fn tags(&self) -> &[String] {
        &self.tags
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{
        RecordInfo, RecordRevision, RecordTags, RecordTimestamps, Revision, TodoId,
    };
    use chrono::{DateTime, Utc};

    fn open_todo() -> Todo {
        let at = DateTime::<Utc>::from_timestamp(0, 0).expect("unix epoch");
        Todo {
            meta: RecordMeta {
                id: TodoId::new("t1"),
                title: "title".to_owned(),
                status: Status::Open,
                created_at: at,
                updated_at: at,
                started_at: None,
                completed_at: None,
            },
            revision: Revision::FIRST,
            description: String::new(),
            owner: None,
            sort_order: 0,
            verification: None,
            blocking_reason: None,
            review_after: None,
            tags: vec!["backend".to_owned()],
        }
    }

    #[test]
    fn deleting_sets_status_and_completed_time() {
        let mut todo = open_todo();
        let at = DateTime::<Utc>::from_timestamp(5, 0).expect("valid timestamp");
        todo.mark_deleted(at);
        assert!(todo.is_deleted());
        assert!(!todo.is_live());
        assert_eq!(todo.meta.status, Status::Removed);
        assert_eq!(todo.meta.completed_at, Some(at));
        assert_eq!(todo.meta.updated_at, at);
    }

    #[test]
    fn common_metadata_serializes_at_the_top_level() {
        let value = serde_json::to_value(open_todo()).unwrap();
        assert_eq!(value["id"], "t1");
        assert_eq!(value["title"], "title");
        assert_eq!(value["status"], "open");
        assert!(value.get("meta").is_none());
    }

    #[test]
    fn timestamps_are_accessible_through_the_trait() {
        let todo = open_todo();
        assert_eq!(todo.created_at(), todo.meta.created_at);
        assert_eq!(todo.updated_at(), todo.meta.updated_at);
        assert_eq!(todo.started_at(), todo.meta.started_at);
        assert_eq!(todo.completed_at(), todo.meta.completed_at);
    }

    #[test]
    fn identity_fields_are_accessible_through_the_trait() {
        let todo = open_todo();
        assert_eq!(todo.id(), &TodoId::new("t1"));
        assert_eq!(todo.title().as_ref(), "title");
        assert_eq!(todo.status(), Status::Open);
    }

    #[test]
    fn revision_is_accessible_through_the_trait() {
        let todo = open_todo();
        assert_eq!(todo.revision(), Revision::FIRST);
    }

    #[test]
    fn tags_are_accessible_through_the_trait() {
        let todo = open_todo();
        assert_eq!(todo.tags(), ["backend"]);
    }
}
