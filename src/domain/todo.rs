use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::domain::impl_record_access;
use crate::domain::{RecordMeta, RecordRevision, RecordTags, Revision, Status, TodoId};

/// One full revision of a todo record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Todo {
    /// Shared identity, title, status, and timestamps.
    #[serde(flatten)]
    pub meta: RecordMeta<TodoId>,
    /// Per-record snapshot revision.
    pub revision: Revision,
    /// Free-form details for the todo.
    pub description: String,
    /// Stored owner text. New writes normalize through actor identity, but
    /// legacy imports preserve values such as `root` that are not `user@host`.
    pub owner: Option<String>,
    /// Relative ordering hint within a list.
    pub sort_order: i64,
    /// Evidence recorded when the todo is completed.
    pub verification: Option<String>,
    /// Reason the todo is blocked.
    pub blocking_reason: Option<String>,
    /// Scheduled time for a blocked or deferred review.
    pub review_after: Option<DateTime<Utc>>,
    /// Labels used for filtering and grouping.
    pub tags: Vec<String>,
}

/// In-place constructors and mutators for a todo snapshot.
///
/// The command layer validates transitions and appends a changed snapshot as the
/// next revision with a fresh `updated_at`.
impl Todo {
    /// Creates an open todo at revision 1 with empty optional fields.
    pub fn new(id: TodoId, title: impl Into<String>, created_at: DateTime<Utc>) -> Self {
        Self {
            meta: RecordMeta {
                id,
                title: title.into(),
                status: Status::Open,
                created_at,
                updated_at: created_at,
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
            tags: Vec::new(),
        }
    }

    /// Creates an open todo with a description.
    pub fn with_description(
        id: TodoId,
        title: impl Into<String>,
        description: impl Into<String>,
        created_at: DateTime<Utc>,
    ) -> Self {
        let mut todo = Self::new(id, title, created_at);
        todo.set_description(description);
        todo
    }

    /// Returns the free-form todo details.
    pub fn description(&self) -> &str {
        &self.description
    }

    /// Returns the stored owner text.
    pub fn owner(&self) -> Option<&str> {
        self.owner.as_deref()
    }

    /// Returns the relative ordering hint.
    pub fn sort_order(&self) -> i64 {
        self.sort_order
    }

    /// Returns the completion evidence.
    pub fn verification(&self) -> Option<&str> {
        self.verification.as_deref()
    }

    /// Returns the blocking reason.
    pub fn blocking_reason(&self) -> Option<&str> {
        self.blocking_reason.as_deref()
    }

    /// Returns the scheduled review time.
    pub fn review_after(&self) -> Option<DateTime<Utc>> {
        self.review_after
    }

    /// Sets the title.
    pub fn set_title(&mut self, title: impl Into<String>) {
        self.meta.title = title.into();
    }

    /// Sets the status without validating the transition.
    ///
    /// The command layer checks [`Status::can_transition_to`] and updates the
    /// lifecycle timestamps.
    pub fn set_status(&mut self, status: Status) {
        self.meta.status = status;
    }

    /// Sets the free-form details.
    pub fn set_description(&mut self, description: impl Into<String>) {
        self.description = description.into();
    }

    /// Sets the stored owner text.
    pub fn set_owner(&mut self, owner: Option<String>) {
        self.owner = owner;
    }

    /// Sets the relative ordering hint.
    pub fn set_sort_order(&mut self, sort_order: i64) {
        self.sort_order = sort_order;
    }

    /// Sets the completion evidence.
    pub fn set_verification(&mut self, verification: Option<String>) {
        self.verification = verification;
    }

    /// Sets the blocking reason.
    pub fn set_blocking_reason(&mut self, blocking_reason: Option<String>) {
        self.blocking_reason = blocking_reason;
    }

    /// Sets the scheduled review time.
    pub fn set_review_after(&mut self, review_after: Option<DateTime<Utc>>) {
        self.review_after = review_after;
    }

    /// Replaces the tags.
    pub fn set_tags(&mut self, tags: Vec<String>) {
        self.tags = tags;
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
        RecordInfo, RecordLifecycle, RecordRevision, RecordTags, RecordTimestamps, Revision,
        Status, TodoId,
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
    fn marking_removed_sets_status_and_completed_time() {
        let mut todo = open_todo();
        let at = DateTime::<Utc>::from_timestamp(5, 0).expect("valid timestamp");
        todo.meta.mark_removed(at);
        assert!(todo.is_removed());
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

    #[test]
    fn new_creates_an_open_first_revision() {
        let at = DateTime::<Utc>::from_timestamp(0, 0).expect("unix epoch");
        let todo = Todo::new(TodoId::new("t1"), "title", at);
        assert_eq!(todo.meta.status, Status::Open);
        assert_eq!(todo.revision, Revision::FIRST);
        assert_eq!(todo.meta.created_at, at);
        assert_eq!(todo.meta.updated_at, at);
        assert_eq!(todo.description(), "");
        assert_eq!(todo.owner(), None);
        assert_eq!(todo.sort_order(), 0);
        assert!(todo.tags().is_empty());
    }

    #[test]
    fn with_description_sets_description() {
        let at = DateTime::<Utc>::from_timestamp(0, 0).expect("unix epoch");
        let todo = Todo::with_description(TodoId::new("t1"), "title", "details", at);
        assert_eq!(todo.description(), "details");
    }

    #[test]
    fn setters_update_todo_fields() {
        let at = DateTime::<Utc>::from_timestamp(0, 0).expect("unix epoch");
        let review = DateTime::<Utc>::from_timestamp(10, 0).expect("valid timestamp");
        let mut todo = Todo::with_description(TodoId::new("t1"), "title", "details", at);
        todo.set_title("new title");
        todo.set_status(Status::Active);
        todo.set_description("updated details");
        todo.set_owner(Some("alice@example.com".to_owned()));
        todo.set_sort_order(5);
        todo.set_verification(Some("tests pass".to_owned()));
        todo.set_blocking_reason(Some("waiting on review".to_owned()));
        todo.set_review_after(Some(review));
        todo.set_tags(vec!["ops".to_owned()]);

        assert_eq!(todo.meta.title, "new title");
        assert_eq!(todo.meta.status, Status::Active);
        assert_eq!(todo.description(), "updated details");
        assert_eq!(todo.owner(), Some("alice@example.com"));
        assert_eq!(todo.sort_order(), 5);
        assert_eq!(todo.verification(), Some("tests pass"));
        assert_eq!(todo.blocking_reason(), Some("waiting on review"));
        assert_eq!(todo.review_after(), Some(review));
        assert_eq!(todo.tags(), ["ops"]);
    }
}
