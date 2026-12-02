use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::{
    RecordMeta, RecordOwner, RecordRevision, RecordTags, Revision, Status, TagError, Tags, TodoId,
};
use crate::{impl_record_access, impl_record_meta_mutators};

/// One full revision of a todo record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Todo {
    /// Shared identity, revision, title, status, and timestamps.
    #[serde(flatten)]
    meta: RecordMeta<TodoId>,
    /// Free-form details for the todo.
    pub description: String,
    /// Stored owner text. Legacy imports preserve values such as `root`.
    pub owner: Option<String>,
    /// Relative ordering hint within a list.
    pub sort_order: i64,
    /// Evidence recorded when the todo is completed.
    pub verification: Option<String>,
    /// Labels used for filtering and grouping.
    pub tags: Tags,
}

/// In-place constructors and mutators for a todo snapshot.
///
/// The command layer validates transitions and appends a changed snapshot as the
/// next revision with a fresh `updated_at`.
impl Todo {
    /// Creates an open todo at revision 1 with empty optional fields.
    pub fn new(id: TodoId, title: impl Into<String>, created_at: DateTime<Utc>) -> Self {
        Self {
            meta: RecordMeta::new(id, title, Status::Open, created_at),
            description: String::new(),
            owner: None,
            sort_order: 0,
            verification: None,
            tags: Tags::default(),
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

    /// Rebuilds a todo from a stored snapshot.
    ///
    /// Use [`Self::new`] or [`Self::with_description`] for normal construction.
    pub fn from_parts(
        meta: RecordMeta<TodoId>,
        description: impl Into<String>,
        owner: Option<String>,
        sort_order: i64,
        verification: Option<String>,
        tags: Tags,
    ) -> Self {
        Self {
            meta,
            description: description.into(),
            owner,
            sort_order,
            verification,
            tags,
        }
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

    /// Sets the title.
    pub fn set_title(&mut self, title: impl Into<String>) {
        self.meta.set_title(title);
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

    /// Replaces the tags.
    pub fn set_tags(&mut self, tags: Tags) {
        self.tags = tags;
    }

    /// Adds a tag and returns true when it was not already present.
    pub fn add_tag(&mut self, tag: impl Into<String>) -> Result<bool, TagError> {
        self.tags.add(tag)
    }

    /// Removes a tag and returns true when it was present.
    pub fn remove_tag(&mut self, tag: &str) -> bool {
        self.tags.remove(tag)
    }
}

impl_record_access!(Todo, TodoId);
impl_record_meta_mutators!(Todo, TodoId);

impl RecordRevision for Todo {
    fn revision(&self) -> Revision {
        self.meta.revision()
    }
}

impl RecordTags for Todo {
    fn tags(&self) -> &Tags {
        &self.tags
    }
}

impl RecordOwner for Todo {
    fn owner(&self) -> Option<&str> {
        self.owner.as_deref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        RecordInfo, RecordLifecycle, RecordOwner, RecordRevision, RecordTags, RecordTimestamps,
        Revision, Status, TerminalReason, TodoId,
    };
    use chrono::{DateTime, Utc};

    fn open_todo() -> Todo {
        let at = DateTime::<Utc>::from_timestamp(0, 0).expect("unix epoch");
        Todo {
            meta: RecordMeta::from_parts(
                TodoId::new("t1"),
                Revision::FIRST,
                "title",
                Status::Open,
                at,
                at,
                None,
            ),
            description: String::new(),
            owner: None,
            sort_order: 0,
            verification: None,
            tags: Tags::try_from(vec!["backend".to_owned()]).unwrap(),
        }
    }

    #[test]
    fn marking_removed_sets_status_and_completed_time() {
        let mut todo = open_todo();
        let at = DateTime::<Utc>::from_timestamp(5, 0).expect("valid timestamp");
        todo.meta.mark_removed(at);
        assert!(todo.is_removed());
        assert!(!todo.is_live());
        assert_eq!(
            todo.meta.status(),
            &Status::terminal(at, TerminalReason::Removed)
        );
        assert_eq!(todo.meta.terminal_at(), Some(at));
        assert_eq!(todo.meta.updated_at(), at);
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
        assert_eq!(todo.created_at(), todo.meta.created_at());
        assert_eq!(todo.updated_at(), todo.meta.updated_at());
        assert_eq!(todo.started_at(), todo.meta.started_at());
        assert_eq!(todo.terminal_at(), todo.meta.terminal_at());
    }

    #[test]
    fn identity_fields_are_accessible_through_the_trait() {
        let todo = open_todo();
        assert_eq!(todo.id(), &TodoId::new("t1"));
        assert_eq!(todo.title().as_ref(), "title");
        assert_eq!(todo.status(), &Status::Open);
    }

    #[test]
    fn revision_is_accessible_through_the_trait() {
        let todo = open_todo();
        assert_eq!(todo.revision(), Revision::FIRST);
    }

    #[test]
    fn tags_are_accessible_through_the_trait() {
        let todo = open_todo();
        assert_eq!(
            todo.tags().iter().map(String::as_str).collect::<Vec<_>>(),
            ["backend"]
        );
    }

    #[test]
    fn add_and_remove_tag_update_the_set() {
        let at = DateTime::<Utc>::from_timestamp(0, 0).expect("unix epoch");
        let mut todo = Todo::new(TodoId::new("t1"), "title", at);
        assert!(todo.add_tag("ops".to_owned()).unwrap());
        assert!(!todo.add_tag("ops".to_owned()).unwrap());
        assert!(todo.remove_tag("ops"));
        assert!(!todo.remove_tag("ops"));
        assert!(todo.tags().is_empty());
    }

    #[test]
    fn new_creates_an_open_first_revision() {
        let at = DateTime::<Utc>::from_timestamp(0, 0).expect("unix epoch");
        let todo = Todo::new(TodoId::new("t1"), "title", at);
        assert_eq!(todo.meta.status(), &Status::Open);
        assert_eq!(todo.meta.revision(), Revision::FIRST);
        assert_eq!(todo.meta.created_at(), at);
        assert_eq!(todo.meta.updated_at(), at);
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
        let mut todo = Todo::with_description(TodoId::new("t1"), "title", "details", at);
        todo.set_title("new title");
        todo.set_status(Status::Active);
        todo.set_description("updated details");
        todo.set_owner(Some("alice@example.com".to_owned()));
        todo.set_sort_order(5);
        todo.set_verification(Some("tests pass".to_owned()));
        todo.set_tags(Tags::try_from(vec!["ops".to_owned()]).unwrap());

        assert_eq!(todo.meta.title(), "new title");
        assert_eq!(todo.meta.status(), &Status::Active);
        assert_eq!(todo.description(), "updated details");
        assert_eq!(todo.owner(), Some("alice@example.com"));
        assert_eq!(RecordOwner::owner(&todo), Some("alice@example.com"));
        assert_eq!(todo.sort_order(), 5);
        assert_eq!(todo.verification(), Some("tests pass"));
        assert_eq!(
            todo.tags().iter().map(String::as_str).collect::<Vec<_>>(),
            ["ops"]
        );
    }
}
