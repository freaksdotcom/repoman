use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::domain::Status;

/// Common metadata shared by todos, context topics, plans, and plan steps.
///
/// `id` is the record-specific identifier. Owning records flatten this struct
/// into their serialized form, so `id`, `title`, `status`, and the timestamps
/// sit beside the record-specific fields.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordMeta<Id> {
    pub id: Id,
    pub title: String,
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
    /// Returns true when the record is not a tombstone.
    pub fn is_live(&self) -> bool {
        self.status.is_live()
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
