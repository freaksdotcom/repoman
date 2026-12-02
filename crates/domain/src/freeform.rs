use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    FreeformRecordId, RecordMeta, RecordOwner, RecordRevision, RecordTags, Revision, Status,
    TagError, Tags,
};
use crate::{impl_record_access, impl_record_meta_mutators};

/// One full revision of a free-form record.
///
/// Use this when the typed records do not fit the state being stored. `body` is
/// arbitrary JSON and is not interpreted or validated by the domain layer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FreeformRecord {
    /// Shared identity, revision, title, status, and timestamps.
    #[serde(flatten)]
    meta: RecordMeta<FreeformRecordId>,
    /// Arbitrary JSON body.
    body: Value,
    /// Labels used for filtering and grouping.
    tags: Tags,
    /// Stored owner text, if assigned.
    owner: Option<String>,
}

impl FreeformRecord {
    /// Creates an open free-form record at revision 1 with no tags.
    pub fn new(
        id: FreeformRecordId,
        title: impl Into<String>,
        body: Value,
        created_at: DateTime<Utc>,
    ) -> Self {
        Self {
            meta: RecordMeta::new(id, title, Status::Open, created_at),
            body,
            tags: Tags::default(),
            owner: None,
        }
    }

    /// Rebuilds a free-form record from a stored snapshot.
    ///
    /// Use [`Self::new`] and the mutators for normal construction.
    pub fn from_parts(
        meta: RecordMeta<FreeformRecordId>,
        body: Value,
        tags: Tags,
        owner: Option<String>,
    ) -> Self {
        Self {
            meta,
            body,
            tags,
            owner,
        }
    }

    /// Returns the JSON body.
    pub fn body(&self) -> &Value {
        &self.body
    }

    /// Replaces the JSON body.
    pub fn set_body(&mut self, body: Value) {
        self.body = body;
    }

    /// Sets the title.
    pub fn set_title(&mut self, title: impl Into<String>) {
        self.meta.set_title(title);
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

    /// Returns the stored owner text.
    pub fn owner(&self) -> Option<&str> {
        self.owner.as_deref()
    }

    /// Sets the stored owner text.
    pub fn set_owner(&mut self, owner: Option<String>) {
        self.owner = owner;
    }
}

impl_record_access!(FreeformRecord, FreeformRecordId);
impl_record_meta_mutators!(FreeformRecord, FreeformRecordId);

impl RecordRevision for FreeformRecord {
    fn revision(&self) -> Revision {
        self.meta.revision()
    }
}

impl RecordTags for FreeformRecord {
    fn tags(&self) -> &Tags {
        &self.tags
    }
}

impl RecordOwner for FreeformRecord {
    fn owner(&self) -> Option<&str> {
        self.owner.as_deref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        RecordInfo, RecordLifecycle, RecordOwner, RecordRevision, RecordTags, RecordTimestamps,
    };
    use chrono::{DateTime, Utc};

    fn at(seconds: i64) -> DateTime<Utc> {
        DateTime::from_timestamp(seconds, 0).expect("valid timestamp")
    }

    fn record() -> FreeformRecord {
        FreeformRecord::new(
            FreeformRecordId::new("f1"),
            "Free form",
            serde_json::json!({"answer": 42}),
            at(0),
        )
    }

    #[test]
    fn new_creates_an_open_first_revision() {
        let record = record();
        assert_eq!(record.meta.status(), &Status::Open);
        assert_eq!(record.meta.revision(), Revision::FIRST);
        assert_eq!(record.body(), &serde_json::json!({"answer": 42}));
        assert!(record.tags().is_empty());
        assert_eq!(record.owner(), None);
    }

    #[test]
    fn trait_accessors_expose_shared_fields() {
        let record = record();
        assert_eq!(record.id(), &FreeformRecordId::new("f1"));
        assert_eq!(record.title().as_ref(), "Free form");
        assert_eq!(record.status(), &Status::Open);
        assert_eq!(record.created_at(), at(0));
        assert_eq!(record.updated_at(), at(0));
        assert_eq!(record.started_at(), None);
        assert_eq!(record.terminal_at(), None);
        assert_eq!(record.revision(), Revision::FIRST);
        assert_eq!(RecordOwner::owner(&record), None);
        assert!(record.is_live());
    }

    #[test]
    fn setters_update_body_status_title_and_tags() {
        let mut record = record();
        record.set_body(serde_json::json!({"answer": 43}));
        record.set_title("Renamed");
        record.set_status(Status::Active);
        record.set_tags(Tags::try_from(vec!["ops".to_owned()]).unwrap());
        record.set_owner(Some("alice@example.com".to_owned()));

        assert_eq!(record.body(), &serde_json::json!({"answer": 43}));
        assert_eq!(record.meta.title(), "Renamed");
        assert_eq!(record.meta.status(), &Status::Active);
        assert_eq!(
            record.tags().iter().map(String::as_str).collect::<Vec<_>>(),
            ["ops"]
        );
        assert_eq!(record.owner(), Some("alice@example.com"));
        assert_eq!(RecordOwner::owner(&record), Some("alice@example.com"));
    }

    #[test]
    fn metadata_serializes_at_the_top_level() {
        let value = serde_json::to_value(record()).unwrap();
        assert_eq!(value["id"], "f1");
        assert_eq!(value["revision"], 1);
        assert_eq!(value["title"], "Free form");
        assert_eq!(value["status"], "open");
        assert_eq!(value["body"]["answer"], 42);
        assert!(value.get("meta").is_none());
    }
}
