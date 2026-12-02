use std::borrow::Cow;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::{Revision, Status, Tags, TerminalReason, TerminalState};

/// Common metadata shared by todos, context topics, plans, plan steps, links, and
/// free-form records.
///
/// `id` is the record-specific identifier. Owning records flatten this struct
/// into their serialized form, so `id`, `revision`, `title`, `status`, and the
/// timestamps sit beside the record-specific fields. Fields are private so
/// lifecycle and title invariants stay behind the accessors and mutators.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordMeta<Id> {
    /// Record identifier, stored in the domain-specific key column.
    id: Id,
    /// Snapshot revision. Every record starts at revision 1.
    revision: Revision,
    /// Human-readable record title.
    title: String,
    /// Current lifecycle status. Terminal status carries the terminal state.
    status: Status,
    /// Set when the record is created and never changed.
    created_at: DateTime<Utc>,
    /// Set on every edit, including status changes and removal.
    updated_at: DateTime<Utc>,
    /// Set when the record first enters `active`.
    started_at: Option<DateTime<Utc>>,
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
            revision: Revision::FIRST,
            title: title.into(),
            status,
            created_at,
            updated_at: created_at,
            started_at: None,
        }
    }

    /// Rebuilds metadata from a stored snapshot.
    ///
    /// Use [`Self::new`] and the mutators for normal construction. This
    /// constructor exists for store hydration and import, where every field is
    /// already known.
    pub fn from_parts(
        id: Id,
        revision: Revision,
        title: impl Into<String>,
        status: Status,
        created_at: DateTime<Utc>,
        updated_at: DateTime<Utc>,
        started_at: Option<DateTime<Utc>>,
    ) -> Self {
        Self {
            id,
            revision,
            title: title.into(),
            status,
            created_at,
            updated_at,
            started_at,
        }
    }

    /// Returns the record identifier.
    pub fn id(&self) -> &Id {
        &self.id
    }

    /// Returns the snapshot revision.
    pub fn revision(&self) -> Revision {
        self.revision
    }

    /// Returns the record title.
    pub fn title(&self) -> &str {
        &self.title
    }

    /// Returns the current lifecycle status.
    pub fn status(&self) -> &Status {
        &self.status
    }

    /// Returns when the record was created.
    pub fn created_at(&self) -> DateTime<Utc> {
        self.created_at
    }

    /// Returns when the record was last edited.
    pub fn updated_at(&self) -> DateTime<Utc> {
        self.updated_at
    }

    /// Returns when work first started, if it ever did.
    pub fn started_at(&self) -> Option<DateTime<Utc>> {
        self.started_at
    }

    /// Sets the title.
    ///
    /// This is crate-private because a derived title, such as a link title,
    /// must only change through the owning record's mutators.
    pub(crate) fn set_title(&mut self, title: impl Into<String>) {
        self.title = title.into();
    }

    /// Sets the snapshot revision without checking monotonicity.
    ///
    /// The store supplies the next revision when it appends a snapshot.
    pub fn set_revision(&mut self, revision: Revision) {
        self.revision = revision;
    }

    /// Sets the status without validating the transition.
    ///
    /// The command layer checks [`Status::can_transition_to`] and supplies a
    /// complete [`TerminalState`] when entering a terminal status.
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

    /// Returns the terminal state, if the record is terminal.
    pub fn terminal(&self) -> Option<&TerminalState> {
        self.status.terminal_state()
    }

    /// Returns the single terminal timestamp, if present.
    pub fn terminal_at(&self) -> Option<DateTime<Utc>> {
        self.status.terminal_at()
    }

    /// Enters a terminal status at `at`.
    pub fn mark_terminal(&mut self, reason: TerminalReason, at: DateTime<Utc>) {
        self.status = Status::terminal(at, reason);
        self.updated_at = at;
    }

    /// Marks the record completed at `at`.
    pub fn mark_completed(&mut self, at: DateTime<Utc>) {
        self.mark_terminal(TerminalReason::Completed, at);
    }

    /// Marks the record cancelled at `at`.
    pub fn mark_cancelled(&mut self, at: DateTime<Utc>) {
        self.mark_terminal(TerminalReason::Cancelled, at);
    }

    /// Marks the record removed at `at`.
    pub fn mark_removed(&mut self, at: DateTime<Utc>) {
        self.mark_terminal(TerminalReason::Removed, at);
    }

    /// Marks the record skipped at `at`.
    pub fn mark_skipped(&mut self, at: DateTime<Utc>) {
        self.mark_terminal(TerminalReason::Skipped, at);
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
    fn status(&self) -> &Status;
}

impl<Id> RecordInfo for RecordMeta<Id> {
    type Id = Id;

    fn id(&self) -> &Self::Id {
        self.id()
    }

    fn title(&self) -> Cow<'_, str> {
        Cow::Borrowed(self.title())
    }

    fn status(&self) -> &Status {
        self.status()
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
    fn terminal_at(&self) -> Option<DateTime<Utc>>;
}

/// Snapshot revision accessor for versioned record types.
pub trait RecordRevision {
    /// Returns the record's snapshot revision.
    fn revision(&self) -> Revision;
}

impl<Id> RecordRevision for RecordMeta<Id> {
    fn revision(&self) -> Revision {
        self.revision()
    }
}

/// Tag accessor for records that carry tags.
///
/// Plan steps and links do not carry tags and do not implement this trait.
pub trait RecordTags {
    /// Returns the record's tags.
    fn tags(&self) -> &Tags;
}

/// Owner accessor for records that can be assigned an owner.
///
/// Links, plan steps, and context topics do not carry an owner and do not
/// implement this trait.
pub trait RecordOwner {
    /// Returns the stored owner text, if assigned.
    fn owner(&self) -> Option<&str>;
}

/// Lifecycle predicates shared by item records.
pub trait RecordLifecycle: RecordInfo {
    /// Returns true when the record is not terminal.
    fn is_live(&self) -> bool {
        self.status().is_live()
    }

    /// Returns true when the record is terminal.
    fn is_terminal(&self) -> bool {
        self.status().is_terminal()
    }

    /// Returns true when the record ended by removal or being skipped.
    fn is_removed(&self) -> bool {
        self.status().is_removed()
    }

    /// Returns true when the record ended with completion.
    fn is_completed(&self) -> bool {
        self.status().is_completed()
    }

    /// Returns true when the record ended with cancellation.
    fn is_cancelled(&self) -> bool {
        self.status().is_cancelled()
    }
}

impl<T: RecordInfo> RecordLifecycle for T {}

impl<Id> RecordTimestamps for RecordMeta<Id> {
    fn created_at(&self) -> DateTime<Utc> {
        self.created_at()
    }

    fn updated_at(&self) -> DateTime<Utc> {
        self.updated_at()
    }

    fn started_at(&self) -> Option<DateTime<Utc>> {
        self.started_at()
    }

    fn terminal_at(&self) -> Option<DateTime<Utc>> {
        self.status().terminal_at()
    }
}

macro_rules! impl_record_access {
    ($ty:ty, $id:ty) => {
        impl $crate::RecordInfo for $ty {
            type Id = $id;

            fn id(&self) -> &Self::Id {
                self.meta.id()
            }

            fn title(&self) -> ::std::borrow::Cow<'_, str> {
                ::std::borrow::Cow::Borrowed(self.meta.title())
            }

            fn status(&self) -> &$crate::Status {
                self.meta.status()
            }
        }

        impl $crate::RecordTimestamps for $ty {
            fn created_at(&self) -> ::chrono::DateTime<::chrono::Utc> {
                self.meta.created_at()
            }

            fn updated_at(&self) -> ::chrono::DateTime<::chrono::Utc> {
                self.meta.updated_at()
            }

            fn started_at(&self) -> Option<::chrono::DateTime<::chrono::Utc>> {
                self.meta.started_at()
            }

            fn terminal_at(&self) -> Option<::chrono::DateTime<::chrono::Utc>> {
                self.meta.terminal_at()
            }
        }
    };
}

pub(crate) use impl_record_access;

macro_rules! impl_record_meta_mutators {
    ($ty:ty, $id:ty) => {
        impl_record_meta_mutators!(@common $ty, $id);

        impl $ty {
            /// Sets the snapshot revision.
            pub fn set_revision(&mut self, revision: $crate::Revision) {
                self.meta.set_revision(revision);
            }
        }
    };
    ($ty:ty, $id:ty, keep_revision) => {
        impl_record_meta_mutators!(@common $ty, $id);
    };
    (@common $ty:ty, $id:ty) => {
        impl $ty {
            /// Returns the shared metadata.
            pub fn meta(&self) -> &$crate::RecordMeta<$id> {
                &self.meta
            }

            /// Sets the status without validating the transition.
            pub fn set_status(&mut self, status: $crate::Status) {
                self.meta.set_status(status);
            }

            /// Marks the record as edited at `at`.
            pub fn touch(&mut self, at: ::chrono::DateTime<::chrono::Utc>) {
                self.meta.touch(at);
            }

            /// Sets the start time.
            pub fn set_started_at(&mut self, at: Option<::chrono::DateTime<::chrono::Utc>>) {
                self.meta.set_started_at(at);
            }

            /// Enters a terminal status at `at`.
            pub fn mark_terminal(
                &mut self,
                reason: $crate::TerminalReason,
                at: ::chrono::DateTime<::chrono::Utc>,
            ) {
                self.meta.mark_terminal(reason, at);
            }

            /// Marks the record completed at `at`.
            pub fn mark_completed(&mut self, at: ::chrono::DateTime<::chrono::Utc>) {
                self.meta.mark_completed(at);
            }

            /// Marks the record cancelled at `at`.
            pub fn mark_cancelled(&mut self, at: ::chrono::DateTime<::chrono::Utc>) {
                self.meta.mark_cancelled(at);
            }

            /// Marks the record removed at `at`.
            pub fn mark_removed(&mut self, at: ::chrono::DateTime<::chrono::Utc>) {
                self.meta.mark_removed(at);
            }

            /// Marks the record skipped at `at`.
            pub fn mark_skipped(&mut self, at: ::chrono::DateTime<::chrono::Utc>) {
                self.meta.mark_skipped(at);
            }
        }
    };
}

pub(crate) use impl_record_meta_mutators;

#[cfg(test)]
mod tests {
    use super::*;

    fn at(seconds: i64) -> DateTime<Utc> {
        DateTime::from_timestamp(seconds, 0).expect("valid timestamp")
    }

    #[test]
    fn metadata_exposes_identity_and_timestamps_through_traits() {
        let created = at(0);
        let meta = RecordMeta::new("id", "title", Status::Open, created);
        assert_eq!(*meta.id(), "id");
        assert_eq!(meta.revision(), Revision::FIRST);
        assert_eq!(meta.title(), "title");
        assert_eq!(meta.status(), &Status::Open);
        assert!(meta.is_live());
        assert_eq!(meta.created_at(), created);
        assert_eq!(meta.updated_at(), created);
        assert_eq!(meta.started_at(), None);
        assert_eq!(meta.terminal_at(), None);
    }

    #[test]
    fn from_parts_preserves_stored_snapshot_fields() {
        let created = at(0);
        let updated = at(5);
        let revision = Revision::new(3).expect("valid revision");
        let meta = RecordMeta::from_parts(
            "id",
            revision,
            "title",
            Status::Active,
            created,
            updated,
            Some(created),
        );

        assert_eq!(*meta.id(), "id");
        assert_eq!(meta.revision(), revision);
        assert_eq!(meta.title(), "title");
        assert_eq!(meta.status(), &Status::Active);
        assert_eq!(meta.created_at(), created);
        assert_eq!(meta.updated_at(), updated);
        assert_eq!(meta.started_at(), Some(created));
    }

    #[test]
    fn setters_update_metadata() {
        let created = at(0);
        let later = at(5);
        let mut meta = RecordMeta::new("id", "title", Status::Open, created);
        meta.set_title("new title");
        meta.set_revision(Revision::new(2).expect("valid revision"));
        meta.set_status(Status::Active);
        meta.touch(later);
        meta.set_started_at(Some(later));

        assert_eq!(meta.title(), "new title");
        assert_eq!(meta.revision(), Revision::new(2).expect("valid revision"));
        assert_eq!(meta.status(), &Status::Active);
        assert_eq!(meta.updated_at(), later);
        assert_eq!(meta.started_at(), Some(later));
    }

    #[test]
    fn mark_removed_sets_terminal_state() {
        let created = at(0);
        let later = at(5);
        let mut meta = RecordMeta::new("id", "title", Status::Open, created);
        meta.mark_removed(later);

        assert_eq!(
            meta.status(),
            &Status::terminal(later, TerminalReason::Removed)
        );
        assert!(meta.is_terminal());
        assert!(meta.is_removed());
        assert_eq!(meta.terminal_at(), Some(later));
        assert_eq!(meta.updated_at(), later);
    }
}
