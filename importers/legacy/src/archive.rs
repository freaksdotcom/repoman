use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};

use repo_state_tools::domain::{
    ChangeAction, ContextTopic, Link, LinkDomain, LinkId, Plan, RecordRef, RepositoryKey, Revision,
    Status, Todo,
};

use crate::error::ImportError;
use crate::mapping::{self, LegacyLink};

/// One row from the legacy `events` table.
#[derive(Debug, Clone)]
pub struct LegacyEvent {
    pub id: String,
    pub event_type: String,
    pub stream: String,
    pub correlation_id: Option<String>,
    pub from_agent: String,
    pub metadata_json: String,
    pub created_at: String,
    pub hlc: Option<String>,
    pub origin_replica: Option<String>,
    pub origin_seq: Option<i64>,
    pub body: String,
}

/// One imported snapshot tagged with its repository key.
#[derive(Debug, Serialize)]
pub struct ImportedRecord<T> {
    pub repository_key: String,
    pub current: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub original: Option<OriginalRecord>,
    pub record: T,
}

/// Original legacy event envelope and body used by `--compare`.
#[derive(Debug, Clone, Serialize)]
pub struct OriginalRecord {
    pub event_id: String,
    pub event_type: String,
    pub stream: String,
    pub correlation_id: Option<String>,
    pub from_agent: String,
    pub created_at: String,
    pub hlc: Option<String>,
    pub origin_replica: Option<String>,
    pub origin_seq: Option<i64>,
    pub metadata: serde_json::Value,
    pub body: serde_json::Value,
}

impl OriginalRecord {
    fn from_event(event: &LegacyEvent, body: serde_json::Value) -> Self {
        Self {
            event_id: event.id.clone(),
            event_type: event.event_type.clone(),
            stream: event.stream.clone(),
            correlation_id: event.correlation_id.clone(),
            from_agent: event.from_agent.clone(),
            created_at: event.created_at.clone(),
            hlc: event.hlc.clone(),
            origin_replica: event.origin_replica.clone(),
            origin_seq: event.origin_seq,
            metadata: serde_json::from_str(&event.metadata_json).unwrap_or(serde_json::Value::Null),
            body,
        }
    }
}

/// In-memory result of reading a legacy archive.
#[derive(Debug, Serialize)]
pub struct ImportedArchive {
    pub source: String,
    pub filter: Vec<String>,
    pub event_count: usize,
    pub todo_events: usize,
    pub plan_events: usize,
    pub context_events: usize,
    pub other_events: usize,
    pub repositories: Vec<String>,
    pub changes: Vec<ImportedChange>,
    pub todos: Vec<ImportedRecord<Todo>>,
    pub plans: Vec<ImportedRecord<Plan>>,
    pub contexts: Vec<ImportedRecord<ContextTopic>>,
    pub links: Vec<ImportedRecord<Link>>,
}

/// Record types to include in the imported output.
#[derive(Debug, Clone, Copy)]
pub struct Selection {
    pub todo: bool,
    pub context: bool,
    pub plan: bool,
    pub link: bool,
}

/// Options that control how much data the importer builds.
#[derive(Debug, Clone, Copy)]
pub struct ImportOptions {
    pub selection: Selection,
    pub include_original: bool,
}

impl Selection {
    /// Includes every record type.
    pub const fn all() -> Self {
        Self {
            todo: true,
            context: true,
            plan: true,
            link: true,
        }
    }

    /// Returns true when every record type is selected.
    pub const fn is_all(self) -> bool {
        self.todo && self.context && self.plan && self.link
    }

    /// Returns the selected labels in display order.
    pub fn labels(self) -> Vec<String> {
        let mut labels = Vec::new();
        if self.todo {
            labels.push("todo".to_owned());
        }
        if self.context {
            labels.push("context".to_owned());
        }
        if self.plan {
            labels.push("plan".to_owned());
        }
        if self.link {
            labels.push("link".to_owned());
        }
        labels
    }
}

/// One row of the in-memory change feed.
#[derive(Debug, Serialize)]
pub struct ImportedChange {
    pub change_id: u64,
    pub repository_key: String,
    pub domain: String,
    pub record_id: String,
    pub record_revision: u32,
    pub action: ChangeAction,
    pub actor: String,
    pub occurred_at: DateTime<Utc>,
    pub legacy_event_id: String,
}

impl ImportedArchive {
    /// Number of distinct todo records by repository.
    pub fn todo_record_count(&self) -> usize {
        self.todos
            .iter()
            .map(|record| {
                (
                    record.repository_key.as_str(),
                    record.record.meta.id.as_str(),
                )
            })
            .collect::<HashSet<_>>()
            .len()
    }

    /// Number of distinct plan records by repository.
    pub fn plan_record_count(&self) -> usize {
        self.plans
            .iter()
            .map(|record| {
                (
                    record.repository_key.as_str(),
                    record.record.meta.id.as_str(),
                )
            })
            .collect::<HashSet<_>>()
            .len()
    }

    /// Number of distinct context records by repository.
    pub fn context_record_count(&self) -> usize {
        self.contexts
            .iter()
            .map(|record| {
                (
                    record.repository_key.as_str(),
                    record.record.meta.id.as_str(),
                )
            })
            .collect::<HashSet<_>>()
            .len()
    }
}

#[derive(Debug, Clone, Copy, Eq, PartialEq, Ord, PartialOrd, Hash)]
enum Domain {
    Todo,
    Context,
    Plan,
}

impl Domain {
    fn as_str(self) -> &'static str {
        match self {
            Self::Todo => "todo",
            Self::Context => "context",
            Self::Plan => "plan",
        }
    }
}

#[derive(Debug, Clone, Eq, PartialEq, Ord, PartialOrd, Hash)]
struct RecordKey {
    repository_key: String,
    domain: Domain,
    record_id: String,
}

struct LatestRecord {
    repository_key: String,
    domain: Domain,
    record_id: String,
    updated_at: DateTime<Utc>,
    links: Vec<LegacyLink>,
    event: LegacyEvent,
}

#[derive(Debug, Deserialize)]
struct EventMetadata {
    repository_key: String,
    #[serde(default)]
    action: Option<String>,
}

#[derive(Debug, Deserialize)]
struct BodyId {
    id: String,
}

/// Reads a palace directory or direct database path into memory.
pub fn read_path(path: &Path, options: ImportOptions) -> Result<ImportedArchive, ImportError> {
    let db_path = if path.is_dir() {
        path.join("logstream.sqlite3")
    } else {
        path.to_path_buf()
    };
    let (_temp, copy) = copy_to_temp(&db_path)?;
    let connection = Connection::open(&copy)?;
    read_connection(&connection, db_path.display().to_string(), options)
}

struct TempSource {
    dir: PathBuf,
}

impl Drop for TempSource {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn copy_to_temp(db_path: &Path) -> Result<(TempSource, PathBuf), ImportError> {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!("legacy-importer-{}-{nonce}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    let file_name = db_path
        .file_name()
        .unwrap_or_else(|| std::ffi::OsStr::new("logstream.sqlite3"));
    let copy = dir.join(file_name);
    std::fs::copy(db_path, &copy)?;
    for suffix in ["-wal", "-shm"] {
        let sidecar = PathBuf::from(format!("{}{suffix}", db_path.display()));
        if sidecar.exists() {
            let dest = PathBuf::from(format!("{}{suffix}", copy.display()));
            std::fs::copy(&sidecar, &dest)?;
        }
    }
    Ok((TempSource { dir }, copy))
}

/// Reads an already-open connection into memory.
pub fn read_connection(
    connection: &Connection,
    source: String,
    options: ImportOptions,
) -> Result<ImportedArchive, ImportError> {
    let events = read_events(connection)?;
    build_archive(events, source, options)
}

fn read_events(connection: &Connection) -> Result<Vec<LegacyEvent>, ImportError> {
    let mut statement = connection.prepare(
        "SELECT id, type, stream, correlation_id, from_agent, metadata_json, created_at, hlc, origin_replica, origin_seq, body FROM events",
    )?;
    let rows = statement.query_map([], |row| {
        Ok(LegacyEvent {
            id: row.get(0)?,
            event_type: row.get(1)?,
            stream: row.get(2)?,
            correlation_id: row.get(3)?,
            from_agent: row.get(4)?,
            metadata_json: row.get(5)?,
            created_at: row.get(6)?,
            hlc: row.get(7)?,
            origin_replica: row.get(8)?,
            origin_seq: row.get(9)?,
            body: row.get(10)?,
        })
    })?;
    let mut events = Vec::new();
    for row in rows {
        events.push(row?);
    }
    Ok(events)
}

fn build_archive(
    events: Vec<LegacyEvent>,
    source: String,
    options: ImportOptions,
) -> Result<ImportedArchive, ImportError> {
    let selection = options.selection;
    let mut todo_events = 0;
    let mut plan_events = 0;
    let mut context_events = 0;
    let mut other_events = 0;
    let mut repositories = BTreeSet::new();
    let mut groups: BTreeMap<RecordKey, Vec<LegacyEvent>> = BTreeMap::new();

    for event in events {
        let Some(domain) = event_domain(&event.event_type) else {
            other_events += 1;
            continue;
        };
        let metadata: EventMetadata = serde_json::from_str(&event.metadata_json)?;
        let record_id = record_id(&event)?;
        let expected_stream = format!("/repository/{}", metadata.repository_key);
        if !event.stream.ends_with(&expected_stream) {
            return Err(ImportError::invalid(
                &event.id,
                format!(
                    "stream {:?} does not match repository key {:?}",
                    event.stream, metadata.repository_key
                ),
            ));
        }
        repositories.insert(metadata.repository_key.clone());
        match domain {
            Domain::Todo => todo_events += 1,
            Domain::Context => context_events += 1,
            Domain::Plan => plan_events += 1,
        }
        groups
            .entry(RecordKey {
                repository_key: metadata.repository_key,
                domain,
                record_id,
            })
            .or_default()
            .push(event);
    }

    let mut todos = Vec::new();
    let mut plans = Vec::new();
    let mut contexts = Vec::new();
    let mut latest: HashMap<RecordKey, LatestRecord> = HashMap::new();
    let mut changes = Vec::new();

    for (key, mut events) in groups {
        events.sort_by_key(event_order);
        let total = events.len();
        for (index, event) in events.iter().enumerate() {
            let revision = Revision::new((index + 1) as u32)
                .ok_or_else(|| ImportError::invalid(&event.id, "revision overflow"))?;
            let metadata: EventMetadata = serde_json::from_str(&event.metadata_json)?;
            let occurred_at = mapping::parse_time(&event.created_at, &event.id)?;
            let original = if options.include_original {
                let body = serde_json::from_str(&event.body).unwrap_or(serde_json::Value::Null);
                Some(OriginalRecord::from_event(event, body))
            } else {
                None
            };
            if selected_domain(key.domain, selection) {
                changes.push(ImportedChange {
                    change_id: 0,
                    repository_key: key.repository_key.clone(),
                    domain: key.domain.as_str().to_owned(),
                    record_id: key.record_id.clone(),
                    record_revision: revision.get(),
                    action: mapping::change_action(metadata.action.as_deref()),
                    actor: event.from_agent.clone(),
                    occurred_at,
                    legacy_event_id: event.id.clone(),
                });
            }
            match key.domain {
                Domain::Todo => {
                    let (todo, links) = mapping::map_todo(event, revision)?;
                    if selection.link && index + 1 == total {
                        latest.insert(
                            key.clone(),
                            LatestRecord {
                                repository_key: key.repository_key.clone(),
                                domain: key.domain,
                                record_id: key.record_id.clone(),
                                updated_at: todo.meta.updated_at,
                                links,
                                event: event.clone(),
                            },
                        );
                    }
                    if selection.todo {
                        todos.push(ImportedRecord {
                            repository_key: key.repository_key.clone(),
                            current: index + 1 == total,
                            original: original.clone(),
                            record: todo,
                        });
                    }
                }
                Domain::Context => {
                    let (context, links) = mapping::map_context(event, revision)?;
                    if selection.link && index + 1 == total {
                        latest.insert(
                            key.clone(),
                            LatestRecord {
                                repository_key: key.repository_key.clone(),
                                domain: key.domain,
                                record_id: key.record_id.clone(),
                                updated_at: context.meta.updated_at,
                                links,
                                event: event.clone(),
                            },
                        );
                    }
                    if selection.context {
                        contexts.push(ImportedRecord {
                            repository_key: key.repository_key.clone(),
                            current: index + 1 == total,
                            original: original.clone(),
                            record: context,
                        });
                    }
                }
                Domain::Plan => {
                    let (plan, links) = mapping::map_plan(event, revision)?;
                    if selection.link && index + 1 == total {
                        latest.insert(
                            key.clone(),
                            LatestRecord {
                                repository_key: key.repository_key.clone(),
                                domain: key.domain,
                                record_id: key.record_id.clone(),
                                updated_at: plan.meta.updated_at,
                                links,
                                event: event.clone(),
                            },
                        );
                    }
                    if selection.plan {
                        plans.push(ImportedRecord {
                            repository_key: key.repository_key.clone(),
                            current: index + 1 == total,
                            original: original.clone(),
                            record: plan,
                        });
                    }
                }
            }
        }
    }

    let mut links = Vec::new();
    let mut seen = HashSet::new();
    for latest in latest.values() {
        let source_domain = match latest.domain {
            Domain::Todo => LinkDomain::Todo,
            Domain::Context => LinkDomain::Context,
            Domain::Plan => LinkDomain::Plan,
        };
        let source = RecordRef::new(source_domain, latest.record_id.clone());
        let repository_key = RepositoryKey::new(latest.repository_key.clone());
        for legacy in &latest.links {
            let target_domain = mapping::link_domain(&legacy.target.kind, &latest.event.id)?;
            let link_type = mapping::link_type(&legacy.link_type, &latest.event.id)?;
            let target = RecordRef::new(target_domain, legacy.target.id.clone());
            let link_id = LinkId::derive(&repository_key, &source, &target, link_type);
            if !seen.insert(link_id.clone()) {
                continue;
            }
            let at = latest.updated_at;
            links.push(ImportedRecord {
                repository_key: latest.repository_key.clone(),
                current: true,
                original: if options.include_original {
                    let body = serde_json::to_value(legacy).unwrap_or(serde_json::Value::Null);
                    Some(OriginalRecord::from_event(&latest.event, body))
                } else {
                    None
                },
                record: Link {
                    link_id,
                    revision: Revision::FIRST,
                    status: Status::Active,
                    source: source.clone(),
                    target,
                    link_type,
                    created_at: at,
                    updated_at: at,
                    started_at: Some(at),
                    completed_at: None,
                },
            });
        }
    }
    links.sort_by(|left, right| {
        left.repository_key
            .cmp(&right.repository_key)
            .then_with(|| {
                left.record
                    .link_id
                    .as_str()
                    .cmp(right.record.link_id.as_str())
            })
    });

    changes.sort_by(|left, right| {
        left.occurred_at
            .cmp(&right.occurred_at)
            .then_with(|| left.legacy_event_id.cmp(&right.legacy_event_id))
    });
    for (index, change) in changes.iter_mut().enumerate() {
        change.change_id = (index + 1) as u64;
    }

    Ok(ImportedArchive {
        source,
        filter: selection.labels(),
        event_count: todo_events + plan_events + context_events + other_events,
        todo_events,
        plan_events,
        context_events,
        other_events,
        repositories: repositories.into_iter().collect(),
        changes,
        todos,
        plans,
        contexts,
        links,
    })
}

fn event_domain(event_type: &str) -> Option<Domain> {
    match event_type {
        "todo.state" => Some(Domain::Todo),
        "context.state" => Some(Domain::Context),
        "plan.state" => Some(Domain::Plan),
        _ => None,
    }
}

fn selected_domain(domain: Domain, selection: Selection) -> bool {
    match domain {
        Domain::Todo => selection.todo,
        Domain::Context => selection.context,
        Domain::Plan => selection.plan,
    }
}

fn record_id(event: &LegacyEvent) -> Result<String, ImportError> {
    let body: BodyId = serde_json::from_str(&event.body)?;
    if let Some(correlation_id) = &event.correlation_id
        && correlation_id != &body.id
    {
        return Err(ImportError::invalid(
            &event.id,
            format!(
                "body id {:?} does not match correlation id {:?}",
                body.id, correlation_id
            ),
        ));
    }
    Ok(body.id)
}

fn event_order(event: &LegacyEvent) -> (String, String, i64, String) {
    (
        event
            .hlc
            .clone()
            .unwrap_or_else(|| event.created_at.clone()),
        event.origin_replica.clone().unwrap_or_default(),
        event.origin_seq.unwrap_or(0),
        event.id.clone(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use repo_state_tools::domain::{ChangeAction, LinkIndex, LinkLookup, RecordTags, StepId};

    fn setup() -> Connection {
        let connection = Connection::open_in_memory().unwrap();
        connection
            .execute_batch(
                "CREATE TABLE events (
                    id TEXT PRIMARY KEY,
                    type TEXT NOT NULL,
                    stream TEXT NOT NULL,
                    correlation_id TEXT,
                    from_agent TEXT NOT NULL,
                    metadata_json TEXT NOT NULL DEFAULT '{}',
                    created_at TEXT NOT NULL,
                    hlc TEXT,
                    origin_replica TEXT,
                    origin_seq INTEGER,
                    body TEXT NOT NULL DEFAULT ''
                );",
            )
            .unwrap();
        connection
    }

    fn all_options() -> ImportOptions {
        ImportOptions {
            selection: Selection::all(),
            include_original: false,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn insert_event(
        connection: &Connection,
        id: &str,
        event_type: &str,
        repository_key: &str,
        record_id: &str,
        created_at: &str,
        action: &str,
        body: &serde_json::Value,
    ) {
        let stream = format!(
            "{}/repository/{}",
            event_type.split('.').next().unwrap_or("event"),
            repository_key
        );
        connection
            .execute(
                "INSERT INTO events (id, type, stream, correlation_id, from_agent, metadata_json, created_at, hlc, origin_replica, origin_seq, body)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                rusqlite::params![
                    id,
                    event_type,
                    stream,
                    record_id,
                    "agent",
                    serde_json::json!({ "repository_key": repository_key, "action": action })
                        .to_string(),
                    created_at,
                    created_at,
                    "rep",
                    1_i64,
                    body.to_string(),
                ],
            )
            .unwrap();
    }

    #[test]
    fn reads_a_todo_event() {
        let connection = setup();
        let body = serde_json::json!({
            "id": "t1",
            "title": "Title",
            "description": "Details",
            "status": "open",
            "owner": "root",
            "tags": ["a"],
            "order": 3,
            "verification": null,
            "blocking_reason": null,
            "review_after": null,
            "created_at": "2026-08-14T00:00:00Z",
            "updated_at": "2026-08-14T01:00:00Z",
            "completed_at": null,
            "removed_at": null,
            "links": []
        });
        insert_event(
            &connection,
            "e1",
            "todo.state",
            "repo1",
            "t1",
            "2026-08-14T00:00:00Z",
            "add",
            &body,
        );

        let archive = read_connection(&connection, "test".to_owned(), all_options()).unwrap();
        assert_eq!(archive.todos.len(), 1);
        let todo = &archive.todos[0].record;
        assert_eq!(todo.meta.id.as_str(), "t1");
        assert_eq!(todo.meta.title, "Title");
        assert_eq!(todo.description(), "Details");
        assert_eq!(todo.meta.status, Status::Open);
        assert_eq!(todo.revision.get(), 1);
        assert_eq!(todo.tags(), ["a"]);
        assert_eq!(archive.changes.len(), 1);
        let change = &archive.changes[0];
        assert_eq!(change.action, ChangeAction::Create);
        assert_eq!(change.actor, "agent");
        assert_eq!(change.record_revision, 1);
        assert_eq!(change.legacy_event_id, "e1");
    }

    #[test]
    fn reads_context_and_plan_with_links() {
        let connection = setup();
        let context_body = serde_json::json!({
            "id": "c1",
            "content": "# Topic\n\nFirst paragraph.\n\n## Child\n\nChild body.",
            "status": "current",
            "tags": ["docs"],
            "created_at": "2026-08-14T00:00:00Z",
            "updated_at": "2026-08-14T00:00:00Z",
            "removed_at": null,
            "links": []
        });
        insert_event(
            &connection,
            "e1",
            "context.state",
            "repo1",
            "c1",
            "2026-08-14T00:00:00Z",
            "created",
            &context_body,
        );

        let plan_body = serde_json::json!({
            "id": "p1",
            "title": "Plan",
            "objective": "Ship it",
            "mode": "explicit",
            "status": "active",
            "owner": "codex",
            "tags": [],
            "links": [{"type": "references", "target": {"kind": "context", "id": "c1"}}],
            "steps": [{
                "id": "s1",
                "description": "Do the thing",
                "status": "completed",
                "verification": "tests pass",
                "created_at": "2026-08-14T00:00:00Z",
                "updated_at": "2026-08-14T01:00:00Z",
                "started_at": "2026-08-14T00:30:00Z",
                "completed_at": "2026-08-14T01:00:00Z"
            }],
            "blocking_reason": null,
            "cancellation_reason": null,
            "verification": null,
            "created_at": "2026-08-14T00:00:00Z",
            "updated_at": "2026-08-14T01:00:00Z",
            "started_at": "2026-08-14T00:00:00Z",
            "completed_at": null,
            "cancelled_at": null,
            "removed_at": null
        });
        insert_event(
            &connection,
            "e2",
            "plan.state",
            "repo1",
            "p1",
            "2026-08-14T01:00:00Z",
            "added",
            &plan_body,
        );

        let archive = read_connection(&connection, "test".to_owned(), all_options()).unwrap();
        assert_eq!(archive.contexts.len(), 1);
        let context = &archive.contexts[0].record;
        assert_eq!(context.meta.title, "Topic");
        assert_eq!(context.description(), "First paragraph.");
        assert_eq!(context.sections().len(), 1);
        assert_eq!(context.sections()[0].children().len(), 1);

        assert_eq!(archive.plans.len(), 1);
        let plan = &archive.plans[0].record;
        assert_eq!(plan.meta.title, "Plan");
        assert_eq!(plan.description(), "Ship it");
        assert_eq!(plan.steps().len(), 1);
        let step = &plan.steps()[0];
        assert_eq!(step.meta.id, StepId::new("s1"));
        assert_eq!(step.meta.title, "Do the thing");
        assert_eq!(step.description(), "Do the thing");
        assert_eq!(step.meta.status, Status::Completed);

        assert_eq!(archive.links.len(), 1);
        let link = &archive.links[0].record;
        assert_eq!(link.source.domain, LinkDomain::Plan);
        assert_eq!(link.target.domain, LinkDomain::Context);
        let index = LinkIndex::new(
            archive
                .links
                .iter()
                .filter(|record| record.repository_key == "repo1")
                .map(|record| record.record.clone()),
        );
        let plan_ref = RecordRef::new(LinkDomain::Plan, "p1");
        let context_ref = RecordRef::new(LinkDomain::Context, "c1");
        assert_eq!(index.links_from(&plan_ref).len(), 1);
        assert_eq!(index.links_to(&context_ref).len(), 1);
        assert_eq!(archive.changes.len(), 2);
        assert_eq!(archive.changes[0].action, ChangeAction::Create);
        assert_eq!(archive.changes[0].domain, "context");
        assert_eq!(archive.changes[1].domain, "plan");
    }

    #[test]
    fn filters_record_types() {
        let connection = setup();
        let todo_body = serde_json::json!({
            "id": "t1",
            "title": "Title",
            "status": "open",
            "created_at": "2026-08-14T00:00:00Z",
            "updated_at": "2026-08-14T00:00:00Z"
        });
        insert_event(
            &connection,
            "e1",
            "todo.state",
            "repo1",
            "t1",
            "2026-08-14T00:00:00Z",
            "add",
            &todo_body,
        );
        let context_body = serde_json::json!({
            "id": "c1",
            "content": "# Topic\n\nBody.",
            "status": "current",
            "created_at": "2026-08-14T00:00:00Z",
            "updated_at": "2026-08-14T00:00:00Z"
        });
        insert_event(
            &connection,
            "e2",
            "context.state",
            "repo1",
            "c1",
            "2026-08-14T00:00:00Z",
            "created",
            &context_body,
        );

        let archive = read_connection(
            &connection,
            "test".to_owned(),
            ImportOptions {
                selection: Selection {
                    todo: false,
                    context: true,
                    plan: false,
                    link: false,
                },
                include_original: false,
            },
        )
        .unwrap();

        assert!(archive.todos.is_empty());
        assert_eq!(archive.contexts.len(), 1);
        assert!(archive.plans.is_empty());
        assert!(archive.links.is_empty());
        assert_eq!(archive.changes.len(), 1);
        assert_eq!(archive.changes[0].domain, "context");
        assert_eq!(archive.filter, vec!["context"]);
    }

    #[test]
    fn compare_mode_captures_original_bodies() {
        let connection = setup();
        let body = serde_json::json!({
            "id": "t1",
            "title": "Title",
            "status": "open",
            "created_at": "2026-08-14T00:00:00Z",
            "updated_at": "2026-08-14T01:00:00Z"
        });
        insert_event(
            &connection,
            "e1",
            "todo.state",
            "repo1",
            "t1",
            "2026-08-14T00:00:00Z",
            "add",
            &body,
        );

        let archive = read_connection(
            &connection,
            "test".to_owned(),
            ImportOptions {
                selection: Selection::all(),
                include_original: true,
            },
        )
        .unwrap();

        assert_eq!(archive.todos.len(), 1);
        let todo = &archive.todos[0];
        assert!(todo.current);
        let original = todo.original.as_ref().unwrap();
        assert_eq!(original.body["title"], "Title");
        assert_eq!(original.metadata["repository_key"], "repo1");
        assert_eq!(original.from_agent, "agent");
    }
}
