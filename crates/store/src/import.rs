use chrono::{DateTime, Utc};
use serde::Serialize;

use repository_state_domain::{
    ChangeAction, ContextTopic, Link, LinkDomain, Plan, RepositoryKey, Revision, Todo,
};

/// One record snapshot to import with its existing revision.
#[derive(Debug, Clone, Copy)]
pub enum ImportSnapshot<'a> {
    /// A todo snapshot.
    Todo {
        /// Repository that owns the todo.
        repository: &'a RepositoryKey,
        /// Full todo snapshot.
        record: &'a Todo,
    },
    /// A plan snapshot.
    Plan {
        /// Repository that owns the plan.
        repository: &'a RepositoryKey,
        /// Full plan snapshot.
        record: &'a Plan,
    },
    /// A context topic snapshot.
    Context {
        /// Repository that owns the context topic.
        repository: &'a RepositoryKey,
        /// Full context topic snapshot.
        record: &'a ContextTopic,
    },
    /// A link snapshot.
    Link {
        /// Repository that owns the link.
        repository: &'a RepositoryKey,
        /// Full link snapshot.
        record: &'a Link,
    },
}

impl ImportSnapshot<'_> {
    /// Returns the repository that owns the snapshot.
    pub fn repository(&self) -> &RepositoryKey {
        match self {
            Self::Todo { repository, .. }
            | Self::Plan { repository, .. }
            | Self::Context { repository, .. }
            | Self::Link { repository, .. } => repository,
        }
    }
}

/// One legacy change-feed row to import.
#[derive(Debug, Clone, Copy)]
pub struct ImportChange<'a> {
    /// Repository that owns the record.
    pub repository: &'a RepositoryKey,
    /// Record domain.
    pub domain: LinkDomain,
    /// Record identifier within the repository.
    pub record_id: &'a str,
    /// Snapshot revision produced by the change.
    pub revision: Revision,
    /// Action recorded for the change.
    pub action: &'a ChangeAction,
    /// Actor text from the legacy event.
    pub actor: &'a str,
    /// Event time in UTC.
    pub occurred_at: DateTime<Utc>,
}

/// Counts produced by one import batch.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct ImportSummary {
    /// Number of repositories touched by the batch.
    pub repositories: usize,
    /// Number of new snapshot rows inserted.
    pub snapshots: usize,
    /// Number of snapshot rows already present and skipped.
    pub skipped_snapshots: usize,
    /// Number of new change rows inserted.
    pub changes: usize,
    /// Number of change rows already present and skipped.
    pub skipped_changes: usize,
}
