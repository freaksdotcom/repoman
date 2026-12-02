//! Read-only database diagnostics.

use std::path::Path;

use rusqlite::{Connection, OpenFlags};
use serde::Serialize;

use crate::SqliteStoreError;

/// Read-only summary of the native store.
#[derive(Debug, Clone, Serialize)]
pub struct StoreDiagnostics {
    /// Known repositories and their current record counts.
    pub repositories: Vec<KnownRepository>,
    /// Current and snapshot record totals.
    pub totals: RecordTotals,
    /// Current status counts by domain.
    pub statuses: DomainStatusCounts,
    /// Number of change-feed rows.
    pub changes: i64,
}

/// One repository row and its current record counts.
#[derive(Debug, Clone, Serialize)]
pub struct KnownRepository {
    /// Database-assigned repository identifier.
    pub repository_id: i64,
    /// Durable repository key.
    pub repository_key: String,
    /// Canonical origin URL, when known.
    pub origin_url: Option<String>,
    /// Repository row that supersedes this one, when adopted.
    pub superseded_by: Option<i64>,
    /// Repository row creation time.
    pub created_at: String,
    /// Current records owned by this repository.
    pub current_records: RecordCounts,
}

/// Current and snapshot record counts.
#[derive(Debug, Clone, Default, Serialize)]
pub struct RecordTotals {
    /// Current records, one per logical record.
    pub current: RecordCounts,
    /// Stored snapshot rows.
    pub revisions: RecordCounts,
}

/// Counts for each record type.
#[derive(Debug, Clone, Default, Serialize)]
pub struct RecordCounts {
    /// Todo records.
    pub todos: i64,
    /// Plan records.
    pub plans: i64,
    /// Context topic records.
    pub contexts: i64,
    /// Link records.
    pub links: i64,
}

/// Current status counts by record type.
#[derive(Debug, Clone, Default, Serialize)]
pub struct DomainStatusCounts {
    /// Todo status counts.
    pub todos: StatusCounts,
    /// Plan status counts.
    pub plans: StatusCounts,
    /// Context topic status counts.
    pub contexts: StatusCounts,
    /// Link status counts.
    pub links: StatusCounts,
}

/// Counts grouped by lifecycle status and terminal reason.
#[derive(Debug, Clone, Default, Serialize)]
pub struct StatusCounts {
    /// Draft records.
    pub draft: i64,
    /// Open records.
    pub open: i64,
    /// Active records.
    pub active: i64,
    /// Blocked records.
    pub blocked: i64,
    /// Completed records.
    pub completed: i64,
    /// Cancelled records.
    pub cancelled: i64,
    /// Removed records.
    pub removed: i64,
    /// Skipped records.
    pub skipped: i64,
    /// Status values not recognized by this build.
    pub other: i64,
    /// Total current records.
    pub total: i64,
}

/// Opens the database read-only and returns a store summary.
///
/// The database must already exist and have the current schema. The caller is
/// responsible for reporting a missing or uninitialized database.
pub fn diagnose(path: impl AsRef<Path>) -> Result<StoreDiagnostics, SqliteStoreError> {
    let connection = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let repositories = known_repositories(&connection)?;
    let totals = RecordTotals {
        current: RecordCounts {
            todos: count(&connection, "current_todos")?,
            plans: count(&connection, "current_plans")?,
            contexts: count(&connection, "current_context_topics")?,
            links: count(&connection, "current_links")?,
        },
        revisions: RecordCounts {
            todos: count(&connection, "todo_snapshots")?,
            plans: count(&connection, "plan_snapshots")?,
            contexts: count(&connection, "context_topic_snapshots")?,
            links: count(&connection, "link_snapshots")?,
        },
    };
    let statuses = DomainStatusCounts {
        todos: status_counts(&connection, "current_todos")?,
        plans: status_counts(&connection, "current_plans")?,
        contexts: status_counts(&connection, "current_context_topics")?,
        links: status_counts(&connection, "current_links")?,
    };
    Ok(StoreDiagnostics {
        repositories,
        totals,
        statuses,
        changes: count(&connection, "changes")?,
    })
}

fn known_repositories(connection: &Connection) -> Result<Vec<KnownRepository>, SqliteStoreError> {
    let mut statement = connection.prepare(
        "SELECT repository_id, repository_key, origin_url, superseded_by, created_at
         FROM repositories ORDER BY repository_id",
    )?;
    let rows = statement.query_map([], |row| {
        Ok(KnownRepository {
            repository_id: row.get(0)?,
            repository_key: row.get(1)?,
            origin_url: row.get(2)?,
            superseded_by: row.get(3)?,
            created_at: row.get(4)?,
            current_records: RecordCounts::default(),
        })
    })?;
    let mut repositories = rows.collect::<Result<Vec<_>, _>>()?;
    for repository in &mut repositories {
        repository.current_records = repository_counts(connection, repository.repository_id)?;
    }
    Ok(repositories)
}

fn repository_counts(
    connection: &Connection,
    repository_id: i64,
) -> Result<RecordCounts, SqliteStoreError> {
    Ok(RecordCounts {
        todos: count_for_repository(connection, "current_todos", repository_id)?,
        plans: count_for_repository(connection, "current_plans", repository_id)?,
        contexts: count_for_repository(connection, "current_context_topics", repository_id)?,
        links: count_for_repository(connection, "current_links", repository_id)?,
    })
}

fn count(connection: &Connection, table: &str) -> Result<i64, SqliteStoreError> {
    // Table and view names are static values chosen by this module.
    connection
        .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
            row.get(0)
        })
        .map_err(Into::into)
}

fn count_for_repository(
    connection: &Connection,
    view: &str,
    repository_id: i64,
) -> Result<i64, SqliteStoreError> {
    // View names are static values chosen by this module.
    connection
        .query_row(
            &format!("SELECT COUNT(*) FROM {view} WHERE repository_id = ?1"),
            [repository_id],
            |row| row.get(0),
        )
        .map_err(Into::into)
}

fn status_counts(connection: &Connection, view: &str) -> Result<StatusCounts, SqliteStoreError> {
    let mut counts = StatusCounts::default();
    let mut statement = connection.prepare(&format!(
        "SELECT status, COUNT(*) FROM {view} GROUP BY status"
    ))?;
    let rows = statement.query_map([], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
    })?;
    for row in rows {
        let (status, count) = row?;
        match status.as_str() {
            "draft" => counts.draft = count,
            "open" => counts.open = count,
            "active" => counts.active = count,
            "blocked" => counts.blocked = count,
            "terminal" => {}
            _ => counts.other += count,
        }
        counts.total += count;
    }

    let mut statement = connection.prepare(&format!(
        "SELECT terminal_reason, COUNT(*) FROM {view}
         WHERE status = 'terminal' GROUP BY terminal_reason"
    ))?;
    let rows = statement.query_map([], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
    })?;
    for row in rows {
        let (reason, count) = row?;
        match reason.as_str() {
            "completed" => counts.completed = count,
            "cancelled" => counts.cancelled = count,
            "removed" => counts.removed = count,
            "skipped" => counts.skipped = count,
            _ => counts.other += count,
        }
    }
    Ok(counts)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{DateTime, Utc};
    use repository_state_domain::{RepositoryKey, Todo, TodoId};
    use repository_state_store::RecordStore;

    fn at(seconds: i64) -> DateTime<Utc> {
        DateTime::from_timestamp(seconds, 0).expect("valid timestamp")
    }

    fn temp_path() -> std::path::PathBuf {
        std::env::temp_dir().join(format!(
            "repository-state-diagnostics-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock after epoch")
                .as_nanos()
        ))
    }

    fn sidecar(path: &std::path::Path, suffix: &str) -> std::path::PathBuf {
        let mut value = path.as_os_str().to_owned();
        value.push(suffix);
        std::path::PathBuf::from(value)
    }

    #[test]
    fn reports_counts_statuses_and_repositories() {
        let path = temp_path();
        let repository = RepositoryKey::new("repo1");
        {
            let mut store = crate::SqliteStore::open(&path).expect("store opens");
            store
                .save_todo(
                    &repository,
                    Todo::new(TodoId::new("t1"), "Open todo", at(0)),
                    None,
                )
                .expect("saves open todo");
            let mut completed = Todo::new(TodoId::new("t2"), "Done todo", at(0));
            completed.mark_completed(at(1));
            completed.set_verification(Some("done".to_owned()));
            store
                .save_todo(&repository, completed, None)
                .expect("saves completed todo");
        }

        let diagnostics = diagnose(&path).expect("diagnostics read");
        assert_eq!(diagnostics.repositories.len(), 1);
        assert_eq!(diagnostics.repositories[0].repository_key, "repo1");
        assert_eq!(diagnostics.repositories[0].current_records.todos, 2);
        assert_eq!(diagnostics.totals.current.todos, 2);
        assert_eq!(diagnostics.totals.revisions.todos, 2);
        assert_eq!(diagnostics.statuses.todos.open, 1);
        assert_eq!(diagnostics.statuses.todos.completed, 1);
        assert_eq!(diagnostics.statuses.todos.total, 2);
        assert_eq!(diagnostics.changes, 2);

        std::fs::remove_file(&path).expect("removes database");
        for suffix in ["-wal", "-shm"] {
            let sidecar = sidecar(&path, suffix);
            if sidecar.exists() {
                std::fs::remove_file(sidecar).expect("removes sidecar");
            }
        }
    }
}
