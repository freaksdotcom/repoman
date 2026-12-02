use std::fmt;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::RecordRef;

/// Reason a record entered the terminal state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TerminalReason {
    Completed,
    Cancelled,
    Removed,
    Skipped,
}

impl TerminalReason {
    /// Returns the stored text form.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::Cancelled => "cancelled",
            Self::Removed => "removed",
            Self::Skipped => "skipped",
        }
    }

    /// Parses a stored text form.
    pub fn from_text(value: &str) -> Option<Self> {
        match value {
            "completed" => Some(Self::Completed),
            "cancelled" => Some(Self::Cancelled),
            "removed" => Some(Self::Removed),
            "skipped" => Some(Self::Skipped),
            _ => None,
        }
    }

    /// Returns true when this reason represents removal from active lists.
    pub const fn is_removed(self) -> bool {
        matches!(self, Self::Removed | Self::Skipped)
    }
}

impl fmt::Display for TerminalReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Timestamp and reason for a terminal record.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TerminalState {
    pub at: DateTime<Utc>,
    pub reason: TerminalReason,
}

/// Why a record is blocked.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlockReason {
    /// Free-form reason text.
    Text(String),
    /// A record that blocks this record, with an optional note.
    Record {
        target: RecordRef,
        note: Option<String>,
    },
}

/// Blocked-state details.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct BlockedState {
    pub reason: Option<BlockReason>,
    pub review_after: Option<DateTime<Utc>>,
}

impl BlockedState {
    /// Creates a blocked state with no reason or review time.
    pub const fn new() -> Self {
        Self {
            reason: None,
            review_after: None,
        }
    }
}

impl Default for BlockedState {
    fn default() -> Self {
        Self::new()
    }
}

impl TerminalState {
    /// Creates a terminal state.
    pub const fn new(at: DateTime<Utc>, reason: TerminalReason) -> Self {
        Self { at, reason }
    }
}

/// Unified lifecycle status for every record type.
///
/// Live statuses describe workflow. A terminal status carries the single
/// terminal timestamp and the reason the record left the workflow.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Draft,
    Open,
    Active,
    Blocked(BlockedState),
    Terminal(TerminalState),
}

impl Status {
    /// Creates a terminal status.
    pub const fn terminal(at: DateTime<Utc>, reason: TerminalReason) -> Self {
        Self::Terminal(TerminalState::new(at, reason))
    }

    /// Returns the stored status label.
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Draft => "draft",
            Self::Open => "open",
            Self::Active => "active",
            Self::Blocked(_) => "blocked",
            Self::Terminal(_) => "terminal",
        }
    }

    /// Parses a live status label. Terminal state requires a timestamp and
    /// reason, so it cannot be parsed from text alone.
    pub fn from_text(value: &str) -> Option<Self> {
        match value {
            "draft" => Some(Self::Draft),
            "open" => Some(Self::Open),
            "active" => Some(Self::Active),
            "blocked" => None,
            _ => None,
        }
    }

    /// Returns true for statuses that are not terminal.
    pub const fn is_live(&self) -> bool {
        !matches!(self, Self::Terminal(_))
    }

    /// Returns true when the record is terminal.
    pub const fn is_terminal(&self) -> bool {
        matches!(self, Self::Terminal(_))
    }

    /// Returns the terminal state, if present.
    pub const fn terminal_state(&self) -> Option<&TerminalState> {
        match self {
            Self::Terminal(state) => Some(state),
            _ => None,
        }
    }

    /// Returns the terminal timestamp, if present.
    pub fn terminal_at(&self) -> Option<DateTime<Utc>> {
        self.terminal_state().map(|state| state.at)
    }

    /// Returns the terminal reason, if present.
    pub fn terminal_reason(&self) -> Option<TerminalReason> {
        self.terminal_state().map(|state| state.reason)
    }

    /// Returns the blocked state, if present.
    pub const fn blocked_state(&self) -> Option<&BlockedState> {
        match self {
            Self::Blocked(state) => Some(state),
            _ => None,
        }
    }

    /// Returns the block reason, if present.
    pub fn block_reason(&self) -> Option<&BlockReason> {
        self.blocked_state().and_then(|state| state.reason.as_ref())
    }

    /// Returns the scheduled review time, if present.
    pub fn review_after(&self) -> Option<DateTime<Utc>> {
        self.blocked_state().and_then(|state| state.review_after)
    }

    /// Returns true when the record ended with completion.
    pub fn is_completed(&self) -> bool {
        self.terminal_reason() == Some(TerminalReason::Completed)
    }

    /// Returns true when the record ended with cancellation.
    pub fn is_cancelled(&self) -> bool {
        self.terminal_reason() == Some(TerminalReason::Cancelled)
    }

    /// Returns true when the record ended by removal or being skipped.
    pub fn is_removed(&self) -> bool {
        self.terminal_reason()
            .is_some_and(TerminalReason::is_removed)
    }

    /// Returns whether the shared state machine permits `next`.
    pub fn can_transition_to(&self, next: &Self) -> bool {
        match self {
            Self::Draft => match next {
                Self::Open | Self::Active => true,
                Self::Terminal(state) => matches!(
                    state.reason,
                    TerminalReason::Cancelled | TerminalReason::Removed | TerminalReason::Skipped
                ),
                _ => false,
            },
            Self::Open => match next {
                Self::Active | Self::Blocked(_) => true,
                Self::Terminal(state) => matches!(
                    state.reason,
                    TerminalReason::Cancelled | TerminalReason::Removed | TerminalReason::Skipped
                ),
                _ => false,
            },
            Self::Active => match next {
                Self::Open | Self::Blocked(_) => true,
                Self::Terminal(state) => matches!(
                    state.reason,
                    TerminalReason::Completed
                        | TerminalReason::Cancelled
                        | TerminalReason::Removed
                        | TerminalReason::Skipped
                ),
                _ => false,
            },
            Self::Blocked(_) => match next {
                Self::Open | Self::Active | Self::Blocked(_) => true,
                Self::Terminal(state) => matches!(
                    state.reason,
                    TerminalReason::Completed
                        | TerminalReason::Cancelled
                        | TerminalReason::Removed
                        | TerminalReason::Skipped
                ),
                _ => false,
            },
            Self::Terminal(state) => match state.reason {
                TerminalReason::Completed | TerminalReason::Cancelled => {
                    matches!(next, Self::Open | Self::Active)
                }
                TerminalReason::Removed | TerminalReason::Skipped => next.is_live(),
            },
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

    fn at(seconds: i64) -> DateTime<Utc> {
        DateTime::from_timestamp(seconds, 0).expect("valid timestamp")
    }

    #[test]
    fn live_statuses_serialize_as_strings() {
        assert_eq!(
            serde_json::to_string(&Status::Active).unwrap(),
            "\"active\""
        );
    }

    #[test]
    fn terminal_status_serializes_with_timestamp_and_reason() {
        let status = Status::terminal(at(5), TerminalReason::Skipped);
        let value = serde_json::to_value(status).unwrap();
        assert_eq!(value["terminal"]["reason"], "skipped");
        assert_eq!(value["terminal"]["at"], "1970-01-01T00:00:05Z");
    }

    #[test]
    fn blocked_status_serializes_reason_and_review_time() {
        let status = Status::Blocked(BlockedState {
            reason: Some(BlockReason::Record {
                target: RecordRef::todo(&crate::TodoId::new("t1")),
                note: Some("waiting for the dependency".to_owned()),
            }),
            review_after: Some(at(10)),
        });
        let value = serde_json::to_value(&status).unwrap();
        assert_eq!(
            value["blocked"]["reason"]["record"]["target"]["domain"],
            "todo"
        );
        assert_eq!(value["blocked"]["reason"]["record"]["target"]["id"], "t1");
        assert_eq!(value["blocked"]["review_after"], "1970-01-01T00:00:10Z");
        assert_eq!(status.review_after(), Some(at(10)));
    }

    #[test]
    fn live_statuses_round_trip_text() {
        for status in [Status::Draft, Status::Open, Status::Active] {
            assert_eq!(Status::from_text(status.as_str()), Some(status));
        }
        let blocked = Status::Blocked(BlockedState::new());
        assert_eq!(blocked.as_str(), "blocked");
        assert!(Status::from_text("blocked").is_none());
        assert!(Status::from_text("terminal").is_none());
    }

    #[test]
    fn transitions_follow_the_shared_matrix() {
        let completed = Status::terminal(at(1), TerminalReason::Completed);
        let removed = Status::terminal(at(1), TerminalReason::Removed);
        let blocked = Status::Blocked(BlockedState::new());
        assert!(Status::Draft.can_transition_to(&Status::Open));
        assert!(Status::Open.can_transition_to(&Status::Active));
        assert!(Status::Active.can_transition_to(&blocked));
        assert!(blocked.can_transition_to(&blocked));
        assert!(Status::Active.can_transition_to(&completed));
        assert!(completed.can_transition_to(&Status::Active));
        assert!(removed.can_transition_to(&Status::Draft));
        assert!(!Status::Open.can_transition_to(&completed));
        assert!(!completed.can_transition_to(&completed));
    }
}
