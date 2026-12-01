use serde::{Deserialize, Serialize};

use crate::domain::impl_record_access;
use crate::domain::{PlanId, RecordMeta, RecordRevision, RecordTags, Revision, Status, StepId};

/// How a plan's steps are managed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanMode {
    /// Steps are curated directly by a writer.
    Explicit,
    /// Steps are produced or adjusted dynamically during execution.
    Dynamic,
}

impl PlanMode {
    /// Returns the stored text form.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Explicit => "explicit",
            Self::Dynamic => "dynamic",
        }
    }
}

/// One step inside a plan snapshot.
///
/// Steps share the plan's revision history and are not independently versioned.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanStep {
    #[serde(flatten)]
    pub meta: RecordMeta<StepId>,
    pub verification: Option<String>,
}

impl PlanStep {
    /// Returns true when the step is completed.
    pub const fn is_complete(&self) -> bool {
        matches!(self.meta.status, Status::Completed)
    }
}

impl_record_access!(PlanStep, StepId);

/// One full revision of a plan record, including its complete ordered step list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plan {
    #[serde(flatten)]
    pub meta: RecordMeta<PlanId>,
    pub revision: Revision,
    pub objective: String,
    pub mode: PlanMode,
    /// Stored owner text. New writes normalize through actor identity, but
    /// legacy imports preserve values such as `root` that are not `user@host`.
    pub owner: Option<String>,
    pub steps: Vec<PlanStep>,
    pub tags: Vec<String>,
    pub blocking_reason: Option<String>,
    pub cancellation_reason: Option<String>,
    pub verification: Option<String>,
}

impl Plan {
    /// Returns true when this snapshot is not a tombstone.
    pub fn is_live(&self) -> bool {
        self.meta.is_live()
    }

    /// Returns true when every non-removed step is completed.
    ///
    /// Completing a plan requires this to hold.
    pub fn can_complete(&self) -> bool {
        self.steps
            .iter()
            .filter(|step| step.meta.status != Status::Removed)
            .all(|step| step.meta.status == Status::Completed)
    }
}

impl_record_access!(Plan, PlanId);

impl RecordRevision for Plan {
    fn revision(&self) -> Revision {
        self.revision
    }
}

impl RecordTags for Plan {
    fn tags(&self) -> &[String] {
        &self.tags
    }
}
