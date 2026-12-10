//! Read-only snapshot history queries.

use chrono::{DateTime, Utc};
use repository_state_domain::{
    ChangeAction, PlanId, RepositoryKey, Revision, TerminalReason, TodoId, TopicId,
};
use rusqlite::params;
use serde::Serialize;

use crate::{SqliteStore, SqliteStoreError, parse_time};

/// One stored revision in a record's history.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RecordHistoryEntry {
    /// Snapshot revision.
    pub revision: Revision,
    /// Change-feed action associated with the revision, when present.
    pub action: Option<ChangeAction>,
    /// Record title at that revision.
    pub title: String,
    /// Stored status bucket.
    pub status: String,
    /// Terminal reason, when the revision is terminal.
    pub terminal_reason: Option<TerminalReason>,
    /// Time the topic was created.
    pub created_at: DateTime<Utc>,
    /// Last update timestamp for the revision.
    pub updated_at: DateTime<Utc>,
    /// Record start time, when set.
    pub started_at: Option<DateTime<Utc>>,
    /// Time the revision entered a terminal state.
    pub terminal_at: Option<DateTime<Utc>>,
}

impl SqliteStore {
    /// Returns a context topic's revisions, newest first.
    ///
    /// The history includes removed and terminal snapshots. Unknown topics
    /// return an empty list.
    pub fn context_history(
        &self,
        repository: &RepositoryKey,
        topic_id: &TopicId,
    ) -> Result<Vec<RecordHistoryEntry>, SqliteStoreError> {
        self.record_history(
            "context_topic_snapshots",
            "topic_id",
            "context",
            repository,
            topic_id.as_str(),
        )
    }

    /// Returns a todo's revisions, newest first.
    ///
    /// The history includes removed and terminal snapshots. Unknown tasks return
    /// an empty list.
    pub fn todo_history(
        &self,
        repository: &RepositoryKey,
        task_id: &TodoId,
    ) -> Result<Vec<RecordHistoryEntry>, SqliteStoreError> {
        self.record_history(
            "todo_snapshots",
            "todo_id",
            "todo",
            repository,
            task_id.as_str(),
        )
    }

    /// Returns a plan's revisions, newest first.
    ///
    /// The history includes removed and terminal snapshots. Unknown plans return
    /// an empty list.
    pub fn plan_history(
        &self,
        repository: &RepositoryKey,
        plan_id: &PlanId,
    ) -> Result<Vec<RecordHistoryEntry>, SqliteStoreError> {
        self.record_history(
            "plan_snapshots",
            "plan_id",
            "plan",
            repository,
            plan_id.as_str(),
        )
    }

    fn record_history(
        &self,
        table: &str,
        id_column: &str,
        domain: &str,
        repository: &RepositoryKey,
        record_id: &str,
    ) -> Result<Vec<RecordHistoryEntry>, SqliteStoreError> {
        let Some(repository_id) = self.repository_id(repository)? else {
            return Ok(Vec::new());
        };
        // Call sites pass fixed internal table and column names. User input
        // is bound as parameters.
        let sql = format!(
            "SELECT s.revision, c.action, s.title, s.status, s.terminal_reason,
                    s.created_at, s.updated_at, s.started_at, s.terminal_at
             FROM {table} s
             LEFT JOIN changes c
               ON c.repository_id = s.repository_id
              AND c.domain = ?1
              AND c.record_id = s.{id_column}
              AND c.record_revision = s.revision
             WHERE s.repository_id = ?2 AND s.{id_column} = ?3
             ORDER BY s.revision DESC"
        );
        let mut statement = self.connection.prepare(&sql)?;
        let rows = statement.query_map(params![domain, repository_id, record_id], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, Option<String>>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, String>(6)?,
                row.get::<_, Option<String>>(7)?,
                row.get::<_, Option<String>>(8)?,
            ))
        })?;
        let mut entries = Vec::new();
        for row in rows {
            let (
                revision,
                action,
                title,
                status,
                terminal_reason,
                created_at,
                updated_at,
                started_at,
                terminal_at,
            ) = row?;
            let revision = Revision::new(u32::try_from(revision).map_err(|_| {
                SqliteStoreError::Invalid("invalid context history revision".to_owned())
            })?)
            .ok_or_else(|| {
                SqliteStoreError::Invalid("invalid context history revision".to_owned())
            })?;
            let terminal_reason = match terminal_reason.as_deref() {
                Some(value) => Some(TerminalReason::from_text(value).ok_or_else(|| {
                    SqliteStoreError::Invalid("invalid context terminal reason".to_owned())
                })?),
                None => None,
            };
            entries.push(RecordHistoryEntry {
                revision,
                action: action.as_deref().map(ChangeAction::from_text),
                title,
                status,
                terminal_reason,
                created_at: parse_time(&created_at)?,
                updated_at: parse_time(&updated_at)?,
                started_at: started_at.as_deref().map(parse_time).transpose()?,
                terminal_at: terminal_at.as_deref().map(parse_time).transpose()?,
            });
        }
        Ok(entries)
    }
}
