//! `repository-state todo` command.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context, anyhow, bail};
use chrono::{DateTime, Utc};
use clap::{Args, Subcommand};
use repository_state_domain::{
    BlockReason, RecordInfo, RecordTags, RepositoryKey, Status, TerminalReason, Todo, TodoId,
};
use repository_state_store::{RecordFilter, RecordStore};
use repository_state_store_sqlite::{SqliteStore, diagnostics};
use serde::Serialize;

use crate::config;
use crate::output::write_stdout;
use crate::repository;

const STATUS_VALUES: &str = "draft, open, active, in_progress, blocked, waiting, deferred, completed, done, cancelled, removed, skipped, all";

/// Todo subcommands.
#[derive(Debug, Subcommand)]
pub enum TodoCommand {
    /// Read one task or list full task records.
    Read(ReadArgs),
    /// Alias for `read`.
    Show(ReadArgs),
    /// List task summaries.
    List(ReadArgs),
    /// Add a task. Not implemented yet.
    Add(StubArgs),
    /// Edit a task. Not implemented yet.
    Edit(StubArgs),
    /// Claim a task. Not implemented yet.
    Claim(StubArgs),
    /// Block a task. Not implemented yet.
    Block(StubArgs),
    /// Schedule a task as waiting. Not implemented yet.
    #[command(alias = "wait")]
    Waiting(StubArgs),
    /// Schedule a task as deferred. Not implemented yet.
    #[command(alias = "defer")]
    Deferred(StubArgs),
    /// Resume a waiting or deferred task. Not implemented yet.
    Resume(StubArgs),
    /// Complete a task. Not implemented yet.
    Done(StubArgs),
    /// Reopen a completed task. Not implemented yet.
    Reopen(StubArgs),
    /// Remove a task. Not implemented yet.
    Remove(StubArgs),
    /// Restore a removed task. Not implemented yet.
    Restore(StubArgs),
    /// Validate task history. Not implemented yet.
    Validate(StubArgs),
    /// Migrate a Markdown task. Not implemented yet.
    Migrate(StubArgs),
    /// Migrate a JSON task. Not implemented yet.
    MigrateJson(StubArgs),
}

/// Arguments shared by `read`, `show`, and `list`.
#[derive(Debug, Args, Default)]
pub struct ReadArgs {
    /// Exact task ID. Omit to list tasks.
    pub task_id: Option<String>,
    /// List tasks from every known repository.
    #[arg(long)]
    pub all_repos: bool,
    /// Filter by status. Repeat for multiple statuses.
    #[arg(long, value_name = "STATUS")]
    pub status: Vec<String>,
    /// Include scheduled records due by this RFC 3339 or English date/time.
    /// Defaults to now.
    #[arg(long, value_name = "TIMESTAMP")]
    pub due_by: Option<String>,
    /// Include done and removed tasks.
    #[arg(long)]
    pub include_archived: bool,
    /// Filter by tag.
    #[arg(long)]
    pub tag: Option<String>,
    /// Filter by owner.
    #[arg(long)]
    pub owner: Option<String>,
    /// Maximum number of tasks to return.
    #[arg(long)]
    pub limit: Option<usize>,
    /// Pagination cursor. Not implemented yet.
    #[arg(long)]
    pub cursor: Option<String>,
    /// Field projection. Not implemented yet.
    #[arg(long)]
    pub fields: Option<String>,
}

/// Arguments for commands that are parsed but not implemented yet.
#[derive(Debug, Args)]
pub struct StubArgs {
    #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
    pub args: Vec<String>,
}

enum OutputMode {
    Summary,
    Full,
}

struct Entry {
    repository_key: RepositoryKey,
    todo: Todo,
}

/// Runs a todo subcommand. A bare `todo` lists summaries.
pub fn run(
    repo: Option<PathBuf>,
    db: Option<PathBuf>,
    json: bool,
    command: Option<TodoCommand>,
) -> anyhow::Result<()> {
    match command.unwrap_or(TodoCommand::List(ReadArgs::default())) {
        TodoCommand::List(args) => run_read(repo, db, json, args, OutputMode::Summary),
        TodoCommand::Read(args) | TodoCommand::Show(args) => {
            run_read(repo, db, json, args, OutputMode::Full)
        }
        TodoCommand::Add(_) => stub("add"),
        TodoCommand::Edit(_) => stub("edit"),
        TodoCommand::Claim(_) => stub("claim"),
        TodoCommand::Block(_) => stub("block"),
        TodoCommand::Waiting(_) => stub("waiting"),
        TodoCommand::Deferred(_) => stub("deferred"),
        TodoCommand::Resume(_) => stub("resume"),
        TodoCommand::Done(_) => stub("done"),
        TodoCommand::Reopen(_) => stub("reopen"),
        TodoCommand::Remove(_) => stub("remove"),
        TodoCommand::Restore(_) => stub("restore"),
        TodoCommand::Validate(_) => stub("validate"),
        TodoCommand::Migrate(_) => stub("migrate"),
        TodoCommand::MigrateJson(_) => stub("migrate-json"),
    }
}

fn stub(command: &str) -> anyhow::Result<()> {
    bail!("todo {command} is not implemented yet")
}

fn run_read(
    repo: Option<PathBuf>,
    db: Option<PathBuf>,
    json: bool,
    args: ReadArgs,
    mode: OutputMode,
) -> anyhow::Result<()> {
    if args.cursor.is_some() || args.fields.is_some() {
        bail!("--cursor and --fields are not implemented yet");
    }
    for status in &args.status {
        validate_status(status)?;
    }
    if args.status.iter().any(|status| status == "all") && args.status.len() > 1 {
        bail!("--status all cannot be combined with other statuses");
    }
    let due_by = match args.due_by.as_deref() {
        Some(value) => parse_due_by(value)?,
        None => Utc::now(),
    };

    let database_path = match db {
        Some(path) => path,
        None => config::default_state_database_path()?,
    };
    if !database_path.exists() {
        bail!(
            "database does not exist at {}; run repository-state init",
            database_path.display()
        );
    }
    let store = SqliteStore::open(&database_path)
        .with_context(|| format!("open database {}", database_path.display()))?;

    if let Some(task_id) = args.task_id.as_deref() {
        return read_exact(&store, repo, &args, task_id);
    }

    let entries = load_entries(&store, &database_path, repo, &args)?;
    let entries = filter_entries(entries, &args, due_by);
    let entries = limit_entries(sort_entries(entries), args.limit);
    if json {
        let output = match mode {
            OutputMode::Summary => summary_json(&entries, args.all_repos)?,
            OutputMode::Full => records_json(&entries, args.all_repos)?,
        };
        write_stdout(&output)?;
    } else {
        write_stdout(&human_list(&entries, args.all_repos))?;
    }
    Ok(())
}

fn read_exact(
    store: &SqliteStore,
    repo: Option<PathBuf>,
    args: &ReadArgs,
    task_id: &str,
) -> anyhow::Result<()> {
    if args.all_repos {
        bail!("--all-repos cannot be used with an exact task read");
    }
    if args.owner.is_some() || args.limit.is_some() {
        bail!("list controls cannot be used with an exact task read");
    }
    let repository_key = resolve_repository_key(repo)?;
    let todo = store
        .todo(&repository_key, &TodoId::new(task_id))?
        .ok_or_else(|| anyhow!("task not found: {task_id}"))?;
    if !args.include_archived && todo.status().is_removed() {
        bail!("task not found: {task_id}");
    }
    write_stdout(&serde_json::to_string_pretty(&todo_record(&todo, None))?)
}

fn parse_due_by(value: &str) -> anyhow::Result<DateTime<Utc>> {
    parse_due_by_with(value, Utc::now())
}

fn parse_due_by_with(value: &str, now: DateTime<Utc>) -> anyhow::Result<DateTime<Utc>> {
    match DateTime::parse_from_rfc3339(value) {
        Ok(parsed) => Ok(parsed.with_timezone(&Utc)),
        Err(rfc_error) => interim::parse_date_string(value, now, interim::Dialect::Uk)
            .with_context(|| {
                format!(
                    "parse --due-by {value:?} as RFC 3339 ({rfc_error}) or an English date/time"
                )
            }),
    }
}

fn resolve_repository_key(repo: Option<PathBuf>) -> anyhow::Result<RepositoryKey> {
    let start = repo
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| PathBuf::from("."));
    let diagnostics = repository::diagnose_local_repository(&start);
    diagnostics.repository_key.ok_or_else(|| {
        anyhow!(
            "could not resolve repository key: {}",
            diagnostics.error.as_deref().unwrap_or("unknown error")
        )
    })
}

fn load_entries(
    store: &SqliteStore,
    database_path: &Path,
    repo: Option<PathBuf>,
    args: &ReadArgs,
) -> anyhow::Result<Vec<Entry>> {
    let filter = RecordFilter {
        include_removed: true,
        ..RecordFilter::default()
    };
    if args.all_repos {
        if repo.is_some() {
            bail!("--repo and --all-repos cannot be combined");
        }
        let diagnostics = diagnostics::diagnose(database_path)?;
        let mut entries = Vec::new();
        for repository in diagnostics.repositories {
            let repository_key = RepositoryKey::new(repository.repository_key);
            for todo in store.todos(&repository_key, &filter)? {
                entries.push(Entry {
                    repository_key: repository_key.clone(),
                    todo,
                });
            }
        }
        return Ok(entries);
    }

    let repository_key = resolve_repository_key(repo)?;
    Ok(store
        .todos(&repository_key, &filter)?
        .into_iter()
        .map(|todo| Entry {
            repository_key: repository_key.clone(),
            todo,
        })
        .collect())
}

fn filter_entries(entries: Vec<Entry>, args: &ReadArgs, due_by: DateTime<Utc>) -> Vec<Entry> {
    let explicit_status = !args.status.is_empty();
    let all_statuses = args.status.iter().any(|status| status == "all");
    entries
        .into_iter()
        .filter(|entry| {
            let todo = &entry.todo;
            let status = todo.status();
            if !args.include_archived && status.is_removed() {
                return false;
            }
            if !explicit_status && !args.include_archived && status.is_terminal() {
                return false;
            }
            if explicit_status
                && !all_statuses
                && !args
                    .status
                    .iter()
                    .any(|filter| matches_status(status, filter))
            {
                return false;
            }
            if status.review_after().is_some_and(|review| review > due_by) {
                return false;
            }
            if let Some(owner) = args.owner.as_deref()
                && todo.owner() != Some(owner)
            {
                return false;
            }
            if let Some(tag) = args.tag.as_deref()
                && !todo.tags().contains(tag)
            {
                return false;
            }
            true
        })
        .collect()
}

fn matches_status(status: &Status, filter: &str) -> bool {
    match filter {
        "draft" => matches!(status, Status::Draft),
        "open" => matches!(status, Status::Open),
        "active" | "in_progress" => matches!(status, Status::Active),
        "blocked" => status
            .blocked_state()
            .is_some_and(|state| state.review_after.is_none()),
        "waiting" | "deferred" => status.review_after().is_some(),
        "completed" | "done" => status.is_completed(),
        "cancelled" => status.is_cancelled(),
        "removed" => status.is_removed(),
        "skipped" => status.terminal_reason() == Some(TerminalReason::Skipped),
        _ => false,
    }
}

fn validate_status(status: &str) -> anyhow::Result<()> {
    if matches!(
        status,
        "draft"
            | "open"
            | "active"
            | "in_progress"
            | "blocked"
            | "waiting"
            | "deferred"
            | "completed"
            | "done"
            | "cancelled"
            | "removed"
            | "skipped"
            | "all"
    ) {
        Ok(())
    } else {
        bail!("invalid status {status:?}; expected one of: {STATUS_VALUES}")
    }
}

fn sort_entries(mut entries: Vec<Entry>) -> Vec<Entry> {
    entries.sort_by(|left, right| {
        left.repository_key
            .as_str()
            .cmp(right.repository_key.as_str())
            .then_with(|| left.todo.sort_order.cmp(&right.todo.sort_order))
            .then_with(|| left.todo.id().cmp(right.todo.id()))
    });
    entries
}

fn limit_entries(mut entries: Vec<Entry>, limit: Option<usize>) -> Vec<Entry> {
    if let Some(limit) = limit {
        entries.truncate(limit);
    }
    entries
}

fn legacy_status(status: &Status) -> &'static str {
    match status {
        Status::Draft => "draft",
        Status::Open => "open",
        Status::Active => "in_progress",
        Status::Blocked(_) if status.review_after().is_some() => "waiting",
        Status::Blocked(_) => "blocked",
        Status::Terminal(state) => match state.reason {
            TerminalReason::Completed => "done",
            TerminalReason::Cancelled => "cancelled",
            TerminalReason::Removed | TerminalReason::Skipped => "removed",
        },
    }
}

#[derive(Debug, Serialize)]
struct TodoSummary {
    id: String,
    title: String,
    status: &'static str,
    owner: Option<String>,
    review_after: Option<DateTime<Utc>>,
    updated_at: DateTime<Utc>,
    order: i64,
    tags: Vec<String>,
    links: Vec<serde_json::Value>,
    warnings: Vec<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    repository_key: Option<String>,
}

fn summary_json(entries: &[Entry], all_repos: bool) -> anyhow::Result<String> {
    let summaries = entries
        .iter()
        .map(|entry| TodoSummary {
            id: entry.todo.id().as_str().to_owned(),
            title: entry.todo.title().into_owned(),
            status: legacy_status(entry.todo.status()),
            owner: entry.todo.owner().map(ToOwned::to_owned),
            review_after: entry.todo.status().review_after(),
            updated_at: entry.todo.meta().updated_at(),
            order: entry.todo.sort_order,
            tags: entry.todo.tags().iter().cloned().collect(),
            links: Vec::new(),
            warnings: Vec::new(),
            repository_key: all_repos.then(|| entry.repository_key.as_str().to_owned()),
        })
        .collect::<Vec<_>>();
    Ok(serde_json::to_string_pretty(&summaries)?)
}

fn records_json(entries: &[Entry], all_repos: bool) -> anyhow::Result<String> {
    let records = entries
        .iter()
        .map(|entry| {
            todo_record(
                &entry.todo,
                all_repos.then_some(entry.repository_key.as_str()),
            )
        })
        .collect::<Vec<_>>();
    Ok(serde_json::to_string_pretty(&records)?)
}

#[derive(Debug, Serialize)]
struct TodoRecord {
    id: String,
    title: String,
    description: String,
    status: &'static str,
    owner: Option<String>,
    tags: Vec<String>,
    order: i64,
    verification: Option<String>,
    blocking_reason: Option<String>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    review_after: Option<DateTime<Utc>>,
    completed_at: Option<DateTime<Utc>>,
    removed_at: Option<DateTime<Utc>>,
    links: Vec<serde_json::Value>,
    warnings: Vec<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    repository_key: Option<String>,
}

fn todo_record(todo: &Todo, repository_key: Option<&str>) -> TodoRecord {
    let status = todo.status();
    TodoRecord {
        id: todo.id().as_str().to_owned(),
        title: todo.title().into_owned(),
        description: todo.description().to_owned(),
        status: legacy_status(status),
        owner: todo.owner().map(ToOwned::to_owned),
        tags: todo.tags().iter().cloned().collect(),
        order: todo.sort_order,
        verification: todo.verification().map(ToOwned::to_owned),
        blocking_reason: blocking_reason(status),
        created_at: todo.meta().created_at(),
        updated_at: todo.meta().updated_at(),
        review_after: status.review_after(),
        completed_at: status
            .is_completed()
            .then(|| status.terminal_at())
            .flatten(),
        removed_at: status.is_removed().then(|| status.terminal_at()).flatten(),
        links: Vec::new(),
        warnings: Vec::new(),
        repository_key: repository_key.map(ToOwned::to_owned),
    }
}

fn blocking_reason(status: &Status) -> Option<String> {
    match status.block_reason()? {
        BlockReason::Text(text) => Some(text.clone()),
        BlockReason::Record { target, note } => {
            let mut value = format!("{}:{}", target.domain.as_str(), target.id);
            if let Some(note) = note {
                value.push_str(&format!(" ({note})"));
            }
            Some(value)
        }
    }
}

fn human_list(entries: &[Entry], all_repos: bool) -> String {
    if entries.is_empty() {
        return "No tasks.\n".to_owned();
    }
    let width = entries
        .iter()
        .map(|entry| legacy_status(entry.todo.status()).len())
        .max()
        .unwrap_or(0);
    let mut output = String::new();
    for entry in entries {
        let status = legacy_status(entry.todo.status());
        let owner = entry
            .todo
            .owner()
            .map(|owner| format!(" @{owner}"))
            .unwrap_or_default();
        let repository = if all_repos {
            format!("{}  ", entry.repository_key.as_str())
        } else {
            String::new()
        };
        let _ = writeln!(
            output,
            "{repository}{status:<width$}  {}  {}{owner}",
            entry.todo.id(),
            entry.todo.title()
        );
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{DateTime, Utc};
    use repository_state_domain::{BlockedState, TodoId};

    fn at(seconds: i64) -> DateTime<Utc> {
        DateTime::from_timestamp(seconds, 0).expect("valid timestamp")
    }

    fn entry(todo: Todo) -> Entry {
        Entry {
            repository_key: RepositoryKey::new("repo1"),
            todo,
        }
    }

    fn todo(id: &str, status: Status, order: i64) -> Todo {
        let mut todo = Todo::new(TodoId::new(id), id, at(0));
        todo.set_status(status);
        todo.set_sort_order(order);
        todo
    }

    #[test]
    fn default_filter_keeps_non_terminal_and_hides_future_scheduled() {
        let pending = todo("pending", Status::Open, 10);
        let mut future = todo(
            "future",
            Status::Blocked(BlockedState {
                reason: None,
                review_after: Some(at(100)),
            }),
            20,
        );
        future.set_owner(Some("alice".to_owned()));
        let mut done = todo("done", Status::Open, 30);
        done.mark_completed(at(1));
        done.set_verification(Some("verified".to_owned()));

        let entries = vec![entry(pending), entry(future), entry(done)];
        let filtered = filter_entries(entries, &ReadArgs::default(), at(50));
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].todo.id(), &TodoId::new("pending"));
    }

    #[test]
    fn due_by_includes_future_scheduled_records() {
        let future = || {
            entry(todo(
                "future",
                Status::Blocked(BlockedState {
                    reason: None,
                    review_after: Some(at(100)),
                }),
                10,
            ))
        };
        let before_due = filter_entries(vec![future()], &ReadArgs::default(), at(50));
        assert!(before_due.is_empty());
        let due = filter_entries(vec![future()], &ReadArgs::default(), at(100));
        assert_eq!(due.len(), 1);
    }

    #[test]
    fn multiple_statuses_match_a_union() {
        let entries = vec![
            entry(todo("open", Status::Open, 10)),
            entry(todo("active", Status::Active, 20)),
            entry(todo("blocked", Status::Blocked(BlockedState::new()), 30)),
        ];
        let args = ReadArgs {
            status: vec!["open".to_owned(), "active".to_owned()],
            ..ReadArgs::default()
        };
        let filtered = filter_entries(entries, &args, at(50));
        assert_eq!(
            filtered
                .iter()
                .map(|entry| entry.todo.id().as_str())
                .collect::<Vec<_>>(),
            ["open", "active"]
        );
    }

    #[test]
    fn sorts_by_order_then_id() {
        let entries = vec![
            entry(todo("b", Status::Open, 20)),
            entry(todo("a", Status::Open, 20)),
            entry(todo("c", Status::Open, 10)),
        ];
        let sorted = sort_entries(entries);
        assert_eq!(
            sorted
                .iter()
                .map(|entry| entry.todo.id().as_str())
                .collect::<Vec<_>>(),
            ["c", "a", "b"]
        );
    }

    #[test]
    fn human_output_matches_legacy_shape() {
        let mut item = todo("t1", Status::Active, 10);
        item.set_owner(Some("alice".to_owned()));
        let output = human_list(&[entry(item)], false);
        assert!(output.contains("in_progress  t1  t1 @alice"));
    }

    #[test]
    fn parses_rfc3339_due_by() {
        let parsed = parse_due_by_with("2026-01-02T03:04:05Z", at(0)).unwrap();
        assert_eq!(
            parsed,
            DateTime::parse_from_rfc3339("2026-01-02T03:04:05Z")
                .unwrap()
                .with_timezone(&Utc)
        );
    }

    #[test]
    fn parses_english_due_by() {
        let parsed = parse_due_by_with("tomorrow", at(0)).unwrap();
        assert_eq!(parsed, at(86_400));
    }

    #[test]
    fn rejects_invalid_due_by() {
        assert!(parse_due_by_with("not a date", at(0)).is_err());
    }
}
