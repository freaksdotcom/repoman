//! SQLite-backed [`RecordStore`] implementation.
//!
//! The store keeps every snapshot revision per record and a global change feed.
//! Reads go through current views that select the highest revision. Saves append
//! one snapshot and one `changes` row in a single transaction.

pub mod vector;

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use chrono::{DateTime, Utc};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use thiserror::Error;

use repository_state_domain::{
    BlockReason, BlockedState, ChangeAction, ContextSection, ContextTopic, Link, LinkDomain,
    LinkId, LinkType, Plan, PlanId, PlanMode, PlanStep, RecordMeta, RecordRef, RepositoryKey,
    Revision, StateError, StateErrorCode, Status, TerminalReason, Todo, TodoId, TopicId,
};
use repository_state_store::{
    ImportChange, ImportSnapshot, ImportSummary, RecordFilter, RecordStore, SearchHit,
};

pub use vector::{EmbeddingChunkId, StoredEmbeddingChunk};

/// Errors from the native SQLite store.
#[derive(Debug, Error)]
pub enum SqliteStoreError {
    /// SQLite rejected an operation.
    #[error("sqlite: {0}")]
    Sqlite(#[from] rusqlite::Error),
    /// A stored JSON column could not be decoded, or a value could not be
    /// encoded.
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
    /// The database path or its parent directory could not be prepared.
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    /// A stored timestamp is not valid RFC 3339.
    #[error("timestamp: {0}")]
    Time(#[from] chrono::ParseError),
    /// A stored value failed domain validation.
    #[error("invalid record: {0}")]
    Invalid(String),
    /// The database was written by a newer binary.
    #[error("schema version {found} is newer than supported version {supported}")]
    SchemaTooNew { found: i64, supported: i64 },
    /// The supplied expected revision does not match the current revision.
    #[error("stale revision: expected {expected}, current {current:?}")]
    StaleRevision {
        expected: Revision,
        current: Option<Revision>,
    },
    /// The shared status machine does not allow the requested transition.
    #[error("invalid status transition: {from} -> {to}")]
    InvalidTransition { from: String, to: String },
}

impl SqliteStoreError {
    /// Returns the stable CLI error code for this store failure.
    pub fn state_code(&self) -> StateErrorCode {
        match self {
            Self::Sqlite(error) => match error {
                rusqlite::Error::SqliteFailure(code, _)
                    if matches!(
                        code.code,
                        rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked
                    ) =>
                {
                    StateErrorCode::StateStoreBusy
                }
                _ => StateErrorCode::StateStoreIo,
            },
            Self::Json(_) | Self::Time(_) | Self::Invalid(_) => StateErrorCode::StateInvalidRecord,
            Self::Io(_) => StateErrorCode::StateStoreIo,
            Self::SchemaTooNew { .. } => StateErrorCode::StateStoreSchemaTooNew,
            Self::StaleRevision { .. } => StateErrorCode::StateStaleRevision,
            Self::InvalidTransition { .. } => StateErrorCode::StateInvalidTransition,
        }
    }

    /// Converts this failure into the structured CLI error contract.
    pub fn to_state_error(&self) -> StateError {
        StateError::new(self.state_code(), self.to_string())
    }
}

impl From<SqliteStoreError> for StateError {
    fn from(value: SqliteStoreError) -> Self {
        value.to_state_error()
    }
}

/// SQLite-backed repository state store.
pub struct SqliteStore {
    connection: Connection,
}

impl SqliteStore {
    /// Opens or creates a store at `path`.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, SqliteStoreError> {
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            #[cfg(unix)]
            let parent_existed = parent.exists();
            std::fs::create_dir_all(parent)?;
            #[cfg(unix)]
            {
                if !parent_existed {
                    use std::os::unix::fs::PermissionsExt;
                    std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700))?;
                }
            }
        }
        #[cfg(unix)]
        let file_existed = path.exists();
        let connection = Connection::open(path)?;
        #[cfg(unix)]
        {
            if !file_existed {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
            }
        }
        Self::from_connection(connection)
    }

    /// Opens an in-memory store for tests.
    pub fn open_in_memory() -> Result<Self, SqliteStoreError> {
        Self::from_connection(Connection::open_in_memory()?)
    }

    fn from_connection(connection: Connection) -> Result<Self, SqliteStoreError> {
        connection.busy_timeout(Duration::from_secs(5))?;
        connection.pragma_update(None, "foreign_keys", "ON")?;
        let _: String = connection.query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))?;
        let store = Self { connection };
        store.ensure_schema()?;
        Ok(store)
    }

    fn ensure_schema(&self) -> Result<(), SqliteStoreError> {
        self.connection.execute_batch(
            "CREATE TABLE IF NOT EXISTS schema_migrations (
                version INTEGER PRIMARY KEY,
                applied_at TEXT NOT NULL
            );",
        )?;
        let version: i64 = self.connection.query_row(
            "SELECT COALESCE(MAX(version), 0) FROM schema_migrations",
            [],
            |row| row.get(0),
        )?;
        match version {
            0 => {
                self.connection.execute_batch(SCHEMA)?;
                self.connection.execute(
                    "INSERT INTO schema_migrations (version, applied_at) VALUES (?1, ?2)",
                    params![SUPPORTED_SCHEMA_VERSION, format_time(Utc::now())],
                )?;
            }
            1 => {
                migrate_v1_to_v2(&self.connection)?;
                migrate_v2_to_v3(&self.connection)?;
                migrate_v3_to_v4(&self.connection)?;
            }
            2 => {
                migrate_v2_to_v3(&self.connection)?;
                migrate_v3_to_v4(&self.connection)?;
            }
            3 => migrate_v3_to_v4(&self.connection)?,
            SUPPORTED_SCHEMA_VERSION => self.connection.execute_batch(SCHEMA)?,
            version if version > SUPPORTED_SCHEMA_VERSION => {
                return Err(SqliteStoreError::SchemaTooNew {
                    found: version,
                    supported: SUPPORTED_SCHEMA_VERSION,
                });
            }
            version => {
                return Err(SqliteStoreError::Invalid(format!(
                    "unsupported schema version {version}"
                )));
            }
        }
        Ok(())
    }

    fn repository_id(&self, repository: &RepositoryKey) -> Result<Option<i64>, SqliteStoreError> {
        self.connection
            .query_row(
                "SELECT repository_id FROM repositories WHERE repository_key = ?1",
                [repository.as_str()],
                |row| row.get(0),
            )
            .optional()
            .map_err(Into::into)
    }

    fn ensure_repository(
        connection: &Connection,
        repository: &RepositoryKey,
    ) -> Result<i64, SqliteStoreError> {
        connection.execute(
            "INSERT OR IGNORE INTO repositories (repository_key, created_at) VALUES (?1, ?2)",
            params![repository.as_str(), format_time(Utc::now())],
        )?;
        connection
            .query_row(
                "SELECT repository_id FROM repositories WHERE repository_key = ?1",
                [repository.as_str()],
                |row| row.get(0),
            )
            .map_err(Into::into)
    }

    /// Imports snapshots and change rows in one immediate transaction.
    ///
    /// Supplied revisions are preserved and transitions are not validated
    /// because legacy histories can contain sequences the command layer
    /// rejects. Rows that already exist at the same snapshot revision are left
    /// unchanged, so a repeated import is idempotent.
    pub fn import<'a>(
        &mut self,
        snapshots: impl IntoIterator<Item = ImportSnapshot<'a>>,
        changes: impl IntoIterator<Item = ImportChange<'a>>,
    ) -> Result<ImportSummary, SqliteStoreError> {
        let snapshots: Vec<ImportSnapshot<'a>> = snapshots.into_iter().collect();
        let changes: Vec<ImportChange<'a>> = changes.into_iter().collect();
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;

        let mut repositories = BTreeMap::new();
        for snapshot in &snapshots {
            let repository = snapshot.repository();
            if !repositories.contains_key(repository.as_str()) {
                let id = Self::ensure_repository(&transaction, repository)?;
                repositories.insert(repository.as_str().to_owned(), id);
            }
        }
        for change in &changes {
            if !repositories.contains_key(change.repository.as_str()) {
                let id = Self::ensure_repository(&transaction, change.repository)?;
                repositories.insert(change.repository.as_str().to_owned(), id);
            }
        }

        let mut summary = ImportSummary {
            repositories: repositories.len(),
            ..ImportSummary::default()
        };
        for snapshot in &snapshots {
            let repository_id = repositories[snapshot.repository().as_str()];
            let inserted = match snapshot {
                ImportSnapshot::Todo { record, .. } => insert_todo_snapshot(
                    &transaction,
                    repository_id,
                    record,
                    record.revision,
                    ConflictPolicy::Ignore,
                )?,
                ImportSnapshot::Plan { record, .. } => insert_plan_snapshot(
                    &transaction,
                    repository_id,
                    record,
                    record.revision,
                    ConflictPolicy::Ignore,
                )?,
                ImportSnapshot::Context { record, .. } => insert_context_snapshot(
                    &transaction,
                    repository_id,
                    record,
                    record.revision,
                    ConflictPolicy::Ignore,
                )?,
                ImportSnapshot::Link { record, .. } => insert_link_snapshot(
                    &transaction,
                    repository_id,
                    record,
                    record.revision,
                    ConflictPolicy::Ignore,
                )?,
            };
            if inserted {
                summary.snapshots += 1;
            } else {
                summary.skipped_snapshots += 1;
            }
        }
        for change in &changes {
            let repository_id = repositories[change.repository.as_str()];
            let inserted = insert_change(
                &transaction,
                repository_id,
                ChangeEntry {
                    domain: change.domain.as_str(),
                    record_id: change.record_id,
                    revision: change.revision,
                    action: change.action.clone(),
                },
                change.occurred_at,
                ConflictPolicy::Ignore,
            )?;
            if inserted {
                summary.changes += 1;
            } else {
                summary.skipped_changes += 1;
            }
        }
        transaction.commit()?;
        Ok(summary)
    }
}

impl RecordStore for SqliteStore {
    type Error = SqliteStoreError;

    fn todo(&self, repository: &RepositoryKey, id: &TodoId) -> Result<Option<Todo>, Self::Error> {
        let Some(repository_id) = self.repository_id(repository)? else {
            return Ok(None);
        };
        let query = format!(
            "SELECT {TODO_COLUMNS} FROM current_todos WHERE repository_id = ?1 AND todo_id = ?2"
        );
        let row = self
            .connection
            .query_row(&query, params![repository_id, id.as_str()], todo_row)
            .optional()?;
        row.map(todo_from_row).transpose()
    }

    fn plan(&self, repository: &RepositoryKey, id: &PlanId) -> Result<Option<Plan>, Self::Error> {
        let Some(repository_id) = self.repository_id(repository)? else {
            return Ok(None);
        };
        let query = format!(
            "SELECT {PLAN_COLUMNS} FROM current_plans WHERE repository_id = ?1 AND plan_id = ?2"
        );
        let row = self
            .connection
            .query_row(&query, params![repository_id, id.as_str()], plan_row)
            .optional()?;
        row.map(plan_from_row).transpose()
    }

    fn context(
        &self,
        repository: &RepositoryKey,
        id: &TopicId,
    ) -> Result<Option<ContextTopic>, Self::Error> {
        let Some(repository_id) = self.repository_id(repository)? else {
            return Ok(None);
        };
        let query = format!(
            "SELECT {CONTEXT_COLUMNS} FROM current_context_topics WHERE repository_id = ?1 AND topic_id = ?2"
        );
        let row = self
            .connection
            .query_row(&query, params![repository_id, id.as_str()], context_row)
            .optional()?;
        row.map(context_from_row).transpose()
    }

    fn todos(
        &self,
        repository: &RepositoryKey,
        filter: &RecordFilter,
    ) -> Result<Vec<Todo>, Self::Error> {
        let Some(repository_id) = self.repository_id(repository)? else {
            return Ok(Vec::new());
        };
        let query = format!("SELECT {TODO_COLUMNS} FROM current_todos WHERE repository_id = ?1");
        let mut statement = self.connection.prepare(&query)?;
        let rows = statement
            .query_map(params![repository_id], todo_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut todos = rows
            .into_iter()
            .map(todo_from_row)
            .collect::<Result<Vec<_>, _>>()?;
        todos.retain(|todo| filter.matches(todo) && filter.matches_owner(todo.owner.as_deref()));
        if let Some(limit) = filter.limit {
            todos.truncate(limit);
        }
        Ok(todos)
    }

    fn plans(
        &self,
        repository: &RepositoryKey,
        filter: &RecordFilter,
    ) -> Result<Vec<Plan>, Self::Error> {
        let Some(repository_id) = self.repository_id(repository)? else {
            return Ok(Vec::new());
        };
        let query = format!("SELECT {PLAN_COLUMNS} FROM current_plans WHERE repository_id = ?1");
        let mut statement = self.connection.prepare(&query)?;
        let rows = statement
            .query_map(params![repository_id], plan_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut plans = rows
            .into_iter()
            .map(plan_from_row)
            .collect::<Result<Vec<_>, _>>()?;
        plans.retain(|plan| filter.matches(plan) && filter.matches_owner(plan.owner.as_deref()));
        if let Some(limit) = filter.limit {
            plans.truncate(limit);
        }
        Ok(plans)
    }

    fn contexts(
        &self,
        repository: &RepositoryKey,
        filter: &RecordFilter,
    ) -> Result<Vec<ContextTopic>, Self::Error> {
        let Some(repository_id) = self.repository_id(repository)? else {
            return Ok(Vec::new());
        };
        let query = format!(
            "SELECT {CONTEXT_COLUMNS} FROM current_context_topics WHERE repository_id = ?1"
        );
        let mut statement = self.connection.prepare(&query)?;
        let rows = statement
            .query_map(params![repository_id], context_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut contexts = rows
            .into_iter()
            .map(context_from_row)
            .collect::<Result<Vec<_>, _>>()?;
        contexts.retain(|context| filter.matches(context));
        if let Some(limit) = filter.limit {
            contexts.truncate(limit);
        }
        Ok(contexts)
    }

    fn links_from(
        &self,
        repository: &RepositoryKey,
        record: &RecordRef,
    ) -> Result<Vec<Link>, Self::Error> {
        let Some(repository_id) = self.repository_id(repository)? else {
            return Ok(Vec::new());
        };
        let query = format!(
            "SELECT {LINK_COLUMNS} FROM current_links WHERE repository_id = ?1 AND source_domain = ?2 AND source_id = ?3 AND status <> 'terminal'"
        );
        let mut statement = self.connection.prepare(&query)?;
        let rows = statement
            .query_map(
                params![repository_id, record.domain.as_str(), record.id.as_str()],
                link_row,
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        rows.into_iter().map(link_from_row).collect()
    }

    fn links_to(
        &self,
        repository: &RepositoryKey,
        record: &RecordRef,
    ) -> Result<Vec<Link>, Self::Error> {
        let Some(repository_id) = self.repository_id(repository)? else {
            return Ok(Vec::new());
        };
        let query = format!(
            "SELECT {LINK_COLUMNS} FROM current_links WHERE repository_id = ?1 AND target_domain = ?2 AND target_id = ?3 AND status <> 'terminal'"
        );
        let mut statement = self.connection.prepare(&query)?;
        let rows = statement
            .query_map(
                params![repository_id, record.domain.as_str(), record.id.as_str()],
                link_row,
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        rows.into_iter().map(link_from_row).collect()
    }

    fn search(
        &self,
        repository: &RepositoryKey,
        query: &str,
        limit: usize,
    ) -> Result<Vec<SearchHit>, Self::Error> {
        let needle = query.to_lowercase();
        if limit == 0 || needle.is_empty() {
            return Ok(Vec::new());
        }

        let mut hits = Vec::new();
        for todo in self.todos(repository, &RecordFilter::default())? {
            let text = format!("{} {}", todo.meta.title, todo.description);
            if let Some(snippet) = snippet(&text, &needle) {
                hits.push(SearchHit {
                    domain: LinkDomain::Todo,
                    record_id: todo.meta.id.as_str().to_owned(),
                    title: todo.meta.title.clone(),
                    revision: todo.revision,
                    snippet,
                });
                if hits.len() >= limit {
                    return Ok(hits);
                }
            }
        }
        for plan in self.plans(repository, &RecordFilter::default())? {
            let mut text = format!("{} {}", plan.meta.title, plan.description);
            for step in &plan.steps {
                text.push(' ');
                text.push_str(&step.meta.title);
                text.push(' ');
                text.push_str(&step.description);
            }
            if let Some(snippet) = snippet(&text, &needle) {
                hits.push(SearchHit {
                    domain: LinkDomain::Plan,
                    record_id: plan.meta.id.as_str().to_owned(),
                    title: plan.meta.title.clone(),
                    revision: plan.revision,
                    snippet,
                });
                if hits.len() >= limit {
                    return Ok(hits);
                }
            }
        }
        for context in self.contexts(repository, &RecordFilter::default())? {
            let mut text = format!("{} {}", context.meta.title, context.description);
            for section in &context.sections {
                collect_section_text(section, &mut text);
            }
            if let Some(snippet) = snippet(&text, &needle) {
                hits.push(SearchHit {
                    domain: LinkDomain::Context,
                    record_id: context.meta.id.as_str().to_owned(),
                    title: context.meta.title.clone(),
                    revision: context.revision,
                    snippet,
                });
                if hits.len() >= limit {
                    return Ok(hits);
                }
            }
        }
        Ok(hits)
    }

    fn save_todo(
        &mut self,
        repository: &RepositoryKey,
        mut todo: Todo,
        expected_revision: Option<Revision>,
    ) -> Result<Todo, Self::Error> {
        let transaction = self.connection.transaction()?;
        let repository_id = Self::ensure_repository(&transaction, repository)?;
        let current = transaction
            .query_row(
                "SELECT revision, status, terminal_at, terminal_reason FROM todo_snapshots WHERE repository_id = ?1 AND todo_id = ?2 ORDER BY revision DESC LIMIT 1",
                params![repository_id, todo.meta.id.as_str()],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, Option<String>>(2)?,
                        row.get::<_, Option<String>>(3)?,
                    ))
                },
            )
            .optional()?;
        let (next_revision, previous) =
            next_snapshot_revision(current, expected_revision, &todo.meta.status)?;
        todo.revision = next_revision;

        insert_todo_snapshot(
            &transaction,
            repository_id,
            &todo,
            next_revision,
            ConflictPolicy::Append,
        )?;
        insert_change(
            &transaction,
            repository_id,
            ChangeEntry {
                domain: "todo",
                record_id: todo.meta.id.as_str(),
                revision: next_revision,
                action: action_for(previous.as_ref(), &todo.meta.status),
            },
            todo.meta.updated_at,
            ConflictPolicy::Append,
        )?;
        transaction.commit()?;
        Ok(todo)
    }

    fn save_plan(
        &mut self,
        repository: &RepositoryKey,
        mut plan: Plan,
        expected_revision: Option<Revision>,
    ) -> Result<Plan, Self::Error> {
        let transaction = self.connection.transaction()?;
        let repository_id = Self::ensure_repository(&transaction, repository)?;
        let current = transaction
            .query_row(
                "SELECT revision, status, terminal_at, terminal_reason FROM plan_snapshots WHERE repository_id = ?1 AND plan_id = ?2 ORDER BY revision DESC LIMIT 1",
                params![repository_id, plan.meta.id.as_str()],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, Option<String>>(2)?,
                        row.get::<_, Option<String>>(3)?,
                    ))
                },
            )
            .optional()?;
        let (next_revision, previous) =
            next_snapshot_revision(current, expected_revision, &plan.meta.status)?;
        plan.revision = next_revision;

        insert_plan_snapshot(
            &transaction,
            repository_id,
            &plan,
            next_revision,
            ConflictPolicy::Append,
        )?;
        insert_change(
            &transaction,
            repository_id,
            ChangeEntry {
                domain: "plan",
                record_id: plan.meta.id.as_str(),
                revision: next_revision,
                action: action_for(previous.as_ref(), &plan.meta.status),
            },
            plan.meta.updated_at,
            ConflictPolicy::Append,
        )?;
        transaction.commit()?;
        Ok(plan)
    }

    fn save_context(
        &mut self,
        repository: &RepositoryKey,
        mut context: ContextTopic,
        expected_revision: Option<Revision>,
    ) -> Result<ContextTopic, Self::Error> {
        let transaction = self.connection.transaction()?;
        let repository_id = Self::ensure_repository(&transaction, repository)?;
        let current = transaction
            .query_row(
                "SELECT revision, status, terminal_at, terminal_reason FROM context_topic_snapshots WHERE repository_id = ?1 AND topic_id = ?2 ORDER BY revision DESC LIMIT 1",
                params![repository_id, context.meta.id.as_str()],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, Option<String>>(2)?,
                        row.get::<_, Option<String>>(3)?,
                    ))
                },
            )
            .optional()?;
        let (next_revision, previous) =
            next_snapshot_revision(current, expected_revision, &context.meta.status)?;
        context.revision = next_revision;

        insert_context_snapshot(
            &transaction,
            repository_id,
            &context,
            next_revision,
            ConflictPolicy::Append,
        )?;
        insert_change(
            &transaction,
            repository_id,
            ChangeEntry {
                domain: "context",
                record_id: context.meta.id.as_str(),
                revision: next_revision,
                action: action_for(previous.as_ref(), &context.meta.status),
            },
            context.meta.updated_at,
            ConflictPolicy::Append,
        )?;
        transaction.commit()?;
        Ok(context)
    }

    fn save_link(
        &mut self,
        repository: &RepositoryKey,
        mut link: Link,
        expected_revision: Option<Revision>,
    ) -> Result<Link, Self::Error> {
        let transaction = self.connection.transaction()?;
        let repository_id = Self::ensure_repository(&transaction, repository)?;
        let current = transaction
            .query_row(
                "SELECT revision, status, terminal_at, terminal_reason FROM link_snapshots WHERE repository_id = ?1 AND link_id = ?2 ORDER BY revision DESC LIMIT 1",
                params![repository_id, link.link_id.as_str()],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, Option<String>>(2)?,
                        row.get::<_, Option<String>>(3)?,
                    ))
                },
            )
            .optional()?;
        let (next_revision, previous) =
            next_snapshot_revision(current, expected_revision, &link.status)?;
        link.revision = next_revision;

        insert_link_snapshot(
            &transaction,
            repository_id,
            &link,
            next_revision,
            ConflictPolicy::Append,
        )?;
        insert_change(
            &transaction,
            repository_id,
            ChangeEntry {
                domain: "link",
                record_id: link.link_id.as_str(),
                revision: next_revision,
                action: link_action(previous.as_ref(), &link.status),
            },
            link.updated_at,
            ConflictPolicy::Append,
        )?;
        transaction.commit()?;
        Ok(link)
    }
}

const SUPPORTED_SCHEMA_VERSION: i64 = 4;

fn migrate_v1_to_v2(connection: &Connection) -> Result<(), SqliteStoreError> {
    let transaction = connection.unchecked_transaction()?;
    transaction.execute_batch(
        "DROP VIEW IF EXISTS current_todos;
         DROP VIEW IF EXISTS current_context_topics;
         DROP VIEW IF EXISTS current_plans;
         DROP VIEW IF EXISTS current_links;
         DROP INDEX IF EXISTS changes_record_revision_uq;
         DROP INDEX IF EXISTS changes_repository_idx;
         DROP INDEX IF EXISTS todo_snapshots_current_idx;
         DROP INDEX IF EXISTS todo_snapshots_status_idx;
         DROP INDEX IF EXISTS context_topic_snapshots_current_idx;
         DROP INDEX IF EXISTS plan_snapshots_current_idx;
         DROP INDEX IF EXISTS plan_snapshots_status_idx;
         DROP INDEX IF EXISTS link_snapshots_current_idx;
         DROP INDEX IF EXISTS link_snapshots_source_idx;
         DROP INDEX IF EXISTS link_snapshots_target_idx;
         ALTER TABLE todo_snapshots RENAME TO todo_snapshots_v1;
         ALTER TABLE context_topic_snapshots RENAME TO context_topic_snapshots_v1;
         ALTER TABLE plan_snapshots RENAME TO plan_snapshots_v1;
         ALTER TABLE link_snapshots RENAME TO link_snapshots_v1;",
    )?;
    transaction.execute_batch(SCHEMA)?;
    transaction.execute_batch(
        "INSERT INTO todo_snapshots (
            repository_id, todo_id, revision, title, description, status, owner, sort_order,
            verification, blocking_reason, review_after, tags_json, created_at, updated_at,
            started_at, terminal_at, terminal_reason
         )
         SELECT repository_id, todo_id, revision, title, description,
            CASE WHEN status IN ('completed','cancelled','removed') THEN 'terminal' ELSE status END,
            owner, sort_order, verification, blocking_reason, review_after, tags_json,
            created_at, updated_at, started_at, completed_at,
            CASE status WHEN 'completed' THEN 'completed'
                        WHEN 'cancelled' THEN 'cancelled'
                        WHEN 'removed' THEN 'removed' ELSE NULL END
         FROM todo_snapshots_v1;

         INSERT INTO context_topic_snapshots (
            repository_id, topic_id, revision, title, description, sections_json, tags_json,
            status, created_at, updated_at, started_at, terminal_at, terminal_reason
         )
         SELECT repository_id, topic_id, revision, title, description, sections_json, tags_json,
            CASE WHEN status IN ('completed','cancelled','removed') THEN 'terminal' ELSE status END,
            created_at, updated_at, started_at, completed_at,
            CASE status WHEN 'completed' THEN 'completed'
                        WHEN 'cancelled' THEN 'cancelled'
                        WHEN 'removed' THEN 'removed' ELSE NULL END
         FROM context_topic_snapshots_v1;

         INSERT INTO plan_snapshots (
            repository_id, plan_id, revision, title, description, mode, owner, steps_json,
            tags_json, status, blocking_reason, cancellation_reason, verification,
            created_at, updated_at, started_at, terminal_at, terminal_reason
         )
         SELECT repository_id, plan_id, revision, title, description, mode, owner, steps_json,
            tags_json,
            CASE WHEN status IN ('completed','cancelled','removed') THEN 'terminal' ELSE status END,
            blocking_reason, cancellation_reason, verification,
            created_at, updated_at, started_at, completed_at,
            CASE status WHEN 'completed' THEN 'completed'
                        WHEN 'cancelled' THEN 'cancelled'
                        WHEN 'removed' THEN 'removed' ELSE NULL END
         FROM plan_snapshots_v1;

         INSERT INTO link_snapshots (
            repository_id, link_id, revision, status, source_domain, source_id,
            target_domain, target_id, link_type, created_at, updated_at, started_at,
            terminal_at, terminal_reason
         )
         SELECT repository_id, link_id, revision,
            CASE WHEN status IN ('completed','cancelled','removed') THEN 'terminal' ELSE status END,
            source_domain, source_id, target_domain, target_id, link_type,
            created_at, updated_at, started_at, completed_at,
            CASE status WHEN 'completed' THEN 'completed'
                        WHEN 'cancelled' THEN 'cancelled'
                        WHEN 'removed' THEN 'removed' ELSE NULL END
         FROM link_snapshots_v1;",
    )?;
    migrate_plan_step_json(&transaction)?;
    transaction.execute_batch(
        "DROP TABLE todo_snapshots_v1;
         DROP TABLE context_topic_snapshots_v1;
         DROP TABLE plan_snapshots_v1;
         DROP TABLE link_snapshots_v1;
         INSERT INTO schema_migrations (version, applied_at) VALUES (2, strftime('%Y-%m-%dT%H:%M:%SZ', 'now'));",
    )?;
    transaction.commit()?;
    Ok(())
}

fn migrate_v2_to_v3(connection: &Connection) -> Result<(), SqliteStoreError> {
    let transaction = connection.unchecked_transaction()?;
    let has_actor: bool = transaction.query_row(
        "SELECT EXISTS(
            SELECT 1 FROM pragma_table_info('changes') WHERE name = 'actor'
        )",
        [],
        |row| row.get(0),
    )?;
    if has_actor {
        transaction.execute_batch("ALTER TABLE changes DROP COLUMN actor;")?;
    }
    transaction.execute(
        "INSERT INTO schema_migrations (version, applied_at) VALUES (3, ?1)",
        [format_time(Utc::now())],
    )?;
    transaction.commit()?;
    Ok(())
}

fn migrate_v3_to_v4(connection: &Connection) -> Result<(), SqliteStoreError> {
    let transaction = connection.unchecked_transaction()?;
    for (table, column) in [
        ("todo_snapshots", "blocked_by_domain"),
        ("todo_snapshots", "blocked_by_id"),
        ("plan_snapshots", "review_after"),
        ("plan_snapshots", "blocked_by_domain"),
        ("plan_snapshots", "blocked_by_id"),
        ("context_topic_snapshots", "blocking_reason"),
        ("context_topic_snapshots", "review_after"),
        ("context_topic_snapshots", "blocked_by_domain"),
        ("context_topic_snapshots", "blocked_by_id"),
        ("link_snapshots", "blocking_reason"),
        ("link_snapshots", "review_after"),
        ("link_snapshots", "blocked_by_domain"),
        ("link_snapshots", "blocked_by_id"),
    ] {
        add_text_column_if_missing(&transaction, table, column)?;
    }
    transaction.execute(
        "INSERT INTO schema_migrations (version, applied_at) VALUES (4, ?1)",
        [format_time(Utc::now())],
    )?;
    transaction.commit()?;
    Ok(())
}

fn add_text_column_if_missing(
    connection: &Connection,
    table: &str,
    column: &str,
) -> Result<(), SqliteStoreError> {
    let exists: bool = connection.query_row(
        "SELECT EXISTS(
            SELECT 1 FROM pragma_table_info(?1) WHERE name = ?2
        )",
        params![table, column],
        |row| row.get(0),
    )?;
    if !exists {
        connection.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} TEXT;"))?;
    }
    Ok(())
}

fn migrate_plan_step_json(connection: &Connection) -> Result<(), SqliteStoreError> {
    let rows = {
        let mut statement = connection
            .prepare("SELECT repository_id, plan_id, revision, steps_json FROM plan_snapshots")?;
        statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, String>(3)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?
    };
    for (repository_id, plan_id, revision, steps_json) in rows {
        let mut steps: Vec<serde_json::Value> = serde_json::from_str(&steps_json)?;
        for step in &mut steps {
            migrate_plan_step_value(step);
        }
        connection.execute(
            "UPDATE plan_snapshots SET steps_json = ?1 WHERE repository_id = ?2 AND plan_id = ?3 AND revision = ?4",
            params![
                serde_json::to_string(&steps)?,
                repository_id,
                plan_id,
                revision
            ],
        )?;
    }
    Ok(())
}

fn migrate_plan_step_value(step: &mut serde_json::Value) {
    let Some(object) = step.as_object_mut() else {
        return;
    };
    let Some(status) = object.get("status").and_then(serde_json::Value::as_str) else {
        return;
    };
    let reason = match status {
        "completed" => Some("completed"),
        "cancelled" => Some("cancelled"),
        "removed" => Some("removed"),
        "skipped" => Some("skipped"),
        _ => None,
    };
    let Some(reason) = reason else {
        return;
    };
    let terminal_at = object
        .get("completed_at")
        .cloned()
        .or_else(|| object.get("updated_at").cloned())
        .or_else(|| object.get("created_at").cloned())
        .unwrap_or(serde_json::Value::Null);
    object.insert(
        "status".to_owned(),
        serde_json::json!({ "terminal": { "at": terminal_at, "reason": reason } }),
    );
    object.remove("completed_at");
}

const TODO_COLUMNS: &str = "todo_id, revision, title, description, status, owner, sort_order, verification, blocking_reason, review_after, blocked_by_domain, blocked_by_id, tags_json, created_at, updated_at, started_at, terminal_at, terminal_reason";
const PLAN_COLUMNS: &str = "plan_id, revision, title, description, mode, owner, steps_json, tags_json, status, blocking_reason, review_after, blocked_by_domain, blocked_by_id, cancellation_reason, verification, created_at, updated_at, started_at, terminal_at, terminal_reason";
const CONTEXT_COLUMNS: &str = "topic_id, revision, title, description, sections_json, tags_json, status, blocking_reason, review_after, blocked_by_domain, blocked_by_id, created_at, updated_at, started_at, terminal_at, terminal_reason";
const LINK_COLUMNS: &str = "link_id, revision, status, blocking_reason, review_after, blocked_by_domain, blocked_by_id, source_domain, source_id, target_domain, target_id, link_type, created_at, updated_at, started_at, terminal_at, terminal_reason";

struct TodoRow {
    todo_id: String,
    revision: i64,
    title: String,
    description: String,
    status: String,
    owner: Option<String>,
    sort_order: i64,
    verification: Option<String>,
    blocking_reason: Option<String>,
    review_after: Option<String>,
    blocked_by_domain: Option<String>,
    blocked_by_id: Option<String>,
    tags_json: String,
    created_at: String,
    updated_at: String,
    started_at: Option<String>,
    terminal_at: Option<String>,
    terminal_reason: Option<String>,
}

struct PlanRow {
    plan_id: String,
    revision: i64,
    title: String,
    description: String,
    mode: String,
    owner: Option<String>,
    steps_json: String,
    tags_json: String,
    status: String,
    blocking_reason: Option<String>,
    review_after: Option<String>,
    blocked_by_domain: Option<String>,
    blocked_by_id: Option<String>,
    cancellation_reason: Option<String>,
    verification: Option<String>,
    created_at: String,
    updated_at: String,
    started_at: Option<String>,
    terminal_at: Option<String>,
    terminal_reason: Option<String>,
}

struct ContextRow {
    topic_id: String,
    revision: i64,
    title: String,
    description: String,
    sections_json: String,
    tags_json: String,
    status: String,
    blocking_reason: Option<String>,
    review_after: Option<String>,
    blocked_by_domain: Option<String>,
    blocked_by_id: Option<String>,
    created_at: String,
    updated_at: String,
    started_at: Option<String>,
    terminal_at: Option<String>,
    terminal_reason: Option<String>,
}

struct LinkRow {
    link_id: String,
    revision: i64,
    status: String,
    blocking_reason: Option<String>,
    review_after: Option<String>,
    blocked_by_domain: Option<String>,
    blocked_by_id: Option<String>,
    source_domain: String,
    source_id: String,
    target_domain: String,
    target_id: String,
    link_type: String,
    created_at: String,
    updated_at: String,
    started_at: Option<String>,
    terminal_at: Option<String>,
    terminal_reason: Option<String>,
}

fn todo_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<TodoRow> {
    Ok(TodoRow {
        todo_id: row.get(0)?,
        revision: row.get(1)?,
        title: row.get(2)?,
        description: row.get(3)?,
        status: row.get(4)?,
        owner: row.get(5)?,
        sort_order: row.get(6)?,
        verification: row.get(7)?,
        blocking_reason: row.get(8)?,
        review_after: row.get(9)?,
        blocked_by_domain: row.get(10)?,
        blocked_by_id: row.get(11)?,
        tags_json: row.get(12)?,
        created_at: row.get(13)?,
        updated_at: row.get(14)?,
        started_at: row.get(15)?,
        terminal_at: row.get(16)?,
        terminal_reason: row.get(17)?,
    })
}

fn plan_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<PlanRow> {
    Ok(PlanRow {
        plan_id: row.get(0)?,
        revision: row.get(1)?,
        title: row.get(2)?,
        description: row.get(3)?,
        mode: row.get(4)?,
        owner: row.get(5)?,
        steps_json: row.get(6)?,
        tags_json: row.get(7)?,
        status: row.get(8)?,
        blocking_reason: row.get(9)?,
        review_after: row.get(10)?,
        blocked_by_domain: row.get(11)?,
        blocked_by_id: row.get(12)?,
        cancellation_reason: row.get(13)?,
        verification: row.get(14)?,
        created_at: row.get(15)?,
        updated_at: row.get(16)?,
        started_at: row.get(17)?,
        terminal_at: row.get(18)?,
        terminal_reason: row.get(19)?,
    })
}

fn context_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ContextRow> {
    Ok(ContextRow {
        topic_id: row.get(0)?,
        revision: row.get(1)?,
        title: row.get(2)?,
        description: row.get(3)?,
        sections_json: row.get(4)?,
        tags_json: row.get(5)?,
        status: row.get(6)?,
        blocking_reason: row.get(7)?,
        review_after: row.get(8)?,
        blocked_by_domain: row.get(9)?,
        blocked_by_id: row.get(10)?,
        created_at: row.get(11)?,
        updated_at: row.get(12)?,
        started_at: row.get(13)?,
        terminal_at: row.get(14)?,
        terminal_reason: row.get(15)?,
    })
}

fn link_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<LinkRow> {
    Ok(LinkRow {
        link_id: row.get(0)?,
        revision: row.get(1)?,
        status: row.get(2)?,
        blocking_reason: row.get(3)?,
        review_after: row.get(4)?,
        blocked_by_domain: row.get(5)?,
        blocked_by_id: row.get(6)?,
        source_domain: row.get(7)?,
        source_id: row.get(8)?,
        target_domain: row.get(9)?,
        target_id: row.get(10)?,
        link_type: row.get(11)?,
        created_at: row.get(12)?,
        updated_at: row.get(13)?,
        started_at: row.get(14)?,
        terminal_at: row.get(15)?,
        terminal_reason: row.get(16)?,
    })
}

fn todo_from_row(row: TodoRow) -> Result<Todo, SqliteStoreError> {
    let meta = RecordMeta {
        id: TodoId::new(row.todo_id),
        title: row.title,
        status: status_from_row(
            &row.status,
            row.terminal_at.as_deref(),
            row.terminal_reason.as_deref(),
            row.blocking_reason.as_deref(),
            row.blocked_by_domain.as_deref(),
            row.blocked_by_id.as_deref(),
            row.review_after.as_deref(),
        )?,
        created_at: parse_time(&row.created_at)?,
        updated_at: parse_time(&row.updated_at)?,
        started_at: opt_time(row.started_at.as_deref())?,
    };
    Ok(Todo {
        meta,
        revision: revision_from_i64(row.revision)?,
        description: row.description,
        owner: row.owner,
        sort_order: row.sort_order,
        verification: row.verification,
        tags: serde_json::from_str(&row.tags_json)?,
    })
}

fn plan_from_row(row: PlanRow) -> Result<Plan, SqliteStoreError> {
    let meta = RecordMeta {
        id: PlanId::new(row.plan_id),
        title: row.title,
        status: status_from_row(
            &row.status,
            row.terminal_at.as_deref(),
            row.terminal_reason.as_deref(),
            row.blocking_reason.as_deref(),
            row.blocked_by_domain.as_deref(),
            row.blocked_by_id.as_deref(),
            row.review_after.as_deref(),
        )?,
        created_at: parse_time(&row.created_at)?,
        updated_at: parse_time(&row.updated_at)?,
        started_at: opt_time(row.started_at.as_deref())?,
    };
    let mode = PlanMode::from_text(&row.mode)
        .ok_or_else(|| SqliteStoreError::Invalid(format!("invalid plan mode {:?}", row.mode)))?;
    Ok(Plan {
        meta,
        revision: revision_from_i64(row.revision)?,
        description: row.description,
        mode,
        owner: row.owner,
        steps: serde_json::from_str::<Vec<PlanStep>>(&row.steps_json)?,
        tags: serde_json::from_str(&row.tags_json)?,
        cancellation_reason: row.cancellation_reason,
        verification: row.verification,
    })
}

fn context_from_row(row: ContextRow) -> Result<ContextTopic, SqliteStoreError> {
    let meta = RecordMeta {
        id: TopicId::new(row.topic_id),
        title: row.title,
        status: status_from_row(
            &row.status,
            row.terminal_at.as_deref(),
            row.terminal_reason.as_deref(),
            row.blocking_reason.as_deref(),
            row.blocked_by_domain.as_deref(),
            row.blocked_by_id.as_deref(),
            row.review_after.as_deref(),
        )?,
        created_at: parse_time(&row.created_at)?,
        updated_at: parse_time(&row.updated_at)?,
        started_at: opt_time(row.started_at.as_deref())?,
    };
    Ok(ContextTopic {
        meta,
        revision: revision_from_i64(row.revision)?,
        description: row.description,
        sections: serde_json::from_str::<Vec<ContextSection>>(&row.sections_json)?,
        tags: serde_json::from_str(&row.tags_json)?,
    })
}

fn link_from_row(row: LinkRow) -> Result<Link, SqliteStoreError> {
    let source_domain = LinkDomain::from_text(&row.source_domain).ok_or_else(|| {
        SqliteStoreError::Invalid(format!("invalid source domain {:?}", row.source_domain))
    })?;
    let target_domain = LinkDomain::from_text(&row.target_domain).ok_or_else(|| {
        SqliteStoreError::Invalid(format!("invalid target domain {:?}", row.target_domain))
    })?;
    let link_type = LinkType::from_text(&row.link_type).ok_or_else(|| {
        SqliteStoreError::Invalid(format!("invalid link type {:?}", row.link_type))
    })?;
    Ok(Link {
        link_id: LinkId::new(row.link_id),
        revision: revision_from_i64(row.revision)?,
        status: status_from_row(
            &row.status,
            row.terminal_at.as_deref(),
            row.terminal_reason.as_deref(),
            row.blocking_reason.as_deref(),
            row.blocked_by_domain.as_deref(),
            row.blocked_by_id.as_deref(),
            row.review_after.as_deref(),
        )?,
        source: RecordRef::new(source_domain, row.source_id),
        target: RecordRef::new(target_domain, row.target_id),
        link_type,
        created_at: parse_time(&row.created_at)?,
        updated_at: parse_time(&row.updated_at)?,
        started_at: opt_time(row.started_at.as_deref())?,
    })
}

#[derive(Debug, Clone, Copy)]
enum ConflictPolicy {
    Append,
    Ignore,
}

impl ConflictPolicy {
    fn on_conflict(self, target: &str) -> String {
        match self {
            Self::Append => String::new(),
            Self::Ignore => format!(" ON CONFLICT({target}) DO NOTHING"),
        }
    }
}

struct StoredBlock<'a> {
    reason: Option<&'a str>,
    domain: Option<&'static str>,
    id: Option<&'a str>,
    review_after: Option<String>,
}

fn stored_block(status: &Status) -> StoredBlock<'_> {
    let Some(state) = status.blocked_state() else {
        return StoredBlock {
            reason: None,
            domain: None,
            id: None,
            review_after: None,
        };
    };
    let (reason, domain, id) = match &state.reason {
        Some(BlockReason::Text(text)) => (Some(text.as_str()), None, None),
        Some(BlockReason::Record { target, note }) => (
            note.as_deref(),
            Some(target.domain.as_str()),
            Some(target.id.as_str()),
        ),
        None => (None, None, None),
    };
    StoredBlock {
        reason,
        domain,
        id,
        review_after: state.review_after.map(format_time),
    }
}

fn insert_todo_snapshot(
    connection: &Connection,
    repository_id: i64,
    todo: &Todo,
    revision: Revision,
    conflict: ConflictPolicy,
) -> Result<bool, SqliteStoreError> {
    let block = stored_block(&todo.meta.status);
    let sql = format!(
        "INSERT INTO todo_snapshots (
            repository_id, todo_id, revision, title, description, status, owner, sort_order,
            verification, blocking_reason, review_after, blocked_by_domain, blocked_by_id,
            tags_json, created_at, updated_at, started_at, terminal_at, terminal_reason
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19){}",
        conflict.on_conflict("repository_id, todo_id, revision"),
    );
    let inserted = connection.execute(
        &sql,
        params![
            repository_id,
            todo.meta.id.as_str(),
            revision.get() as i64,
            &todo.meta.title,
            &todo.description,
            todo.meta.status.as_str(),
            todo.owner.as_deref(),
            todo.sort_order,
            todo.verification.as_deref(),
            block.reason,
            block.review_after,
            block.domain,
            block.id,
            serde_json::to_string(&todo.tags)?,
            format_time(todo.meta.created_at),
            format_time(todo.meta.updated_at),
            todo.meta.started_at.map(format_time),
            todo.meta.terminal_at().map(format_time),
            todo.meta
                .status
                .terminal_reason()
                .map(|reason| reason.as_str()),
        ],
    )?;
    Ok(inserted > 0)
}

fn insert_plan_snapshot(
    connection: &Connection,
    repository_id: i64,
    plan: &Plan,
    revision: Revision,
    conflict: ConflictPolicy,
) -> Result<bool, SqliteStoreError> {
    let block = stored_block(&plan.meta.status);
    let sql = format!(
        "INSERT INTO plan_snapshots (
            repository_id, plan_id, revision, title, description, mode, owner, steps_json,
            tags_json, status, blocking_reason, review_after, blocked_by_domain, blocked_by_id,
            cancellation_reason, verification, created_at, updated_at, started_at, terminal_at,
            terminal_reason
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21){}",
        conflict.on_conflict("repository_id, plan_id, revision"),
    );
    let inserted = connection.execute(
        &sql,
        params![
            repository_id,
            plan.meta.id.as_str(),
            revision.get() as i64,
            &plan.meta.title,
            &plan.description,
            plan.mode.as_str(),
            plan.owner.as_deref(),
            serde_json::to_string(&plan.steps)?,
            serde_json::to_string(&plan.tags)?,
            plan.meta.status.as_str(),
            block.reason,
            block.review_after,
            block.domain,
            block.id,
            plan.cancellation_reason.as_deref(),
            plan.verification.as_deref(),
            format_time(plan.meta.created_at),
            format_time(plan.meta.updated_at),
            plan.meta.started_at.map(format_time),
            plan.meta.terminal_at().map(format_time),
            plan.meta
                .status
                .terminal_reason()
                .map(|reason| reason.as_str()),
        ],
    )?;
    Ok(inserted > 0)
}

fn insert_context_snapshot(
    connection: &Connection,
    repository_id: i64,
    context: &ContextTopic,
    revision: Revision,
    conflict: ConflictPolicy,
) -> Result<bool, SqliteStoreError> {
    let block = stored_block(&context.meta.status);
    let sql = format!(
        "INSERT INTO context_topic_snapshots (
            repository_id, topic_id, revision, title, description, sections_json, tags_json,
            status, blocking_reason, review_after, blocked_by_domain, blocked_by_id,
            created_at, updated_at, started_at, terminal_at, terminal_reason
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17){}",
        conflict.on_conflict("repository_id, topic_id, revision"),
    );
    let inserted = connection.execute(
        &sql,
        params![
            repository_id,
            context.meta.id.as_str(),
            revision.get() as i64,
            &context.meta.title,
            &context.description,
            serde_json::to_string(&context.sections)?,
            serde_json::to_string(&context.tags)?,
            context.meta.status.as_str(),
            block.reason,
            block.review_after,
            block.domain,
            block.id,
            format_time(context.meta.created_at),
            format_time(context.meta.updated_at),
            context.meta.started_at.map(format_time),
            context.meta.terminal_at().map(format_time),
            context
                .meta
                .status
                .terminal_reason()
                .map(|reason| reason.as_str()),
        ],
    )?;
    Ok(inserted > 0)
}

fn insert_link_snapshot(
    connection: &Connection,
    repository_id: i64,
    link: &Link,
    revision: Revision,
    conflict: ConflictPolicy,
) -> Result<bool, SqliteStoreError> {
    let block = stored_block(&link.status);
    let sql = format!(
        "INSERT INTO link_snapshots (
            repository_id, link_id, revision, status, blocking_reason, review_after,
            blocked_by_domain, blocked_by_id, source_domain, source_id, target_domain,
            target_id, link_type, created_at, updated_at, started_at, terminal_at,
            terminal_reason
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18){}",
        conflict.on_conflict("repository_id, link_id, revision"),
    );
    let inserted = connection.execute(
        &sql,
        params![
            repository_id,
            link.link_id.as_str(),
            revision.get() as i64,
            link.status.as_str(),
            block.reason,
            block.review_after,
            block.domain,
            block.id,
            link.source.domain.as_str(),
            &link.source.id,
            link.target.domain.as_str(),
            &link.target.id,
            link.link_type.as_str(),
            format_time(link.created_at),
            format_time(link.updated_at),
            link.started_at.map(format_time),
            link.status.terminal_at().map(format_time),
            link.status.terminal_reason().map(|reason| reason.as_str()),
        ],
    )?;
    Ok(inserted > 0)
}

fn next_snapshot_revision(
    current: Option<(i64, String, Option<String>, Option<String>)>,
    expected: Option<Revision>,
    next_status: &Status,
) -> Result<(Revision, Option<Status>), SqliteStoreError> {
    match current {
        Some((revision, status, terminal_at, terminal_reason)) => {
            let current_revision = revision_from_i64(revision)?;
            if let Some(expected) = expected
                && expected != current_revision
            {
                return Err(SqliteStoreError::StaleRevision {
                    expected,
                    current: Some(current_revision),
                });
            }
            let previous = status_from_row(
                &status,
                terminal_at.as_deref(),
                terminal_reason.as_deref(),
                None,
                None,
                None,
                None,
            )?;
            if (previous.is_terminal() && next_status.is_terminal())
                || (&previous != next_status && !previous.can_transition_to(next_status))
            {
                return Err(SqliteStoreError::InvalidTransition {
                    from: previous.as_str().to_owned(),
                    to: next_status.as_str().to_owned(),
                });
            }
            let next_revision = current_revision
                .checked_next()
                .ok_or_else(|| SqliteStoreError::Invalid("revision overflow".to_owned()))?;
            Ok((next_revision, Some(previous)))
        }
        None => {
            if let Some(expected) = expected {
                return Err(SqliteStoreError::StaleRevision {
                    expected,
                    current: None,
                });
            }
            Ok((Revision::FIRST, None))
        }
    }
}

fn action_for(previous: Option<&Status>, next: &Status) -> ChangeAction {
    let Some(previous) = previous else {
        return ChangeAction::Create;
    };
    if previous == next {
        return ChangeAction::Edit;
    }
    if let Some(reason) = previous.terminal_reason() {
        return match reason {
            TerminalReason::Removed | TerminalReason::Skipped => ChangeAction::Restore,
            TerminalReason::Completed | TerminalReason::Cancelled => ChangeAction::Reopen,
        };
    }
    match next.terminal_reason() {
        Some(TerminalReason::Removed) => ChangeAction::Remove,
        Some(TerminalReason::Completed) => ChangeAction::Complete,
        Some(TerminalReason::Cancelled) => ChangeAction::Cancel,
        Some(TerminalReason::Skipped) => ChangeAction::SkipStep,
        None => match next {
            Status::Active => ChangeAction::Start,
            Status::Blocked(_) => ChangeAction::Block,
            _ => ChangeAction::Edit,
        },
    }
}

fn link_action(previous: Option<&Status>, next: &Status) -> ChangeAction {
    if next.is_removed() {
        return ChangeAction::RemoveLink;
    }
    match previous {
        None => ChangeAction::AddLink,
        Some(previous) if previous.is_removed() => ChangeAction::AddLink,
        Some(_) => ChangeAction::Edit,
    }
}

fn status_from_row(
    status: &str,
    terminal_at: Option<&str>,
    terminal_reason: Option<&str>,
    blocking_reason: Option<&str>,
    blocked_by_domain: Option<&str>,
    blocked_by_id: Option<&str>,
    review_after: Option<&str>,
) -> Result<Status, SqliteStoreError> {
    if status == "terminal" {
        let at = terminal_at.ok_or_else(|| {
            SqliteStoreError::Invalid("terminal status is missing terminal_at".to_owned())
        })?;
        let reason = terminal_reason.ok_or_else(|| {
            SqliteStoreError::Invalid("terminal status is missing terminal_reason".to_owned())
        })?;
        let reason = TerminalReason::from_text(reason).ok_or_else(|| {
            SqliteStoreError::Invalid(format!("invalid terminal reason {reason:?}"))
        })?;
        return Ok(Status::terminal(parse_time(at)?, reason));
    }
    if status == "blocked" {
        if terminal_at.is_some() || terminal_reason.is_some() {
            return Err(SqliteStoreError::Invalid(
                "blocked status has terminal metadata".to_owned(),
            ));
        }
        let reason = match (blocked_by_domain, blocked_by_id) {
            (Some(domain), Some(id)) => {
                let domain = LinkDomain::from_text(domain).ok_or_else(|| {
                    SqliteStoreError::Invalid(format!("invalid blocked_by_domain {domain:?}"))
                })?;
                Some(BlockReason::Record {
                    target: RecordRef::new(domain, id),
                    note: blocking_reason.map(str::to_owned),
                })
            }
            (None, None) => blocking_reason.map(|reason| BlockReason::Text(reason.to_owned())),
            _ => {
                return Err(SqliteStoreError::Invalid(
                    "blocked record has incomplete blocked_by columns".to_owned(),
                ));
            }
        };
        return Ok(Status::Blocked(BlockedState {
            reason,
            review_after: opt_time(review_after)?,
        }));
    }
    if terminal_at.is_some() || terminal_reason.is_some() {
        return Err(SqliteStoreError::Invalid(
            "non-terminal status has terminal metadata".to_owned(),
        ));
    }
    if blocking_reason.is_some()
        || blocked_by_domain.is_some()
        || blocked_by_id.is_some()
        || review_after.is_some()
    {
        return Err(SqliteStoreError::Invalid(
            "non-blocked status has blocked metadata".to_owned(),
        ));
    }
    Status::from_text(status)
        .ok_or_else(|| SqliteStoreError::Invalid(format!("invalid status {status:?}")))
}

struct ChangeEntry<'a> {
    domain: &'a str,
    record_id: &'a str,
    revision: Revision,
    action: ChangeAction,
}

fn insert_change(
    connection: &Connection,
    repository_id: i64,
    entry: ChangeEntry<'_>,
    occurred_at: DateTime<Utc>,
    conflict: ConflictPolicy,
) -> Result<bool, SqliteStoreError> {
    let sql = format!(
        "INSERT INTO changes (repository_id, domain, record_id, record_revision, action, occurred_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6){}",
        conflict.on_conflict("repository_id, domain, record_id, record_revision"),
    );
    let inserted = connection.execute(
        &sql,
        params![
            repository_id,
            entry.domain,
            entry.record_id,
            entry.revision.get() as i64,
            entry.action.as_str(),
            format_time(occurred_at),
        ],
    )?;
    Ok(inserted > 0)
}

fn format_time(value: DateTime<Utc>) -> String {
    value.to_rfc3339()
}

fn parse_time(value: &str) -> Result<DateTime<Utc>, SqliteStoreError> {
    Ok(DateTime::parse_from_rfc3339(value)?.with_timezone(&Utc))
}

fn opt_time(value: Option<&str>) -> Result<Option<DateTime<Utc>>, SqliteStoreError> {
    value.map(parse_time).transpose()
}

fn revision_from_i64(value: i64) -> Result<Revision, SqliteStoreError> {
    u32::try_from(value)
        .ok()
        .and_then(Revision::new)
        .ok_or_else(|| SqliteStoreError::Invalid(format!("invalid revision {value}")))
}

fn snippet(text: &str, needle: &str) -> Option<String> {
    let lower = text.to_lowercase();
    let found = lower.find(needle)?;
    let char_index = lower[..found].chars().count();
    let start = text
        .char_indices()
        .nth(char_index.saturating_sub(40))
        .map(|(index, _)| index)
        .unwrap_or(0);
    let snippet: String = text[start..].chars().take(160).collect();
    Some(snippet.replace('\n', " "))
}

fn collect_section_text(section: &ContextSection, text: &mut String) {
    text.push(' ');
    text.push_str(&section.heading);
    text.push(' ');
    text.push_str(&section.description);
    for child in &section.children {
        collect_section_text(child, text);
    }
}

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS schema_migrations (
    version INTEGER PRIMARY KEY,
    applied_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS repositories (
    repository_id INTEGER PRIMARY KEY,
    repository_key TEXT NOT NULL UNIQUE,
    origin_url TEXT,
    superseded_by INTEGER REFERENCES repositories(repository_id),
    created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS changes (
    change_id INTEGER PRIMARY KEY AUTOINCREMENT,
    repository_id INTEGER NOT NULL REFERENCES repositories(repository_id),
    domain TEXT NOT NULL CHECK (domain IN ('todo', 'context', 'plan', 'link')),
    record_id TEXT NOT NULL,
    record_revision INTEGER NOT NULL,
    action TEXT NOT NULL,
    occurred_at TEXT NOT NULL
);
CREATE UNIQUE INDEX IF NOT EXISTS changes_record_revision_uq
    ON changes(repository_id, domain, record_id, record_revision);
CREATE INDEX IF NOT EXISTS changes_repository_idx
    ON changes(repository_id, change_id);

CREATE TABLE IF NOT EXISTS todo_snapshots (
    repository_id INTEGER NOT NULL REFERENCES repositories(repository_id),
    todo_id TEXT NOT NULL,
    revision INTEGER NOT NULL,
    title TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL CHECK (status IN ('draft','open','active','blocked','terminal')),
    owner TEXT,
    sort_order INTEGER NOT NULL DEFAULT 0,
    verification TEXT,
    blocking_reason TEXT,
    review_after TEXT,
    blocked_by_domain TEXT CHECK (blocked_by_domain IS NULL OR blocked_by_domain IN ('todo','context','plan')),
    blocked_by_id TEXT,
    tags_json TEXT NOT NULL DEFAULT '[]',
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    started_at TEXT,
    terminal_at TEXT,
    terminal_reason TEXT,
    PRIMARY KEY (repository_id, todo_id, revision),
    CHECK (revision > 0),
    CHECK ((status = 'terminal') = (terminal_at IS NOT NULL)),
    CHECK ((status = 'terminal') = (terminal_reason IS NOT NULL)),
    CHECK (terminal_reason IS NULL OR terminal_reason IN ('completed','cancelled','removed','skipped')),
    CHECK ((blocked_by_domain IS NULL) = (blocked_by_id IS NULL)),
    CHECK (blocking_reason IS NULL OR status = 'blocked'),
    CHECK (review_after IS NULL OR status = 'blocked'),
    CHECK (blocked_by_domain IS NULL OR status = 'blocked'),
    CHECK (status <> 'terminal' OR terminal_reason <> 'completed' OR verification IS NOT NULL)
);

CREATE TABLE IF NOT EXISTS context_topic_snapshots (
    repository_id INTEGER NOT NULL REFERENCES repositories(repository_id),
    topic_id TEXT NOT NULL,
    revision INTEGER NOT NULL,
    title TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    sections_json TEXT NOT NULL DEFAULT '[]',
    tags_json TEXT NOT NULL DEFAULT '[]',
    status TEXT NOT NULL CHECK (status IN ('draft','open','active','blocked','terminal')),
    blocking_reason TEXT,
    review_after TEXT,
    blocked_by_domain TEXT CHECK (blocked_by_domain IS NULL OR blocked_by_domain IN ('todo','context','plan')),
    blocked_by_id TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    started_at TEXT,
    terminal_at TEXT,
    terminal_reason TEXT,
    PRIMARY KEY (repository_id, topic_id, revision),
    CHECK (revision > 0),
    CHECK ((status = 'terminal') = (terminal_at IS NOT NULL)),
    CHECK ((status = 'terminal') = (terminal_reason IS NOT NULL)),
    CHECK (terminal_reason IS NULL OR terminal_reason IN ('completed','cancelled','removed','skipped')),
    CHECK ((blocked_by_domain IS NULL) = (blocked_by_id IS NULL)),
    CHECK (blocking_reason IS NULL OR status = 'blocked'),
    CHECK (review_after IS NULL OR status = 'blocked'),
    CHECK (blocked_by_domain IS NULL OR status = 'blocked')
);

CREATE TABLE IF NOT EXISTS plan_snapshots (
    repository_id INTEGER NOT NULL REFERENCES repositories(repository_id),
    plan_id TEXT NOT NULL,
    revision INTEGER NOT NULL,
    title TEXT NOT NULL,
    description TEXT NOT NULL,
    mode TEXT NOT NULL CHECK (mode IN ('explicit','dynamic')),
    owner TEXT,
    steps_json TEXT NOT NULL DEFAULT '[]',
    tags_json TEXT NOT NULL DEFAULT '[]',
    status TEXT NOT NULL CHECK (status IN ('draft','open','active','blocked','terminal')),
    blocking_reason TEXT,
    review_after TEXT,
    blocked_by_domain TEXT CHECK (blocked_by_domain IS NULL OR blocked_by_domain IN ('todo','context','plan')),
    blocked_by_id TEXT,
    cancellation_reason TEXT,
    verification TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    started_at TEXT,
    terminal_at TEXT,
    terminal_reason TEXT,
    PRIMARY KEY (repository_id, plan_id, revision),
    CHECK (revision > 0),
    CHECK (status <> 'active' OR started_at IS NOT NULL),
    CHECK ((status = 'terminal') = (terminal_at IS NOT NULL)),
    CHECK ((status = 'terminal') = (terminal_reason IS NOT NULL)),
    CHECK (terminal_reason IS NULL OR terminal_reason IN ('completed','cancelled','removed','skipped')),
    CHECK ((blocked_by_domain IS NULL) = (blocked_by_id IS NULL)),
    CHECK (blocking_reason IS NULL OR status = 'blocked'),
    CHECK (review_after IS NULL OR status = 'blocked'),
    CHECK (blocked_by_domain IS NULL OR status = 'blocked')
);

CREATE TABLE IF NOT EXISTS link_snapshots (
    repository_id INTEGER NOT NULL REFERENCES repositories(repository_id),
    link_id TEXT NOT NULL,
    revision INTEGER NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('draft','open','active','blocked','terminal')),
    blocking_reason TEXT,
    review_after TEXT,
    blocked_by_domain TEXT CHECK (blocked_by_domain IS NULL OR blocked_by_domain IN ('todo','context','plan')),
    blocked_by_id TEXT,
    source_domain TEXT NOT NULL CHECK (source_domain IN ('todo','context','plan')),
    source_id TEXT NOT NULL,
    target_domain TEXT NOT NULL CHECK (target_domain IN ('todo','context','plan')),
    target_id TEXT NOT NULL,
    link_type TEXT NOT NULL CHECK (link_type IN ('tracks','informed_by','references','supersedes')),
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    started_at TEXT,
    terminal_at TEXT,
    terminal_reason TEXT,
    PRIMARY KEY (repository_id, link_id, revision),
    CHECK (revision > 0),
    CHECK ((status = 'terminal') = (terminal_at IS NOT NULL)),
    CHECK ((status = 'terminal') = (terminal_reason IS NOT NULL)),
    CHECK (terminal_reason IS NULL OR terminal_reason IN ('completed','cancelled','removed','skipped')),
    CHECK ((blocked_by_domain IS NULL) = (blocked_by_id IS NULL)),
    CHECK (blocking_reason IS NULL OR status = 'blocked'),
    CHECK (review_after IS NULL OR status = 'blocked'),
    CHECK (blocked_by_domain IS NULL OR status = 'blocked')
);

CREATE VIEW IF NOT EXISTS current_todos AS
SELECT s.* FROM todo_snapshots s
WHERE s.revision = (
    SELECT MAX(s2.revision) FROM todo_snapshots s2
    WHERE s2.repository_id = s.repository_id AND s2.todo_id = s.todo_id
);

CREATE VIEW IF NOT EXISTS current_context_topics AS
SELECT s.* FROM context_topic_snapshots s
WHERE s.revision = (
    SELECT MAX(s2.revision) FROM context_topic_snapshots s2
    WHERE s2.repository_id = s.repository_id AND s2.topic_id = s.topic_id
);

CREATE VIEW IF NOT EXISTS current_plans AS
SELECT s.* FROM plan_snapshots s
WHERE s.revision = (
    SELECT MAX(s2.revision) FROM plan_snapshots s2
    WHERE s2.repository_id = s.repository_id AND s2.plan_id = s.plan_id
);

CREATE VIEW IF NOT EXISTS current_links AS
SELECT s.* FROM link_snapshots s
WHERE s.revision = (
    SELECT MAX(s2.revision) FROM link_snapshots s2
    WHERE s2.repository_id = s.repository_id AND s2.link_id = s.link_id
);

CREATE INDEX IF NOT EXISTS todo_snapshots_current_idx
    ON todo_snapshots(repository_id, todo_id, revision DESC);
CREATE INDEX IF NOT EXISTS todo_snapshots_status_idx
    ON todo_snapshots(repository_id, status, revision DESC);
CREATE INDEX IF NOT EXISTS context_topic_snapshots_current_idx
    ON context_topic_snapshots(repository_id, topic_id, revision DESC);
CREATE INDEX IF NOT EXISTS plan_snapshots_current_idx
    ON plan_snapshots(repository_id, plan_id, revision DESC);
CREATE INDEX IF NOT EXISTS plan_snapshots_status_idx
    ON plan_snapshots(repository_id, status, revision DESC);
CREATE INDEX IF NOT EXISTS link_snapshots_current_idx
    ON link_snapshots(repository_id, link_id, revision DESC);
CREATE INDEX IF NOT EXISTS link_snapshots_source_idx
    ON link_snapshots(repository_id, source_domain, source_id, revision DESC);
CREATE INDEX IF NOT EXISTS link_snapshots_target_idx
    ON link_snapshots(repository_id, target_domain, target_id, revision DESC);
"#;

#[cfg(test)]
mod tests {
    use super::*;
    use repository_state_domain::{ContextSection, PlanStep, RecordLifecycle, SectionId, StepId};

    fn store() -> SqliteStore {
        SqliteStore::open_in_memory().expect("store opens")
    }

    fn at(seconds: i64) -> DateTime<Utc> {
        DateTime::from_timestamp(seconds, 0).expect("valid timestamp")
    }

    #[test]
    fn store_errors_map_to_stable_cli_codes() {
        let error = SqliteStoreError::StaleRevision {
            expected: Revision::FIRST,
            current: None,
        };
        assert_eq!(error.state_code(), StateErrorCode::StateStaleRevision);

        let error = SqliteStoreError::InvalidTransition {
            from: "open".to_owned(),
            to: "completed".to_owned(),
        };
        assert_eq!(error.state_code(), StateErrorCode::StateInvalidTransition);
    }

    #[test]
    fn saves_and_reads_todos_with_revisions() {
        let mut store = store();
        let repository = RepositoryKey::new("repo1");
        let mut todo = Todo::new(TodoId::new("t1"), "Title", at(0));
        todo.set_description("Details");
        let saved = store.save_todo(&repository, todo, None).unwrap();
        assert_eq!(saved.revision, Revision::FIRST);

        let mut read = store
            .todo(&repository, &TodoId::new("t1"))
            .unwrap()
            .expect("todo exists");
        assert_eq!(read.meta.title, "Title");
        assert_eq!(read.description, "Details");

        read.set_title("Updated");
        read.set_status(Status::Active);
        read.meta.touch(at(1));
        let saved = store
            .save_todo(&repository, read, Some(Revision::FIRST))
            .unwrap();
        assert_eq!(saved.revision.get(), 2);
        let read = store
            .todo(&repository, &TodoId::new("t1"))
            .unwrap()
            .expect("todo exists");
        assert_eq!(read.meta.title, "Updated");
        assert_eq!(read.meta.status, Status::Active);
    }

    #[test]
    fn rejects_stale_revisions_and_invalid_transitions() {
        let mut store = store();
        let repository = RepositoryKey::new("repo1");
        let open = Todo::new(TodoId::new("t1"), "Title", at(0));
        store.save_todo(&repository, open, None).unwrap();

        let mut stale = store
            .todo(&repository, &TodoId::new("t1"))
            .unwrap()
            .expect("todo exists");
        stale.set_title("Stale");
        let error = store
            .save_todo(
                &repository,
                stale,
                Some(Revision::new(2).expect("valid revision")),
            )
            .unwrap_err();
        assert!(matches!(
            error,
            SqliteStoreError::StaleRevision {
                current: Some(_),
                ..
            }
        ));

        let mut invalid = store
            .todo(&repository, &TodoId::new("t1"))
            .unwrap()
            .expect("todo exists");
        invalid.meta.mark_completed(at(1));
        invalid.set_verification(Some("ok".to_owned()));
        let error = store
            .save_todo(&repository, invalid, Some(Revision::FIRST))
            .unwrap_err();
        assert!(matches!(error, SqliteStoreError::InvalidTransition { .. }));
    }

    #[test]
    fn saves_plans_contexts_and_links() {
        let mut store = store();
        let repository = RepositoryKey::new("repo1");

        let mut plan = Plan::new(PlanId::new("p1"), "Plan", "Objective", at(0));
        plan.set_status(Status::Active);
        plan.meta.set_started_at(Some(at(0)));
        plan.add_step(PlanStep::new(StepId::new("s1"), "Step", "Do it", at(0)));
        store.save_plan(&repository, plan, None).unwrap();

        let mut context = ContextTopic::new(TopicId::new("c1"), "Topic", "Description", at(0));
        context.add_section(ContextSection::new(SectionId::new("s1"), "Heading", "Body"));
        store.save_context(&repository, context, None).unwrap();

        let source = RecordRef::new(LinkDomain::Plan, "p1");
        let target = RecordRef::new(LinkDomain::Context, "c1");
        let link_id = LinkId::derive(&repository, &source, &target, LinkType::References);
        let link = Link {
            link_id,
            revision: Revision::FIRST,
            status: Status::Active,
            source: source.clone(),
            target: target.clone(),
            link_type: LinkType::References,
            created_at: at(0),
            updated_at: at(0),
            started_at: Some(at(0)),
        };
        store.save_link(&repository, link, None).unwrap();

        let plan = store
            .plan(&repository, &PlanId::new("p1"))
            .unwrap()
            .expect("plan exists");
        assert_eq!(plan.steps().len(), 1);
        let context = store
            .context(&repository, &TopicId::new("c1"))
            .unwrap()
            .expect("context exists");
        assert_eq!(context.sections().len(), 1);
        assert_eq!(store.links_from(&repository, &source).unwrap().len(), 1);
        assert_eq!(store.links_to(&repository, &target).unwrap().len(), 1);

        assert_eq!(
            store
                .contexts(
                    &repository,
                    &RecordFilter {
                        status: Some(Status::Active),
                        ..RecordFilter::default()
                    },
                )
                .unwrap()
                .len(),
            1
        );
        assert!(
            store
                .contexts(
                    &repository,
                    &RecordFilter {
                        status: Some(Status::Open),
                        ..RecordFilter::default()
                    },
                )
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn lists_and_searches_current_records() {
        let mut store = store();
        let repository = RepositoryKey::new("repo1");

        let mut first = Todo::new(TodoId::new("t1"), "Alpha", at(0));
        first.set_tags(vec!["one".to_owned()]);
        store.save_todo(&repository, first, None).unwrap();
        let mut second = Todo::new(TodoId::new("t2"), "Beta", at(0));
        second.set_tags(vec!["two".to_owned()]);
        second.set_owner(Some("owner".to_owned()));
        store.save_todo(&repository, second, None).unwrap();

        assert_eq!(
            store
                .todos(&repository, &RecordFilter::default())
                .unwrap()
                .len(),
            2
        );
        let tagged = store
            .todos(
                &repository,
                &RecordFilter {
                    tags: vec!["one".to_owned()],
                    ..RecordFilter::default()
                },
            )
            .unwrap();
        assert_eq!(tagged.len(), 1);
        let owned = store
            .todos(
                &repository,
                &RecordFilter {
                    owner: Some("owner".to_owned()),
                    ..RecordFilter::default()
                },
            )
            .unwrap();
        assert_eq!(owned.len(), 1);

        let hits = store.search(&repository, "alpha", 10).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].record_id, "t1");
    }

    #[test]
    fn scheduled_todos_are_hidden_until_their_review_time() {
        let mut store = store();
        let repository = RepositoryKey::new("repo1");
        let mut todo = Todo::new(TodoId::new("t1"), "Scheduled", at(0));
        todo.set_status(Status::Blocked(BlockedState {
            reason: None,
            review_after: Some(at(100)),
        }));
        store.save_todo(&repository, todo, None).unwrap();

        let before_due = store
            .todos(
                &repository,
                &RecordFilter {
                    review_due_by: Some(at(99)),
                    ..RecordFilter::default()
                },
            )
            .unwrap();
        assert!(before_due.is_empty());

        let due = store
            .todos(
                &repository,
                &RecordFilter {
                    review_due_by: Some(at(100)),
                    ..RecordFilter::default()
                },
            )
            .unwrap();
        assert_eq!(due.len(), 1);
    }

    #[test]
    fn blocked_plans_and_contexts_store_reasons_and_share_schedule_filters() {
        let mut store = store();
        let repository = RepositoryKey::new("repo1");

        let mut plan = Plan::new(PlanId::new("p1"), "Plan", "Objective", at(0));
        plan.set_status(Status::Active);
        plan.meta.set_started_at(Some(at(0)));
        store.save_plan(&repository, plan, None).unwrap();
        let mut plan = store
            .plan(&repository, &PlanId::new("p1"))
            .unwrap()
            .expect("plan exists");
        plan.set_status(Status::Blocked(BlockedState {
            reason: Some(BlockReason::Record {
                target: RecordRef::context(&TopicId::new("c1")),
                note: Some("waiting for context".to_owned()),
            }),
            review_after: Some(at(100)),
        }));
        store
            .save_plan(&repository, plan, Some(Revision::FIRST))
            .unwrap();

        let mut context = ContextTopic::new(TopicId::new("c1"), "Context", "", at(0));
        store
            .save_context(&repository, context.clone(), None)
            .unwrap();
        context.set_status(Status::Blocked(BlockedState {
            reason: Some(BlockReason::Text("waiting for review".to_owned())),
            review_after: Some(at(100)),
        }));
        store
            .save_context(&repository, context, Some(Revision::FIRST))
            .unwrap();

        let filter = RecordFilter {
            review_due_by: Some(at(99)),
            ..RecordFilter::default()
        };
        assert!(store.plans(&repository, &filter).unwrap().is_empty());
        assert!(store.contexts(&repository, &filter).unwrap().is_empty());

        let due = RecordFilter {
            review_due_by: Some(at(100)),
            ..RecordFilter::default()
        };
        assert_eq!(store.plans(&repository, &due).unwrap().len(), 1);
        assert_eq!(store.contexts(&repository, &due).unwrap().len(), 1);

        let plan = store
            .plan(&repository, &PlanId::new("p1"))
            .unwrap()
            .expect("plan exists");
        assert_eq!(
            plan.meta.status.block_reason(),
            Some(&BlockReason::Record {
                target: RecordRef::context(&TopicId::new("c1")),
                note: Some("waiting for context".to_owned()),
            })
        );
        assert_eq!(plan.meta.status.review_after(), Some(at(100)));
    }

    #[test]
    fn edits_without_a_status_change_are_allowed() {
        let mut store = store();
        let repository = RepositoryKey::new("repo1");
        store
            .save_todo(
                &repository,
                Todo::new(TodoId::new("t1"), "Title", at(0)),
                None,
            )
            .unwrap();

        let mut todo = store
            .todo(&repository, &TodoId::new("t1"))
            .unwrap()
            .expect("todo exists");
        todo.set_title("Edited");
        todo.meta.touch(at(1));
        let saved = store
            .save_todo(&repository, todo, Some(Revision::FIRST))
            .unwrap();

        assert_eq!(saved.revision.get(), 2);
        assert_eq!(saved.meta.title, "Edited");
        assert_eq!(saved.meta.status, Status::Open);
    }

    #[test]
    fn removed_records_are_hidden_unless_requested() {
        let mut store = store();
        let repository = RepositoryKey::new("repo1");
        store
            .save_todo(
                &repository,
                Todo::new(TodoId::new("t1"), "Title", at(0)),
                None,
            )
            .unwrap();

        let mut todo = store
            .todo(&repository, &TodoId::new("t1"))
            .unwrap()
            .expect("todo exists");
        todo.meta.mark_removed(at(1));
        store
            .save_todo(&repository, todo, Some(Revision::FIRST))
            .unwrap();

        assert!(
            store
                .todos(&repository, &RecordFilter::default())
                .unwrap()
                .is_empty()
        );
        let all = store
            .todos(
                &repository,
                &RecordFilter {
                    include_removed: true,
                    ..RecordFilter::default()
                },
            )
            .unwrap();
        assert_eq!(all.len(), 1);
        assert!(all[0].is_removed());
    }

    #[test]
    fn completed_records_remain_in_default_lists() {
        let mut store = store();
        let repository = RepositoryKey::new("repo1");
        let mut active = Todo::new(TodoId::new("t1"), "Title", at(0));
        active.set_status(Status::Active);
        store.save_todo(&repository, active, None).unwrap();

        let mut todo = store
            .todo(&repository, &TodoId::new("t1"))
            .unwrap()
            .expect("todo exists");
        todo.meta.mark_completed(at(1));
        todo.set_verification(Some("verified".to_owned()));
        store
            .save_todo(&repository, todo, Some(Revision::FIRST))
            .unwrap();

        let todos = store.todos(&repository, &RecordFilter::default()).unwrap();
        assert_eq!(todos.len(), 1);
        assert!(todos[0].meta.status.is_completed());
    }

    #[test]
    fn link_history_tracks_removal_and_re_add() {
        let mut store = store();
        let repository = RepositoryKey::new("repo1");
        let source = RecordRef::plan(&PlanId::new("p1"));
        let target = RecordRef::todo(&TodoId::new("t1"));
        let link_id = LinkId::derive(&repository, &source, &target, LinkType::References);
        let mut link = Link {
            link_id,
            revision: Revision::FIRST,
            status: Status::Active,
            source: source.clone(),
            target: target.clone(),
            link_type: LinkType::References,
            created_at: at(0),
            updated_at: at(0),
            started_at: Some(at(0)),
        };
        store.save_link(&repository, link.clone(), None).unwrap();
        assert_eq!(store.links_from(&repository, &source).unwrap().len(), 1);

        link.status = Status::terminal(at(1), TerminalReason::Removed);
        link.updated_at = at(1);
        let removed = store
            .save_link(&repository, link, Some(Revision::FIRST))
            .unwrap();
        assert_eq!(removed.revision.get(), 2);
        assert!(store.links_from(&repository, &source).unwrap().is_empty());
        assert!(store.links_to(&repository, &target).unwrap().is_empty());

        let mut restored = removed;
        restored.status = Status::Active;
        restored.updated_at = at(2);
        let restored = store
            .save_link(
                &repository,
                restored,
                Some(Revision::new(2).expect("valid revision")),
            )
            .unwrap();
        assert_eq!(restored.revision.get(), 3);
        assert_eq!(store.links_from(&repository, &source).unwrap().len(), 1);
    }

    #[test]
    fn file_backed_store_persists_across_reopen() {
        let path = std::env::temp_dir().join(format!(
            "repository-state-store-{}.sqlite3",
            std::process::id()
        ));
        let cleanup = || {
            let _ = std::fs::remove_file(&path);
            let _ = std::fs::remove_file(format!("{}-wal", path.display()));
            let _ = std::fs::remove_file(format!("{}-shm", path.display()));
        };
        cleanup();

        let repository = RepositoryKey::new("repo1");
        {
            let mut store = SqliteStore::open(&path).expect("store opens");
            store
                .save_todo(
                    &repository,
                    Todo::new(TodoId::new("t1"), "Persisted", at(0)),
                    None,
                )
                .unwrap();
        }
        {
            let store = SqliteStore::open(&path).expect("store reopens");
            let todo = store
                .todo(&repository, &TodoId::new("t1"))
                .unwrap()
                .expect("todo exists");
            assert_eq!(todo.meta.title, "Persisted");
        }

        cleanup();
    }

    #[test]
    fn change_feed_records_lifecycle_actions() {
        let mut store = store();
        let repository = RepositoryKey::new("repo1");
        store
            .save_todo(
                &repository,
                Todo::new(TodoId::new("t1"), "Title", at(0)),
                None,
            )
            .unwrap();

        let mut todo = store
            .todo(&repository, &TodoId::new("t1"))
            .unwrap()
            .expect("todo exists");
        todo.set_title("Edited");
        todo.meta.touch(at(1));
        store
            .save_todo(&repository, todo, Some(Revision::FIRST))
            .unwrap();

        let mut todo = store
            .todo(&repository, &TodoId::new("t1"))
            .unwrap()
            .expect("todo exists");
        todo.set_status(Status::Active);
        todo.meta.set_started_at(Some(at(2)));
        todo.meta.touch(at(2));
        store
            .save_todo(
                &repository,
                todo,
                Some(Revision::new(2).expect("valid revision")),
            )
            .unwrap();

        let mut todo = store
            .todo(&repository, &TodoId::new("t1"))
            .unwrap()
            .expect("todo exists");
        todo.meta.mark_removed(at(3));
        store
            .save_todo(
                &repository,
                todo,
                Some(Revision::new(3).expect("valid revision")),
            )
            .unwrap();

        let mut todo = store
            .todo(&repository, &TodoId::new("t1"))
            .unwrap()
            .expect("todo exists");
        todo.set_status(Status::Open);
        todo.meta.touch(at(4));
        store
            .save_todo(
                &repository,
                todo,
                Some(Revision::new(4).expect("valid revision")),
            )
            .unwrap();

        let actions: Vec<String> = store
            .connection
            .prepare("SELECT action FROM changes ORDER BY change_id")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(
            actions,
            vec!["create", "edit", "start", "remove", "restore"]
        );
    }

    #[test]
    fn imports_exact_revisions_without_transition_checks_and_is_idempotent() {
        let mut store = store();
        let repository = RepositoryKey::new("repo1");
        let mut open = Todo::new(TodoId::new("t1"), "Title", at(0));
        open.revision = Revision::FIRST;
        let mut completed = open.clone();
        completed.revision = Revision::new(2).expect("valid revision");
        completed.set_status(Status::terminal(at(1), TerminalReason::Completed));
        completed.set_verification(Some("ok".to_owned()));
        completed.meta.touch(at(1));

        let create = ChangeAction::Create;
        let complete = ChangeAction::Complete;
        let snapshots = vec![
            ImportSnapshot::Todo {
                repository: &repository,
                record: &open,
            },
            ImportSnapshot::Todo {
                repository: &repository,
                record: &completed,
            },
        ];
        let changes = vec![
            ImportChange {
                repository: &repository,
                domain: LinkDomain::Todo,
                record_id: "t1",
                revision: Revision::FIRST,
                action: &create,
                occurred_at: at(0),
            },
            ImportChange {
                repository: &repository,
                domain: LinkDomain::Todo,
                record_id: "t1",
                revision: Revision::new(2).expect("valid revision"),
                action: &complete,
                occurred_at: at(1),
            },
        ];

        let summary = store
            .import(snapshots.clone(), changes.clone())
            .expect("import succeeds");
        assert_eq!(summary.repositories, 1);
        assert_eq!(summary.snapshots, 2);
        assert_eq!(summary.changes, 2);

        let current = store
            .todo(&repository, &TodoId::new("t1"))
            .unwrap()
            .expect("todo exists");
        assert_eq!(current.revision.get(), 2);
        assert!(current.meta.status.is_completed());

        let rows: Vec<(String, String)> = store
            .connection
            .prepare("SELECT action, occurred_at FROM changes ORDER BY change_id")
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(rows[0].0, "create");
        assert_eq!(rows[1].0, "complete");
        assert_eq!(rows[0].1, format_time(at(0)));

        let again = store
            .import(snapshots, changes)
            .expect("repeat import succeeds");
        assert_eq!(again.snapshots, 0);
        assert_eq!(again.skipped_snapshots, 2);
        assert_eq!(again.changes, 0);
        assert_eq!(again.skipped_changes, 2);
    }

    #[test]
    fn migrates_v1_terminal_statuses_and_plan_steps() {
        const V1_SCHEMA: &str = r#"
            CREATE TABLE schema_migrations (version INTEGER PRIMARY KEY, applied_at TEXT NOT NULL);
            CREATE TABLE repositories (
                repository_id INTEGER PRIMARY KEY,
                repository_key TEXT NOT NULL UNIQUE,
                origin_url TEXT,
                superseded_by INTEGER,
                created_at TEXT NOT NULL
            );
            CREATE TABLE todo_snapshots (
                repository_id INTEGER NOT NULL, todo_id TEXT NOT NULL, revision INTEGER NOT NULL,
                title TEXT NOT NULL, description TEXT NOT NULL, status TEXT NOT NULL,
                owner TEXT, sort_order INTEGER NOT NULL, verification TEXT,
                blocking_reason TEXT, review_after TEXT, tags_json TEXT NOT NULL,
                created_at TEXT NOT NULL, updated_at TEXT NOT NULL, started_at TEXT,
                completed_at TEXT,
                PRIMARY KEY (repository_id, todo_id, revision)
            );
            CREATE TABLE context_topic_snapshots (
                repository_id INTEGER NOT NULL, topic_id TEXT NOT NULL, revision INTEGER NOT NULL,
                title TEXT NOT NULL, description TEXT NOT NULL, sections_json TEXT NOT NULL,
                tags_json TEXT NOT NULL, status TEXT NOT NULL, created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL, started_at TEXT, completed_at TEXT,
                PRIMARY KEY (repository_id, topic_id, revision)
            );
            CREATE TABLE plan_snapshots (
                repository_id INTEGER NOT NULL, plan_id TEXT NOT NULL, revision INTEGER NOT NULL,
                title TEXT NOT NULL, description TEXT NOT NULL, mode TEXT NOT NULL, owner TEXT,
                steps_json TEXT NOT NULL, tags_json TEXT NOT NULL, status TEXT NOT NULL,
                blocking_reason TEXT, cancellation_reason TEXT, verification TEXT,
                created_at TEXT NOT NULL, updated_at TEXT NOT NULL, started_at TEXT,
                completed_at TEXT,
                PRIMARY KEY (repository_id, plan_id, revision)
            );
            CREATE TABLE link_snapshots (
                repository_id INTEGER NOT NULL, link_id TEXT NOT NULL, revision INTEGER NOT NULL,
                status TEXT NOT NULL, source_domain TEXT NOT NULL, source_id TEXT NOT NULL,
                target_domain TEXT NOT NULL, target_id TEXT NOT NULL,
                link_type TEXT NOT NULL, created_at TEXT NOT NULL, updated_at TEXT NOT NULL,
                started_at TEXT, completed_at TEXT,
                PRIMARY KEY (repository_id, link_id, revision)
            );
        "#;

        let connection = Connection::open_in_memory().unwrap();
        connection.execute_batch(V1_SCHEMA).unwrap();
        connection
            .execute(
                "INSERT INTO schema_migrations VALUES (1, ?1)",
                [format_time(at(0))],
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO repositories VALUES (1, 'repo1', NULL, NULL, ?1)",
                [format_time(at(0))],
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO todo_snapshots VALUES (
                    ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16
                )",
                params![
                    1,
                    "t1",
                    1,
                    "Todo",
                    "",
                    "completed",
                    Option::<String>::None,
                    0,
                    "verified",
                    Option::<String>::None,
                    Option::<String>::None,
                    "[]",
                    format_time(at(0)),
                    format_time(at(1)),
                    Option::<String>::None,
                    format_time(at(1)),
                ],
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO context_topic_snapshots VALUES (
                    ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12
                )",
                params![
                    1,
                    "c1",
                    1,
                    "Context",
                    "",
                    "[]",
                    "[]",
                    "removed",
                    format_time(at(0)),
                    format_time(at(1)),
                    Option::<String>::None,
                    format_time(at(1)),
                ],
            )
            .unwrap();
        let steps = serde_json::json!([{
            "id": "s1",
            "title": "Step",
            "description": "Do it",
            "status": "completed",
            "verification": "verified",
            "created_at": format_time(at(0)),
            "updated_at": format_time(at(1)),
            "started_at": format_time(at(0)),
            "completed_at": format_time(at(1))
        }]);
        connection
            .execute(
                "INSERT INTO plan_snapshots VALUES (
                    ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17
                )",
                params![
                    1,
                    "p1",
                    1,
                    "Plan",
                    "Objective",
                    "explicit",
                    Option::<String>::None,
                    steps.to_string(),
                    "[]",
                    "completed",
                    Option::<String>::None,
                    Option::<String>::None,
                    "verified",
                    format_time(at(0)),
                    format_time(at(1)),
                    format_time(at(0)),
                    format_time(at(1)),
                ],
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO link_snapshots VALUES (
                    ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13
                )",
                params![
                    1,
                    "l1",
                    1,
                    "removed",
                    "plan",
                    "p1",
                    "todo",
                    "t1",
                    "references",
                    format_time(at(0)),
                    format_time(at(1)),
                    format_time(at(0)),
                    format_time(at(1)),
                ],
            )
            .unwrap();

        migrate_v1_to_v2(&connection).unwrap();
        migrate_v2_to_v3(&connection).unwrap();
        migrate_v3_to_v4(&connection).unwrap();

        let version: i64 = connection
            .query_row("SELECT MAX(version) FROM schema_migrations", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(version, 4);

        let has_actor: bool = connection
            .query_row(
                "SELECT EXISTS(
                    SELECT 1 FROM pragma_table_info('changes') WHERE name = 'actor'
                )",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(!has_actor);

        let todo: (String, Option<String>, Option<String>) = connection
            .query_row(
                "SELECT status, terminal_at, terminal_reason FROM todo_snapshots",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!(todo.0, "terminal");
        assert_eq!(todo.1.as_deref(), Some(format_time(at(1)).as_str()));
        assert_eq!(todo.2.as_deref(), Some("completed"));

        let context: (String, Option<String>) = connection
            .query_row(
                "SELECT status, terminal_reason FROM context_topic_snapshots",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(context, ("terminal".to_owned(), Some("removed".to_owned())));

        let steps_json: String = connection
            .query_row("SELECT steps_json FROM plan_snapshots", [], |row| {
                row.get(0)
            })
            .unwrap();
        let steps: Vec<PlanStep> = serde_json::from_str(&steps_json).unwrap();
        assert!(steps[0].meta.status.is_completed());
        assert_eq!(steps[0].meta.terminal_at(), Some(at(1)));

        let link: (String, Option<String>) = connection
            .query_row(
                "SELECT status, terminal_reason FROM link_snapshots",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(link, ("terminal".to_owned(), Some("removed".to_owned())));
    }

    #[test]
    fn migrates_v2_changes_without_actor() {
        let connection = Connection::open_in_memory().unwrap();
        connection
            .execute_batch(
                "CREATE TABLE schema_migrations (
                    version INTEGER PRIMARY KEY,
                    applied_at TEXT NOT NULL
                );
                CREATE TABLE changes (
                    change_id INTEGER PRIMARY KEY AUTOINCREMENT,
                    repository_id INTEGER NOT NULL,
                    domain TEXT NOT NULL,
                    record_id TEXT NOT NULL,
                    record_revision INTEGER NOT NULL,
                    action TEXT NOT NULL,
                    actor TEXT NOT NULL,
                    occurred_at TEXT NOT NULL
                );
                INSERT INTO schema_migrations VALUES (2, '2026-01-01T00:00:00Z');
                INSERT INTO changes (
                    repository_id, domain, record_id, record_revision, action, actor, occurred_at
                ) VALUES (1, 'todo', 't1', 1, 'create', 'agent', '2026-01-01T00:00:00Z');",
            )
            .unwrap();

        migrate_v2_to_v3(&connection).unwrap();

        let version: i64 = connection
            .query_row("SELECT MAX(version) FROM schema_migrations", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(version, 3);
        let has_actor: bool = connection
            .query_row(
                "SELECT EXISTS(
                    SELECT 1 FROM pragma_table_info('changes') WHERE name = 'actor'
                )",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(!has_actor);
        let change: (String, String) = connection
            .query_row("SELECT record_id, action FROM changes", [], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .unwrap();
        assert_eq!(change, ("t1".to_owned(), "create".to_owned()));
    }
}
