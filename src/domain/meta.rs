use std::borrow::Cow;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::domain::{Revision, Status};

/// Common metadata shared by todos, context topics, plans, and plan steps.
///
/// `id` is the record-specific identifier. Owning records flatten this struct
/// into their serialized form, so `id`, `title`, `status`, and the timestamps
/// sit beside the record-specific fields.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordMeta<Id> {
    /// Record identifier, stored in the domain-specific key column.
    pub id: Id,
    /// Human-readable record title.
    pub title: String,
    /// Current lifecycle status.
    pub status: Status,
    /// Set when the record is created and never changed.
    pub created_at: DateTime<Utc>,
    /// Set on every edit, including status changes and removal.
    pub updated_at: DateTime<Utc>,
    /// Set when the record first enters `active`.
    pub started_at: Option<DateTime<Utc>>,
    /// Set when the record reaches a terminal status.
    pub completed_at: Option<DateTime<Utc>>,
}

impl<Id> RecordMeta<Id> {
    /// Creates metadata for a first revision.
    pub fn new(
        id: Id,
        title: impl Into<String>,
        status: Status,
        created_at: DateTime<Utc>,
    ) -> Self {
        Self {
            id,
            title: title.into(),
            status,
            created_at,
            updated_at: created_at,
            started_at: None,
            completed_at: None,
        }
    }

    /// Sets the title.
    pub fn set_title(&mut self, title: impl Into<String>) {
        self.title = title.into();
    }

    /// Sets the status without validating the transition.
    ///
    /// The command layer checks [`Status::can_transition_to`] and manages the
    /// lifecycle timestamps.
    pub fn set_status(&mut self, status: Status) {
        self.status = status;
    }

    /// Marks the record as edited at `at`.
    pub fn touch(&mut self, at: DateTime<Utc>) {
        self.updated_at = at;
    }

    /// Sets the start time.
    pub fn set_started_at(&mut self, at: Option<DateTime<Utc>>) {
        self.started_at = at;
    }

    /// Sets the completion time.
    pub fn set_completed_at(&mut self, at: Option<DateTime<Utc>>) {
        self.completed_at = at;
    }

    /// Marks the record removed at `at`.
    ///
    /// Removal is terminal for the record version: it sets the shared status to
    /// `removed`, records `at` as the completed time, and bumps `updated_at`.
    pub fn mark_removed(&mut self, at: DateTime<Utc>) {
        self.status = Status::Removed;
        self.completed_at = Some(at);
        self.updated_at = at;
    }
}

/// Identity and lifecycle fields shared by item records.
pub trait RecordInfo {
    /// Identifier type for this record.
    type Id;

    /// Returns the record identifier.
    fn id(&self) -> &Self::Id;

    /// Returns the record title.
    fn title(&self) -> Cow<'_, str>;

    /// Returns the current status.
    fn status(&self) -> Status;
}

impl<Id> RecordInfo for RecordMeta<Id> {
    type Id = Id;

    fn id(&self) -> &Self::Id {
        &self.id
    }

    fn title(&self) -> Cow<'_, str> {
        Cow::Borrowed(&self.title)
    }

    fn status(&self) -> Status {
        self.status
    }
}

/// Timestamp accessors for item records.
pub trait RecordTimestamps {
    /// When the record was created.
    fn created_at(&self) -> DateTime<Utc>;

    /// When the record was last edited.
    fn updated_at(&self) -> DateTime<Utc>;

    /// When work first started, if it ever did.
    fn started_at(&self) -> Option<DateTime<Utc>>;

    /// When the record reached a terminal status, if it has.
    fn completed_at(&self) -> Option<DateTime<Utc>>;
}

/// Snapshot revision accessor for versioned record types.
pub trait RecordRevision {
    /// Returns the record's snapshot revision.
    fn revision(&self) -> Revision;
}

/// Tag accessor for records that carry tags.
///
/// Plan steps and links do not carry tags and do not implement this trait.
pub trait RecordTags {
    /// Returns the record's tags.
    fn tags(&self) -> &[String];
}

/// Lifecycle predicates shared by item records.
pub trait RecordLifecycle: RecordInfo {
    /// Returns true when the record is not a tombstone.
    fn is_live(&self) -> bool {
        self.status().is_live()
    }

    /// Returns true when the record is a tombstone.
    fn is_removed(&self) -> bool {
        !self.is_live()
    }

    /// Returns true when the record has reached `completed`.
    fn is_completed(&self) -> bool {
        self.status() == Status::Completed
    }
}

impl<T: RecordInfo> RecordLifecycle for T {}

impl<Id> RecordTimestamps for RecordMeta<Id> {
    fn created_at(&self) -> DateTime<Utc> {
        self.created_at
    }

    fn updated_at(&self) -> DateTime<Utc> {
        self.updated_at
    }

    fn started_at(&self) -> Option<DateTime<Utc>> {
        self.started_at
    }

    fn completed_at(&self) -> Option<DateTime<Utc>> {
        self.completed_at
    }
}

macro_rules! impl_record_access {
    ($ty:ty, $id:ty) => {
        impl $crate::domain::RecordInfo for $ty {
            type Id = $id;

            fn id(&self) -> &Self::Id {
                &self.meta.id
            }

            fn title(&self) -> ::std::borrow::Cow<'_, str> {
                ::std::borrow::Cow::Borrowed(&self.meta.title)
            }

            fn status(&self) -> $crate::domain::Status {
                self.meta.status
            }
        }

        impl $crate::domain::RecordTimestamps for $ty {
            fn created_at(&self) -> ::chrono::DateTime<::chrono::Utc> {
                self.meta.created_at
            }

            fn updated_at(&self) -> ::chrono::DateTime<::chrono::Utc> {
                self.meta.updated_at
            }

            fn started_at(&self) -> Option<::chrono::DateTime<::chrono::Utc>> {
                self.meta.started_at
            }

            fn completed_at(&self) -> Option<::chrono::DateTime<::chrono::Utc>> {
                self.meta.completed_at
            }
        }
    };
}

pub(crate) use impl_record_access;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metadata_exposes_identity_and_timestamps_through_traits() {
        let at = DateTime::<Utc>::from_timestamp(0, 0).expect("unix epoch");
        let meta = RecordMeta::new("id", "title", Status::Open, at);
        assert_eq!(*meta.id(), "id");
        assert_eq!(meta.title().as_ref(), "title");
        assert_eq!(meta.status(), Status::Open);
        assert!(meta.is_live());
        assert_eq!(meta.created_at(), at);
        assert_eq!(meta.updated_at(), at);
        assert_eq!(meta.started_at(), None);
        assert_eq!(meta.completed_at(), None);
    }

    #[test]
    fn setters_update_metadata() {
        let at = DateTime::<Utc>::from_timestamp(0, 0).expect("unix epoch");
        let later = DateTime::<Utc>::from_timestamp(5, 0).expect("valid timestamp");
        let mut meta = RecordMeta::new("id", "title", Status::Open, at);
        meta.set_title("new title");
        meta.set_status(Status::Active);
        meta.touch(later);
        meta.set_started_at(Some(later));
        meta.set_completed_at(Some(later));

        assert_eq!(meta.title().as_ref(), "new title");
        assert_eq!(meta.status(), Status::Active);
        assert_eq!(meta.updated_at(), later);
        assert_eq!(meta.started_at(), Some(later));
        assert_eq!(meta.completed_at(), Some(later));
    }

    #[test]
    fn mark_removed_sets_terminal_metadata() {
        let at = DateTime::<Utc>::from_timestamp(0, 0).expect("unix epoch");
        let later = DateTime::<Utc>::from_timestamp(5, 0).expect("valid timestamp");
        let mut meta = RecordMeta::new("id", "title", Status::Open, at);
        meta.mark_removed(later);

        assert_eq!(meta.status(), Status::Removed);
        assert_eq!(meta.completed_at(), Some(later));
        assert_eq!(meta.updated_at(), later);
    }
}
