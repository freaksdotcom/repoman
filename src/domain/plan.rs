use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::domain::{PlanId, Revision, Status, StepId};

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
/// Positions are one-based and unique within a plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanStep {
    pub id: StepId,
    pub title: String,
    pub status: Status,
    pub position: u32,
    pub verification: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub started_at: Option<DateTime<Utc>>,
    pub completed_at: Option<DateTime<Utc>>,
}

impl PlanStep {
    /// Returns true when the step is completed.
    pub const fn is_complete(&self) -> bool {
        matches!(self.status, Status::Completed)
    }
}

/// One full revision of a plan record, including its complete ordered step list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plan {
    pub plan_id: PlanId,
    pub revision: Revision,
    pub title: String,
    pub objective: String,
    pub status: Status,
    pub mode: PlanMode,
    /// Stored owner text. New writes normalize through actor identity, but
    /// legacy imports preserve values such as `root` that are not `user@host`.
    pub owner: Option<String>,
    pub steps: Vec<PlanStep>,
    pub retired_step_ids: Vec<StepId>,
    pub tags: Vec<String>,
    pub blocking_reason: Option<String>,
    pub cancellation_reason: Option<String>,
    pub verification: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub started_at: Option<DateTime<Utc>>,
    pub completed_at: Option<DateTime<Utc>>,
    pub cancelled_at: Option<DateTime<Utc>>,
    pub deleted_at: Option<DateTime<Utc>>,
}

impl Plan {
    /// Returns true when this snapshot is not a tombstone.
    pub fn is_live(&self) -> bool {
        self.deleted_at.is_none() && self.status != Status::Removed
    }

    /// Returns true when every non-removed step is completed.
    ///
    /// Completing a plan requires this to hold.
    pub fn can_complete(&self) -> bool {
        self.steps
            .iter()
            .filter(|step| step.status != Status::Removed)
            .all(|step| step.status == Status::Completed)
    }
}
