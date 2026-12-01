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
    /// Shared identity, title, status, and timestamps.
    #[serde(flatten)]
    pub meta: RecordMeta<StepId>,
    /// Detailed instructions for the step.
    pub description: String,
    /// Evidence recorded when the step is completed.
    pub verification: Option<String>,
}

impl_record_access!(PlanStep, StepId);

/// One full revision of a plan record, including its complete ordered step list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plan {
    /// Shared identity, title, status, and timestamps.
    #[serde(flatten)]
    pub meta: RecordMeta<PlanId>,
    /// Per-record snapshot revision.
    pub revision: Revision,
    /// Outcome the plan is meant to achieve.
    pub description: String,
    /// Whether steps are curated explicitly or adjusted dynamically.
    pub mode: PlanMode,
    /// Stored owner text. New writes normalize through actor identity, but
    /// legacy imports preserve values such as `root` that are not `user@host`.
    pub owner: Option<String>,
    /// Ordered steps. The vector order is the plan order.
    pub steps: Vec<PlanStep>,
    /// Labels used for filtering and grouping.
    pub tags: Vec<String>,
    /// Reason the plan is blocked.
    pub blocking_reason: Option<String>,
    /// Reason the plan was cancelled.
    pub cancellation_reason: Option<String>,
    /// Evidence recorded when the plan is completed.
    pub verification: Option<String>,
}

impl Plan {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::RecordInfo;
    use chrono::{DateTime, Utc};

    #[test]
    fn plan_step_carries_description_and_meta() {
        let at = DateTime::<Utc>::from_timestamp(0, 0).expect("unix epoch");
        let step = PlanStep {
            meta: RecordMeta {
                id: StepId::new("s1"),
                title: "Short title".to_owned(),
                status: Status::Open,
                created_at: at,
                updated_at: at,
                started_at: None,
                completed_at: None,
            },
            description: "Detailed instructions.".to_owned(),
            verification: None,
        };
        assert_eq!(step.description, "Detailed instructions.");
        assert_eq!(step.title(), "Short title");
    }
}
