use std::fmt;

use serde::{Deserialize, Serialize};

/// Unified lifecycle status for todos, plans, and plan steps.
///
/// All record types share this status set and the transition matrix in
/// [`Status::can_transition_to`]. Waiting and deferred todos are represented as
/// `Blocked`, and skipped steps as `Removed`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Draft,
    Open,
    Active,
    Blocked,
    Completed,
    Cancelled,
    Removed,
}

impl Status {
    /// Returns the stored text form.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Draft => "draft",
            Self::Open => "open",
            Self::Active => "active",
            Self::Blocked => "blocked",
            Self::Completed => "completed",
            Self::Cancelled => "cancelled",
            Self::Removed => "removed",
        }
    }

    /// Parses a stored text form.
    pub fn from_text(value: &str) -> Option<Self> {
        match value {
            "draft" => Some(Self::Draft),
            "open" => Some(Self::Open),
            "active" => Some(Self::Active),
            "blocked" => Some(Self::Blocked),
            "completed" => Some(Self::Completed),
            "cancelled" => Some(Self::Cancelled),
            "removed" => Some(Self::Removed),
            _ => None,
        }
    }

    /// Returns true for statuses that are not tombstones.
    pub const fn is_live(self) -> bool {
        !matches!(self, Self::Removed)
    }

    /// Returns whether the shared state machine permits `next`.
    ///
    /// The matrix is identical for todos, plans, and plan steps. Reopening a
    /// completed or cancelled record returns it to `open` or `active`.
    /// Restoring a removed record reapplies its prior status, which the restore
    /// command checks; this matrix accepts any live target from `Removed`.
    pub const fn can_transition_to(self, next: Self) -> bool {
        match self {
            Self::Draft => matches!(
                next,
                Self::Open | Self::Active | Self::Cancelled | Self::Removed
            ),
            Self::Open => matches!(
                next,
                Self::Active | Self::Blocked | Self::Cancelled | Self::Removed
            ),
            Self::Active => matches!(
                next,
                Self::Open | Self::Blocked | Self::Completed | Self::Cancelled | Self::Removed
            ),
            Self::Blocked => matches!(
                next,
                Self::Open | Self::Active | Self::Completed | Self::Cancelled | Self::Removed
            ),
            Self::Completed => matches!(next, Self::Open | Self::Active | Self::Removed),
            Self::Cancelled => matches!(next, Self::Open | Self::Active | Self::Removed),
            Self::Removed => matches!(
                next,
                Self::Draft
                    | Self::Open
                    | Self::Active
                    | Self::Blocked
                    | Self::Completed
                    | Self::Cancelled
            ),
        }
    }
}

impl fmt::Display for Status {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn statuses_serialize_snake_case() {
        assert_eq!(
            serde_json::to_string(&Status::Active).unwrap(),
            "\"active\""
        );
        assert_eq!(
            serde_json::to_string(&Status::Cancelled).unwrap(),
            "\"cancelled\""
        );
        assert_eq!(
            serde_json::to_string(&Status::Removed).unwrap(),
            "\"removed\""
        );
    }

    #[test]
    fn statuses_round_trip_text() {
        for status in [
            Status::Draft,
            Status::Open,
            Status::Active,
            Status::Blocked,
            Status::Completed,
            Status::Cancelled,
            Status::Removed,
        ] {
            assert_eq!(Status::from_text(status.as_str()), Some(status));
        }
    }

    #[test]
    fn transitions_follow_the_shared_matrix() {
        assert!(Status::Draft.can_transition_to(Status::Open));
        assert!(Status::Open.can_transition_to(Status::Active));
        assert!(Status::Active.can_transition_to(Status::Blocked));
        assert!(Status::Active.can_transition_to(Status::Completed));
        assert!(Status::Blocked.can_transition_to(Status::Completed));
        assert!(Status::Completed.can_transition_to(Status::Active));
        assert!(Status::Cancelled.can_transition_to(Status::Open));
        assert!(Status::Removed.can_transition_to(Status::Draft));
        assert!(!Status::Open.can_transition_to(Status::Completed));
        assert!(!Status::Completed.can_transition_to(Status::Completed));
        assert!(!Status::Removed.can_transition_to(Status::Removed));
    }
}
