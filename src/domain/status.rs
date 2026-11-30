use serde::{Deserialize, Serialize};

/// Lifecycle status for a todo.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TodoStatus {
    Open,
    InProgress,
    Blocked,
    Waiting,
    Deferred,
    Done,
    Removed,
}

impl TodoStatus {
    /// Returns true for statuses that are not tombstones.
    pub const fn is_live(self) -> bool {
        !matches!(self, Self::Removed)
    }

    /// Returns whether the command layer permits `next`.
    ///
    /// Restoring a removed todo is valid only back to the status it had before
    /// removal. That comparison belongs to the restore command, which supplies
    /// the prior status; this matrix accepts any live target from `Removed`.
    pub const fn can_transition_to(self, next: Self) -> bool {
        match self {
            Self::Open => matches!(
                next,
                Self::InProgress | Self::Blocked | Self::Waiting | Self::Deferred | Self::Removed
            ),
            Self::InProgress => matches!(
                next,
                Self::Open
                    | Self::Blocked
                    | Self::Waiting
                    | Self::Deferred
                    | Self::Done
                    | Self::Removed
            ),
            Self::Blocked => matches!(
                next,
                Self::Open | Self::InProgress | Self::Waiting | Self::Deferred | Self::Removed
            ),
            Self::Waiting => matches!(
                next,
                Self::Open | Self::InProgress | Self::Blocked | Self::Deferred | Self::Removed
            ),
            Self::Deferred => matches!(
                next,
                Self::Open | Self::InProgress | Self::Blocked | Self::Waiting | Self::Removed
            ),
            Self::Done => matches!(next, Self::Open | Self::Removed),
            Self::Removed => matches!(
                next,
                Self::Open
                    | Self::InProgress
                    | Self::Blocked
                    | Self::Waiting
                    | Self::Deferred
                    | Self::Done
            ),
        }
    }
}

/// Lifecycle status for a plan.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanStatus {
    Draft,
    Active,
    Blocked,
    Completed,
    Cancelled,
    Removed,
}

impl PlanStatus {
    /// Returns true for completed and cancelled plans.
    ///
    /// Both statuses are terminal and cannot return to active. Removal and
    /// restore are still allowed through [`PlanStatus::can_transition_to`].
    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Cancelled)
    }

    /// Returns whether the command layer permits `next`.
    ///
    /// Restoring a removed plan reapplies the prior live status. This matrix
    /// accepts any live target from `Removed`; the restore command checks that
    /// the target matches the snapshot before removal.
    pub const fn can_transition_to(self, next: Self) -> bool {
        match self {
            Self::Draft => matches!(next, Self::Active | Self::Cancelled | Self::Removed),
            Self::Active => matches!(
                next,
                Self::Blocked | Self::Completed | Self::Cancelled | Self::Removed
            ),
            Self::Blocked => matches!(
                next,
                Self::Active | Self::Completed | Self::Cancelled | Self::Removed
            ),
            Self::Completed | Self::Cancelled => matches!(next, Self::Removed),
            Self::Removed => matches!(
                next,
                Self::Draft | Self::Active | Self::Blocked | Self::Completed | Self::Cancelled
            ),
        }
    }
}

/// Lifecycle status for one plan step.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepStatus {
    Pending,
    InProgress,
    Blocked,
    Done,
    Skipped,
}

impl StepStatus {
    /// Returns true for done and skipped steps.
    pub const fn is_complete(self) -> bool {
        matches!(self, Self::Done | Self::Skipped)
    }

    /// Returns whether the command layer permits `next`.
    pub const fn can_transition_to(self, next: Self) -> bool {
        match self {
            Self::Pending => matches!(next, Self::InProgress | Self::Blocked | Self::Skipped),
            Self::InProgress => matches!(
                next,
                Self::Pending | Self::Blocked | Self::Done | Self::Skipped
            ),
            Self::Blocked => matches!(
                next,
                Self::Pending | Self::InProgress | Self::Done | Self::Skipped
            ),
            Self::Done => matches!(next, Self::InProgress),
            Self::Skipped => matches!(next, Self::Pending | Self::InProgress),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn todo_transitions_follow_the_matrix() {
        assert!(TodoStatus::Open.can_transition_to(TodoStatus::InProgress));
        assert!(TodoStatus::InProgress.can_transition_to(TodoStatus::Done));
        assert!(!TodoStatus::Open.can_transition_to(TodoStatus::Done));
        assert!(!TodoStatus::Done.can_transition_to(TodoStatus::InProgress));
        assert!(TodoStatus::Open.can_transition_to(TodoStatus::Removed));
        assert!(TodoStatus::Removed.can_transition_to(TodoStatus::Open));
        assert!(!TodoStatus::Removed.can_transition_to(TodoStatus::Removed));
    }

    #[test]
    fn plan_transitions_follow_the_matrix() {
        assert!(PlanStatus::Draft.can_transition_to(PlanStatus::Active));
        assert!(PlanStatus::Active.can_transition_to(PlanStatus::Completed));
        assert!(PlanStatus::Completed.can_transition_to(PlanStatus::Removed));
        assert!(!PlanStatus::Draft.can_transition_to(PlanStatus::Completed));
        assert!(!PlanStatus::Completed.can_transition_to(PlanStatus::Active));
        assert!(!PlanStatus::Cancelled.can_transition_to(PlanStatus::Active));
    }

    #[test]
    fn step_transitions_follow_the_matrix() {
        assert!(StepStatus::Pending.can_transition_to(StepStatus::InProgress));
        assert!(StepStatus::InProgress.can_transition_to(StepStatus::Done));
        assert!(StepStatus::Done.can_transition_to(StepStatus::InProgress));
        assert!(!StepStatus::Pending.can_transition_to(StepStatus::Done));
        assert!(!StepStatus::Done.can_transition_to(StepStatus::Pending));
        assert!(StepStatus::Skipped.can_transition_to(StepStatus::InProgress));
    }

    #[test]
    fn statuses_serialize_snake_case() {
        assert_eq!(
            serde_json::to_string(&TodoStatus::InProgress).unwrap(),
            "\"in_progress\""
        );
        assert_eq!(
            serde_json::to_string(&PlanStatus::Draft).unwrap(),
            "\"draft\""
        );
        assert_eq!(
            serde_json::to_string(&StepStatus::Skipped).unwrap(),
            "\"skipped\""
        );
    }
}
