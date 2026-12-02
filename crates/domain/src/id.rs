use std::fmt;
use std::num::NonZeroU32;

use serde::{Deserialize, Serialize};

macro_rules! string_id {
    ($(#[$meta:meta])* $name:ident) => {
        $(#[$meta])*
        #[derive(
            Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize,
        )]
        #[serde(transparent)]
        pub struct $name(String);

        impl $name {
            /// Wraps a caller-supplied identifier.
            pub fn new(value: impl Into<String>) -> Self {
                Self(value.into())
            }

            /// Returns the identifier as stored.
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }
    };
}

string_id! {
    /// Stable identifier for a todo record.
    TodoId
}

string_id! {
    /// Stable identifier for a plan record.
    PlanId
}

string_id! {
    /// Stable identifier for a context topic.
    TopicId
}

string_id! {
    /// Identifier for a section within one context topic.
    SectionId
}

string_id! {
    /// Identifier for a step within one plan.
    StepId
}

string_id! {
    /// Stable identifier for a free-form record.
    FreeformRecordId
}

string_id! {
    /// Durable text identity for a repository.
    ///
    /// A repository key is a 24-character hex digest of either the canonical
    /// origin URL or, for repositories without an origin, the absolute root
    /// path. Unlike [`RepositoryId`], it survives a fresh import or merge.
    RepositoryKey
}

/// Identifier assigned by the database for a repository row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RepositoryId(i64);

impl RepositoryId {
    /// Wraps a database-assigned repository identifier.
    pub const fn new(value: i64) -> Self {
        Self(value)
    }

    /// Returns the identifier as stored.
    pub const fn get(self) -> i64 {
        self.0
    }
}

impl fmt::Display for RepositoryId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// Positive per-record revision number.
///
/// Revision 1 is the first snapshot. Each edit appends the next revision for
/// that record; revisions are not shared across records.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Revision(NonZeroU32);

impl Revision {
    /// The first revision of every record.
    pub const FIRST: Self = Self(NonZeroU32::MIN);

    /// Returns a revision, or `None` when `value` is zero.
    pub fn new(value: u32) -> Option<Self> {
        NonZeroU32::new(value).map(Self)
    }

    /// Returns the revision as an integer.
    pub const fn get(self) -> u32 {
        self.0.get()
    }

    /// Returns the next revision, or `None` when the counter overflows.
    pub fn checked_next(self) -> Option<Self> {
        self.0.checked_add(1).map(Self)
    }
}

impl fmt::Display for Revision {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn revision_rejects_zero_and_advances() {
        assert!(Revision::new(0).is_none());
        let first = Revision::new(1).expect("one is a valid revision");
        assert_eq!(first, Revision::FIRST);
        assert_eq!(first.checked_next().map(Revision::get), Some(2));
    }

    #[test]
    fn ids_serialize_as_plain_strings() {
        let id = TodoId::new("t1");
        assert_eq!(serde_json::to_string(&id).unwrap(), "\"t1\"");
        assert_eq!(id.to_string(), "t1");
    }
}
