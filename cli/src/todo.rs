//! `repository-state todo` command.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context, anyhow, bail};
use chrono::{DateTime, Utc};
use clap::{Args, Subcommand};
use repository_state_domain::{
    BlockReason, BlockedState, RecordInfo, RecordTags, RepositoryKey, Status, Tags, Todo, TodoId,
};
use repository_state_store::{RecordFilter, RecordStore};
use repository_state_store_sqlite::{SqliteStore, diagnostics};
use serde::Serialize;

use crate::output::{format_history, write_stdout};
use crate::record_ref::ReferenceKind;
use crate::store::{open_existing, resolve_record_target, resolve_repository_key};

const STATUS_VALUES: &str = "draft, open, active, blocked, completed, cancelled, removed, all";

/// Todo subcommands.
#[derive(Debug, Subcommand)]
pub enum TodoCommand {
    /// Read one task or list full task records.
    Read(ReadArgs),
    /// Alias for `read`.
    Show(ReadArgs),
    /// List task summaries.
    List(ReadArgs),
    /// Add a task.
    Add(AddArgs),
    /// Edit a task.
    Edit(EditArgs),
    /// Claim a task and assign its owner.
    Claim(ClaimArgs),
    /// Block a task with an optional reason or review time.
    Block(BlockArgs),
    /// Resume a blocked task.
    Resume(TaskArgs),
    /// Complete a task.
    Complete(CompleteArgs),
    /// Reopen a completed task.
    Reopen(TaskArgs),
    /// Remove a task.
    Remove(RemoveArgs),
    /// Restore a removed task.
    Restore(TaskArgs),
    /// Show a task's revision history.
    History(TaskArgs),
}

/// Arguments shared by `read`, `show`, and `list`.
#[derive(Debug, Args, Default)]
pub struct ReadArgs {
    /// Exact task ID. Omit to list tasks.
    pub task_id: Option<String>,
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

/// Arguments for `todo add`.
#[derive(Debug, Args)]
pub struct AddArgs {
    /// Task title.
    pub title: String,
    /// Explicit task ID. Defaults to a slug derived from the title.
    #[arg(long = "id", value_name = "ID")]
    pub id: Option<String>,
    /// Task description.
    #[arg(long, default_value = "")]
    pub description: String,
    /// Task owner. Setting an owner starts the task.
    #[arg(long)]
    pub owner: Option<String>,
    /// Task tag. Repeat for multiple tags.
    #[arg(long = "tag", value_name = "TAG")]
    pub tags: Vec<String>,
    /// Explicit sort order. Defaults to the next multiple of ten.
    #[arg(long)]
    pub order: Option<i64>,
}

/// Arguments for `todo edit`.
#[derive(Debug, Args)]
pub struct EditArgs {
    /// Exact task ID.
    pub task_id: String,
    /// Replacement title.
    #[arg(long)]
    pub title: Option<String>,
    /// Replacement description.
    #[arg(long)]
    pub description: Option<String>,
    /// Replacement owner.
    #[arg(long)]
    pub owner: Option<String>,
    /// Clear the owner.
    #[arg(long)]
    pub clear_owner: bool,
    /// Replace tags. Pass with no values to clear all tags.
    #[arg(long, num_args = 0.., value_name = "TAG")]
    pub tags: Option<Vec<String>>,
    /// Replacement sort order.
    #[arg(long)]
    pub order: Option<i64>,
    /// Replacement status: open or active.
    #[arg(long, value_name = "STATUS")]
    pub status: Option<String>,
}

/// Arguments for `todo claim`.
#[derive(Debug, Args)]
pub struct ClaimArgs {
    /// Exact task ID.
    pub task_id: String,
    /// Owner claiming the task.
    pub owner: String,
}

/// Arguments for `todo block`.
#[derive(Debug, Args)]
pub struct BlockArgs {
    /// Exact task ID.
    pub task_id: String,
    /// Reason the task is blocked.
    #[arg(long)]
    pub reason: Option<String>,
    /// Review boundary as an RFC 3339 or English date/time.
    #[arg(long)]
    pub review_after: Option<String>,
}

/// Arguments for commands that need only a task ID.
#[derive(Debug, Args)]
pub struct TaskArgs {
    /// Exact task ID.
    pub task_id: String,
}

/// Arguments for `todo complete`.
#[derive(Debug, Args)]
pub struct CompleteArgs {
    /// Exact task ID.
    pub task_id: String,
    /// Evidence that the task is complete.
    #[arg(long)]
    pub verification: String,
}

/// Arguments for `todo remove`.
#[derive(Debug, Args)]
pub struct RemoveArgs {
    /// Exact task ID.
    pub task_id: String,
    /// Confirm the removal.
    #[arg(long)]
    pub approved: bool,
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
    all_repos: bool,
    command: Option<TodoCommand>,
) -> anyhow::Result<()> {
    match command.unwrap_or(TodoCommand::List(ReadArgs::default())) {
        TodoCommand::List(args) => run_read(repo, db, json, all_repos, args, OutputMode::Summary),
        TodoCommand::Read(args) | TodoCommand::Show(args) => {
            run_read(repo, db, json, all_repos, args, OutputMode::Full)
        }
        TodoCommand::Add(args) => {
            if all_repos {
                bail!("--all-repos is not supported by todo add");
            }
            run_add(repo, db, json, args)
        }
        TodoCommand::Edit(args) => run_edit(repo, db, json, args),
        TodoCommand::Claim(args) => run_claim(repo, db, json, args),
        TodoCommand::Block(args) => run_block(repo, db, json, args),
        TodoCommand::Resume(args) => run_resume(repo, db, json, args),
        TodoCommand::Complete(args) => run_complete(repo, db, json, args),
        TodoCommand::Reopen(args) => run_reopen(repo, db, json, args),
        TodoCommand::Remove(args) => run_remove(repo, db, json, args),
        TodoCommand::Restore(args) => run_restore(repo, db, json, args),
        TodoCommand::History(args) => run_history(repo, db, json, all_repos, args),
    }
}

fn run_read(
    repo: Option<PathBuf>,
    db: Option<PathBuf>,
    json: bool,
    all_repos: bool,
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

    let (store, database_path) = open_existing(db)?;

    if let Some(task_id) = args.task_id.as_deref() {
        if all_repos {
            bail!("--all-repos cannot be used with an exact task read");
        }
        return read_exact(&store, repo, &args, task_id);
    }

    let entries = load_entries(&store, &database_path, repo, all_repos)?;
    let entries = filter_entries(entries, &args, due_by);
    let entries = limit_entries(sort_entries(entries), args.limit);
    if json {
        let output = match mode {
            OutputMode::Summary => summary_json(&entries, all_repos)?,
            OutputMode::Full => records_json(&entries, all_repos)?,
        };
        write_stdout(&output)?;
    } else {
        write_stdout(&human_list(&entries, all_repos))?;
    }
    Ok(())
}

fn run_add(
    repo: Option<PathBuf>,
    db: Option<PathBuf>,
    json: bool,
    args: AddArgs,
) -> anyhow::Result<()> {
    let (mut store, _) = open_existing(db)?;
    let repository_key = resolve_repository_key(repo)?;
    let todo = create_todo(&mut store, &repository_key, args)?;
    if json {
        write_stdout(&serde_json::to_string_pretty(&todo_record(&todo, None))?)?;
    } else {
        write_stdout(&format!("added {}  {}\n", todo.id(), todo.title()))?;
    }
    Ok(())
}

fn run_edit(
    repo: Option<PathBuf>,
    db: Option<PathBuf>,
    json: bool,
    args: EditArgs,
) -> anyhow::Result<()> {
    let (mut store, _) = open_existing(db)?;
    let (repository_key, task_id) =
        resolve_record_target(repo, &args.task_id, ReferenceKind::Todo)?;
    let mut args = args;
    args.task_id = task_id;
    let todo = edit_todo(&mut store, &repository_key, args)?;
    if json {
        write_stdout(&serde_json::to_string_pretty(&todo_record(&todo, None))?)?;
    } else {
        write_stdout(&format!("edited {}  {}\n", todo.id(), todo.title()))?;
    }
    Ok(())
}

fn run_claim(
    repo: Option<PathBuf>,
    db: Option<PathBuf>,
    json: bool,
    args: ClaimArgs,
) -> anyhow::Result<()> {
    let (mut store, _) = open_existing(db)?;
    let (repository_key, task_id) =
        resolve_record_target(repo, &args.task_id, ReferenceKind::Todo)?;
    let mut args = args;
    args.task_id = task_id;
    let todo = claim_todo(&mut store, &repository_key, args)?;
    if json {
        write_stdout(&serde_json::to_string_pretty(&todo_record(&todo, None))?)?;
    } else {
        write_stdout(&format!("claimed {}  {}\n", todo.id(), todo.title()))?;
    }
    Ok(())
}

fn run_block(
    repo: Option<PathBuf>,
    db: Option<PathBuf>,
    json: bool,
    args: BlockArgs,
) -> anyhow::Result<()> {
    let (mut store, _) = open_existing(db)?;
    let (repository_key, task_id) =
        resolve_record_target(repo, &args.task_id, ReferenceKind::Todo)?;
    let BlockArgs {
        reason,
        review_after,
        ..
    } = args;
    let review_after = review_after
        .as_deref()
        .map(parse_review_after)
        .transpose()?;
    let todo = block_todo(
        &mut store,
        &repository_key,
        &task_id,
        reason.as_deref(),
        review_after,
    )?;
    if json {
        write_stdout(&serde_json::to_string_pretty(&todo_record(&todo, None))?)?;
    } else {
        write_stdout(&format!("blocked {}  {}\n", todo.id(), todo.title()))?;
    }
    Ok(())
}

fn run_resume(
    repo: Option<PathBuf>,
    db: Option<PathBuf>,
    json: bool,
    args: TaskArgs,
) -> anyhow::Result<()> {
    let (mut store, _) = open_existing(db)?;
    let (repository_key, task_id) =
        resolve_record_target(repo, &args.task_id, ReferenceKind::Todo)?;
    let todo = resume_todo(&mut store, &repository_key, &task_id)?;
    write_todo_result(&todo, json, "resumed")
}

fn run_complete(
    repo: Option<PathBuf>,
    db: Option<PathBuf>,
    json: bool,
    args: CompleteArgs,
) -> anyhow::Result<()> {
    let (mut store, _) = open_existing(db)?;
    let (repository_key, task_id) =
        resolve_record_target(repo, &args.task_id, ReferenceKind::Todo)?;
    let todo = complete_todo(&mut store, &repository_key, &task_id, &args.verification)?;
    write_todo_result(&todo, json, "completed")
}

fn run_reopen(
    repo: Option<PathBuf>,
    db: Option<PathBuf>,
    json: bool,
    args: TaskArgs,
) -> anyhow::Result<()> {
    let (mut store, _) = open_existing(db)?;
    let (repository_key, task_id) =
        resolve_record_target(repo, &args.task_id, ReferenceKind::Todo)?;
    let todo = reopen_todo(&mut store, &repository_key, &task_id)?;
    write_todo_result(&todo, json, "reopened")
}

fn run_remove(
    repo: Option<PathBuf>,
    db: Option<PathBuf>,
    json: bool,
    args: RemoveArgs,
) -> anyhow::Result<()> {
    let (mut store, _) = open_existing(db)?;
    let (repository_key, task_id) =
        resolve_record_target(repo, &args.task_id, ReferenceKind::Todo)?;
    let mut args = args;
    args.task_id = task_id;
    let todo = remove_todo(&mut store, &repository_key, &args)?;
    write_todo_result(&todo, json, "removed")
}

fn run_restore(
    repo: Option<PathBuf>,
    db: Option<PathBuf>,
    json: bool,
    args: TaskArgs,
) -> anyhow::Result<()> {
    let (mut store, _) = open_existing(db)?;
    let (repository_key, task_id) =
        resolve_record_target(repo, &args.task_id, ReferenceKind::Todo)?;
    let todo = restore_todo(&mut store, &repository_key, &task_id)?;
    write_todo_result(&todo, json, "restored")
}

fn run_history(
    repo: Option<PathBuf>,
    db: Option<PathBuf>,
    json: bool,
    all_repos: bool,
    args: TaskArgs,
) -> anyhow::Result<()> {
    if all_repos {
        bail!("--all-repos cannot be used with todo history");
    }
    let (repository_key, task_id) =
        resolve_record_target(repo, &args.task_id, ReferenceKind::Todo)?;
    validate_id(&task_id, "task ID")?;
    let (store, _) = open_existing(db)?;
    let entries = store.todo_history(&repository_key, &TodoId::new(&task_id))?;
    if entries.is_empty() {
        bail!("task not found: {}", task_id);
    }
    if json {
        write_stdout(&serde_json::to_string_pretty(&entries)?)
    } else {
        write_stdout(&format_history(&entries))
    }
}

fn edit_todo(
    store: &mut SqliteStore,
    repository: &RepositoryKey,
    args: EditArgs,
) -> anyhow::Result<Todo> {
    if args.title.is_none()
        && args.description.is_none()
        && args.owner.is_none()
        && !args.clear_owner
        && args.tags.is_none()
        && args.order.is_none()
        && args.status.is_none()
    {
        bail!("edit requires at least one changed field");
    }
    let current = load_mutable_todo(store, repository, &args.task_id)?;
    let mut todo = current.clone();

    if let Some(title) = args.title.as_deref() {
        let title = title.trim();
        if !(1..=200).contains(&title.chars().count()) {
            bail!("title must contain 1-200 characters");
        }
        todo.set_title(title);
    }
    if let Some(description) = args.description.as_deref() {
        let description = description.trim();
        if description.len() > 16 * 1024 {
            bail!("description must contain at most 16 KiB");
        }
        todo.set_description(description);
    }
    if let Some(owner) = args.owner.as_deref() {
        let owner = owner.trim();
        if owner.is_empty() {
            bail!("owner must be a non-empty string or --clear-owner");
        }
        todo.set_owner(Some(owner.to_owned()));
    }
    if args.clear_owner {
        todo.set_owner(None);
    }
    if let Some(tags) = args.tags {
        todo.set_tags(Tags::try_from(tags)?);
    }
    if let Some(order) = args.order {
        if order < 0 {
            bail!("order must be non-negative");
        }
        todo.set_sort_order(order);
    }
    if let Some(status) = args.status.as_deref() {
        if todo.status().is_terminal() {
            bail!("use todo reopen to move a terminal task back to open");
        }
        let next = match status {
            "open" => Status::Open,
            "active" => Status::Active,
            _ => bail!("invalid edit status {status:?}; expected open or active"),
        };
        let now = Utc::now();
        if next == Status::Active && todo.meta().started_at().is_none() {
            todo.set_started_at(Some(now));
        }
        todo.set_status(next);
    }

    save_todo_change(store, repository, &current, todo)
}

fn claim_todo(
    store: &mut SqliteStore,
    repository: &RepositoryKey,
    args: ClaimArgs,
) -> anyhow::Result<Todo> {
    let current = load_mutable_todo(store, repository, &args.task_id)?;
    if current.status().is_terminal() {
        bail!("use todo reopen before claiming a terminal task");
    }
    let owner = args.owner.trim();
    if owner.is_empty() {
        bail!("owner must be a non-empty string");
    }
    let mut todo = current.clone();
    todo.set_owner(Some(owner.to_owned()));
    if todo.meta().started_at().is_none() {
        todo.set_started_at(Some(Utc::now()));
    }
    todo.set_status(Status::Active);
    save_todo_change(store, repository, &current, todo)
}

fn block_todo(
    store: &mut SqliteStore,
    repository: &RepositoryKey,
    task_id: &str,
    reason: Option<&str>,
    review_after: Option<DateTime<Utc>>,
) -> anyhow::Result<Todo> {
    let current = load_mutable_todo(store, repository, task_id)?;
    if current.status().is_terminal() {
        bail!("use todo reopen before blocking a terminal task");
    }
    if reason.is_none() && review_after.is_none() {
        bail!("block requires --reason or --review-after");
    }
    let reason = reason.map(str::trim);
    if reason.is_some_and(str::is_empty) {
        bail!("reason must be a non-empty string");
    }
    let mut todo = current.clone();
    todo.set_status(Status::Blocked(BlockedState {
        reason: reason.map(|reason| BlockReason::Text(reason.to_owned())),
        review_after,
    }));
    save_todo_change(store, repository, &current, todo)
}

fn resume_todo(
    store: &mut SqliteStore,
    repository: &RepositoryKey,
    task_id: &str,
) -> anyhow::Result<Todo> {
    let current = load_mutable_todo(store, repository, task_id)?;
    if current.status().blocked_state().is_none() {
        bail!("only blocked tasks can be resumed");
    }
    let mut todo = current.clone();
    todo.set_status(Status::Open);
    save_todo_change(store, repository, &current, todo)
}

fn complete_todo(
    store: &mut SqliteStore,
    repository: &RepositoryKey,
    task_id: &str,
    verification: &str,
) -> anyhow::Result<Todo> {
    let current = load_mutable_todo(store, repository, task_id)?;
    if current.status().is_completed() {
        bail!("task is already done");
    }
    if !matches!(current.status(), Status::Active | Status::Blocked(_)) {
        bail!("only active or blocked tasks can be completed; claim the task first");
    }
    let verification = verification.trim();
    if verification.is_empty() {
        bail!("verification must be a non-empty string");
    }
    let mut todo = current.clone();
    todo.set_verification(Some(verification.to_owned()));
    todo.mark_completed(Utc::now());
    save_todo_change(store, repository, &current, todo)
}

fn reopen_todo(
    store: &mut SqliteStore,
    repository: &RepositoryKey,
    task_id: &str,
) -> anyhow::Result<Todo> {
    let current = load_mutable_todo(store, repository, task_id)?;
    if !current.status().is_completed() {
        bail!("only completed tasks can be reopened");
    }
    let mut todo = current.clone();
    todo.set_verification(None);
    todo.set_status(Status::Open);
    save_todo_change(store, repository, &current, todo)
}

fn remove_todo(
    store: &mut SqliteStore,
    repository: &RepositoryKey,
    args: &RemoveArgs,
) -> anyhow::Result<Todo> {
    if !args.approved {
        bail!("removal requires explicit user approval and --approved");
    }
    let current = load_mutable_todo(store, repository, &args.task_id)?;
    if current.status().is_terminal() {
        bail!("reopen a terminal task before removing it");
    }
    let mut todo = current.clone();
    todo.mark_removed(Utc::now());
    save_todo_change(store, repository, &current, todo)
}

fn restore_todo(
    store: &mut SqliteStore,
    repository: &RepositoryKey,
    task_id: &str,
) -> anyhow::Result<Todo> {
    let current = store
        .todo(repository, &TodoId::new(task_id))?
        .ok_or_else(|| anyhow!("task not found: {task_id}"))?;
    if !current.status().is_removed() {
        bail!("only removed tasks can be restored");
    }
    let mut todo = current.clone();
    todo.set_verification(None);
    todo.set_status(Status::Open);
    save_todo_change(store, repository, &current, todo)
}

fn write_todo_result(todo: &Todo, json: bool, action: &str) -> anyhow::Result<()> {
    if json {
        write_stdout(&serde_json::to_string_pretty(&todo_record(todo, None))?)
    } else {
        write_stdout(&format!("{action} {}  {}\n", todo.id(), todo.title()))
    }
}

fn load_mutable_todo(
    store: &SqliteStore,
    repository: &RepositoryKey,
    task_id: &str,
) -> anyhow::Result<Todo> {
    store
        .todo(repository, &TodoId::new(task_id))?
        .filter(|todo| !todo.status().is_removed())
        .ok_or_else(|| anyhow!("task not found: {task_id}"))
}

fn save_todo_change(
    store: &mut SqliteStore,
    repository: &RepositoryKey,
    current: &Todo,
    todo: Todo,
) -> anyhow::Result<Todo> {
    if &todo == current {
        bail!("task is unchanged: {}", current.id());
    }
    let revision = current.meta().revision();
    let mut todo = todo;
    todo.touch(Utc::now());
    Ok(store.save_todo(repository, todo, Some(revision))?)
}

fn create_todo(
    store: &mut SqliteStore,
    repository: &RepositoryKey,
    args: AddArgs,
) -> anyhow::Result<Todo> {
    let title = args.title.trim();
    let title_len = title.chars().count();
    if !(1..=200).contains(&title_len) {
        bail!("title must contain 1-200 characters");
    }
    let id = match args.id {
        Some(id) => {
            validate_id(&id, "task ID")?;
            id
        }
        None => slugify(title)?,
    };
    if store.todo(repository, &TodoId::new(&id))?.is_some() {
        bail!("task ID already exists: {id}");
    }
    let order = match args.order {
        Some(order) if order >= 0 => order,
        Some(_) => bail!("order must be non-negative"),
        None => next_order(store, repository)?,
    };
    let owner = args
        .owner
        .as_deref()
        .map(str::trim)
        .filter(|owner| !owner.is_empty())
        .map(ToOwned::to_owned);
    let now = Utc::now();
    let mut todo = Todo::new(TodoId::new(&id), title, now);
    todo.set_description(args.description.trim());
    let mut tags = Tags::default();
    for tag in args.tags {
        tags.add(tag)?;
    }
    todo.set_tags(tags);
    todo.set_sort_order(order);
    if let Some(owner) = owner {
        todo.set_owner(Some(owner));
        todo.set_status(Status::Active);
        todo.set_started_at(Some(now));
    }
    Ok(store.save_todo(repository, todo, None)?)
}

fn next_order(store: &SqliteStore, repository: &RepositoryKey) -> anyhow::Result<i64> {
    let filter = RecordFilter {
        include_removed: true,
        ..RecordFilter::default()
    };
    Ok(store
        .todos(repository, &filter)?
        .iter()
        .map(|todo| todo.sort_order)
        .max()
        .unwrap_or(0)
        + 10)
}

fn slugify(title: &str) -> anyhow::Result<String> {
    let mut slug = String::new();
    let mut pending_dash = false;
    for character in title.chars().flat_map(char::to_lowercase) {
        if character.is_ascii_lowercase() || character.is_ascii_digit() {
            if pending_dash && !slug.is_empty() {
                slug.push('-');
            }
            pending_dash = false;
            slug.push(character);
            if slug.len() >= 64 {
                break;
            }
        } else if !slug.is_empty() {
            pending_dash = true;
        }
    }
    let slug = slug.trim_matches('-').to_string();
    if slug.is_empty() {
        bail!("title does not produce a usable task ID; pass --id");
    }
    validate_id(&slug, "task ID")?;
    Ok(slug)
}

fn validate_id(value: &str, label: &str) -> anyhow::Result<()> {
    let bytes = value.as_bytes();
    let valid = (1..=64).contains(&bytes.len())
        && bytes.first().is_some_and(u8::is_ascii_alphanumeric)
        && bytes.last().is_some_and(u8::is_ascii_alphanumeric)
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'-');
    if valid {
        Ok(())
    } else {
        bail!("{label} must contain 1-64 lowercase letters, digits, or internal hyphens")
    }
}

fn read_exact(
    store: &SqliteStore,
    repo: Option<PathBuf>,
    args: &ReadArgs,
    task_id: &str,
) -> anyhow::Result<()> {
    if args.owner.is_some() || args.limit.is_some() {
        bail!("list controls cannot be used with an exact task read");
    }
    let (repository_key, task_id) = resolve_record_target(repo, task_id, ReferenceKind::Todo)?;
    let todo = store
        .todo(&repository_key, &TodoId::new(&task_id))?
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
    parse_timestamp(value, "--due-by", now)
}

fn parse_review_after(value: &str) -> anyhow::Result<DateTime<Utc>> {
    parse_timestamp(value, "--review-after", Utc::now())
}

fn parse_timestamp(value: &str, flag: &str, now: DateTime<Utc>) -> anyhow::Result<DateTime<Utc>> {
    match DateTime::parse_from_rfc3339(value) {
        Ok(parsed) => Ok(parsed.with_timezone(&Utc)),
        Err(rfc_error) => interim::parse_date_string(value, now, interim::Dialect::Uk)
            .with_context(|| {
                format!("parse {flag} {value:?} as RFC 3339 ({rfc_error}) or an English date/time")
            }),
    }
}

fn load_entries(
    store: &SqliteStore,
    database_path: &Path,
    repo: Option<PathBuf>,
    all_repos: bool,
) -> anyhow::Result<Vec<Entry>> {
    let filter = RecordFilter {
        include_removed: true,
        ..RecordFilter::default()
    };
    if all_repos {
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
        "active" => matches!(status, Status::Active),
        "blocked" => matches!(status, Status::Blocked(_)),
        "completed" => status.is_completed(),
        "cancelled" => status.is_cancelled(),
        "removed" => status.is_removed(),
        _ => false,
    }
}

fn validate_status(status: &str) -> anyhow::Result<()> {
    if matches!(
        status,
        "draft" | "open" | "active" | "blocked" | "completed" | "cancelled" | "removed" | "all"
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

pub(crate) fn status_label(status: &Status) -> &'static str {
    match status {
        Status::Draft => "draft",
        Status::Open => "open",
        Status::Active => "active",
        Status::Blocked(_) => "blocked",
        Status::Terminal(state) if state.reason.is_removed() => "removed",
        Status::Terminal(state) => state.reason.as_str(),
    }
}

#[derive(Debug, Serialize)]
struct TodoSummary {
    id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    record_ref: Option<String>,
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
            record_ref: all_repos.then(|| {
                format!(
                    "todo:{}:{}",
                    entry.repository_key.as_str(),
                    entry.todo.id().as_str()
                )
            }),
            title: entry.todo.title().into_owned(),
            status: status_label(entry.todo.status()),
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
    #[serde(skip_serializing_if = "Option::is_none")]
    record_ref: Option<String>,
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
    let id = todo.id().as_str().to_owned();
    TodoRecord {
        record_ref: repository_key.map(|key| format!("todo:{key}:{id}")),
        id,
        title: todo.title().into_owned(),
        description: todo.description().to_owned(),
        status: status_label(status),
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
        .map(|entry| status_label(entry.todo.status()).len())
        .max()
        .unwrap_or(0);
    let mut output = String::new();
    for entry in entries {
        let status = status_label(entry.todo.status());
        let owner = entry
            .todo
            .owner()
            .map(|owner| format!(" @{owner}"))
            .unwrap_or_default();
        let id = if all_repos {
            format!(
                "todo:{}:{}",
                entry.repository_key.as_str(),
                entry.todo.id().as_str()
            )
        } else {
            entry.todo.id().as_str().to_owned()
        };
        let _ = writeln!(
            output,
            "{status:<width$}  {id}  {}{owner}",
            entry.todo.title()
        );
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{DateTime, Utc};
    use repository_state_domain::{BlockedState, Revision, TodoId};

    fn at(seconds: i64) -> DateTime<Utc> {
        DateTime::from_timestamp(seconds, 0).expect("valid timestamp")
    }

    fn entry(todo: Todo) -> Entry {
        Entry {
            repository_key: RepositoryKey::new("repo1"),
            todo,
        }
    }

    #[test]
    fn history_lists_task_revisions_newest_first() {
        let mut store = SqliteStore::open_in_memory().unwrap();
        let repository = RepositoryKey::new("repo1");
        store
            .save_todo(
                &repository,
                Todo::new(TodoId::new("t1"), "Original", at(0)),
                None,
            )
            .unwrap();

        let mut edited = store
            .todo(&repository, &TodoId::new("t1"))
            .unwrap()
            .unwrap();
        edited.set_title("Edited");
        edited.touch(at(2));
        store
            .save_todo(&repository, edited, Some(Revision::FIRST))
            .unwrap();

        let mut removed = store
            .todo(&repository, &TodoId::new("t1"))
            .unwrap()
            .unwrap();
        removed.mark_removed(at(3));
        store
            .save_todo(
                &repository,
                removed,
                Some(Revision::FIRST.checked_next().unwrap()),
            )
            .unwrap();

        let mut restored = store
            .todo(&repository, &TodoId::new("t1"))
            .unwrap()
            .unwrap();
        restored.set_status(Status::Open);
        restored.touch(at(4));
        store
            .save_todo(&repository, restored, Some(Revision::new(3).unwrap()))
            .unwrap();

        let history = store.todo_history(&repository, &TodoId::new("t1")).unwrap();
        assert_eq!(
            history
                .iter()
                .map(|entry| entry.revision.get())
                .collect::<Vec<_>>(),
            [4, 3, 2, 1]
        );
        assert_eq!(
            history
                .iter()
                .map(|entry| entry.action.as_ref().map(|action| action.as_str()))
                .collect::<Vec<_>>(),
            [
                Some("restore"),
                Some("remove"),
                Some("edit"),
                Some("create")
            ]
        );
        assert_eq!(history[2].title, "Edited");
        assert!(crate::output::format_history(&history).contains("3  remove  removed"));
    }

    fn todo(id: &str, status: Status, order: i64) -> Todo {
        let mut todo = Todo::new(TodoId::new(id), id, at(0));
        todo.set_status(status);
        todo.set_sort_order(order);
        todo
    }

    fn edit_args(task_id: &str) -> EditArgs {
        EditArgs {
            task_id: task_id.to_owned(),
            title: None,
            description: None,
            owner: None,
            clear_owner: false,
            tags: None,
            order: None,
            status: None,
        }
    }

    fn claim_args(task_id: &str, owner: &str) -> ClaimArgs {
        ClaimArgs {
            task_id: task_id.to_owned(),
            owner: owner.to_owned(),
        }
    }

    fn remove_args(task_id: &str, approved: bool) -> RemoveArgs {
        RemoveArgs {
            task_id: task_id.to_owned(),
            approved,
        }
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
    fn human_output_uses_unified_status() {
        let mut item = todo("t1", Status::Active, 10);
        item.set_owner(Some("alice".to_owned()));
        let output = human_list(&[entry(item)], false);
        assert!(output.contains("active  t1  t1 @alice"));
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

    #[test]
    fn slugify_normalizes_title() {
        assert_eq!(slugify("Fix the bug!").unwrap(), "fix-the-bug");
        assert!(slugify("!!!").is_err());
    }

    #[test]
    fn create_todo_sets_defaults_and_owner_state() {
        let mut store = SqliteStore::open_in_memory().unwrap();
        let repository = RepositoryKey::new("repo1");
        let first = create_todo(
            &mut store,
            &repository,
            AddArgs {
                title: "First task".to_owned(),
                id: None,
                description: " Details ".to_owned(),
                owner: None,
                tags: vec!["Backend Ops".to_owned()],
                order: None,
            },
        )
        .unwrap();
        assert_eq!(first.id(), &TodoId::new("first-task"));
        assert_eq!(first.status(), &Status::Open);
        assert_eq!(first.description(), "Details");
        assert_eq!(first.sort_order, 10);
        assert_eq!(
            first.tags().iter().map(String::as_str).collect::<Vec<_>>(),
            ["backend-ops"]
        );

        let second = create_todo(
            &mut store,
            &repository,
            AddArgs {
                title: "Second task".to_owned(),
                id: Some("second".to_owned()),
                description: String::new(),
                owner: Some("alice".to_owned()),
                tags: Vec::new(),
                order: None,
            },
        )
        .unwrap();
        assert_eq!(second.status(), &Status::Active);
        assert_eq!(second.owner(), Some("alice"));
        assert!(second.meta().started_at().is_some());
        assert_eq!(second.sort_order, 20);
    }

    #[test]
    fn create_todo_rejects_duplicate_id() {
        let mut store = SqliteStore::open_in_memory().unwrap();
        let repository = RepositoryKey::new("repo1");
        let args = || AddArgs {
            title: "Task".to_owned(),
            id: Some("t1".to_owned()),
            description: String::new(),
            owner: None,
            tags: Vec::new(),
            order: None,
        };
        create_todo(&mut store, &repository, args()).unwrap();
        assert!(create_todo(&mut store, &repository, args()).is_err());
    }

    #[test]
    fn edit_todo_updates_fields_and_starts_active_tasks() {
        let mut store = SqliteStore::open_in_memory().unwrap();
        let repository = RepositoryKey::new("repo1");
        create_todo(
            &mut store,
            &repository,
            AddArgs {
                title: "Task".to_owned(),
                id: Some("t1".to_owned()),
                description: String::new(),
                owner: None,
                tags: Vec::new(),
                order: None,
            },
        )
        .unwrap();

        let mut args = edit_args("t1");
        args.title = Some(" Updated title ".to_owned());
        args.description = Some(" Updated details ".to_owned());
        args.owner = Some("alice".to_owned());
        args.tags = Some(vec!["Backend Ops".to_owned()]);
        args.order = Some(42);
        args.status = Some("active".to_owned());
        let edited = edit_todo(&mut store, &repository, args).unwrap();

        assert_eq!(edited.title(), "Updated title");
        assert_eq!(edited.description(), "Updated details");
        assert_eq!(edited.owner(), Some("alice"));
        assert_eq!(edited.sort_order, 42);
        assert_eq!(edited.status(), &Status::Active);
        assert!(edited.meta().started_at().is_some());
        assert_eq!(
            edited.tags().iter().map(String::as_str).collect::<Vec<_>>(),
            ["backend-ops"]
        );
        assert_eq!(edited.meta().revision().get(), 2);
    }

    #[test]
    fn edit_todo_rejects_empty_edits_and_empty_owner() {
        let mut store = SqliteStore::open_in_memory().unwrap();
        let repository = RepositoryKey::new("repo1");
        create_todo(
            &mut store,
            &repository,
            AddArgs {
                title: "Task".to_owned(),
                id: Some("t1".to_owned()),
                description: String::new(),
                owner: None,
                tags: Vec::new(),
                order: None,
            },
        )
        .unwrap();

        assert!(edit_todo(&mut store, &repository, edit_args("t1")).is_err());
        let mut args = edit_args("t1");
        args.owner = Some("  ".to_owned());
        assert!(edit_todo(&mut store, &repository, args).is_err());
    }

    #[test]
    fn edit_todo_requires_reopen_for_terminal_status_changes() {
        let mut store = SqliteStore::open_in_memory().unwrap();
        let repository = RepositoryKey::new("repo1");
        let mut completed = Todo::new(TodoId::new("t1"), "Done", at(0));
        completed.mark_completed(at(1));
        completed.set_verification(Some("verified".to_owned()));
        store.save_todo(&repository, completed, None).unwrap();

        let mut args = edit_args("t1");
        args.status = Some("open".to_owned());
        assert!(edit_todo(&mut store, &repository, args).is_err());
    }

    #[test]
    fn claim_assigns_owner_and_starts_the_task() {
        let mut store = SqliteStore::open_in_memory().unwrap();
        let repository = RepositoryKey::new("repo1");
        create_todo(
            &mut store,
            &repository,
            AddArgs {
                title: "Task".to_owned(),
                id: Some("t1".to_owned()),
                description: String::new(),
                owner: None,
                tags: Vec::new(),
                order: None,
            },
        )
        .unwrap();

        let claimed = claim_todo(&mut store, &repository, claim_args("t1", " alice ")).unwrap();
        assert_eq!(claimed.owner(), Some("alice"));
        assert_eq!(claimed.status(), &Status::Active);
        assert!(claimed.meta().started_at().is_some());
        assert!(claim_todo(&mut store, &repository, claim_args("t1", "alice")).is_err());
    }

    #[test]
    fn block_sets_reason_and_clears_review_after() {
        let mut store = SqliteStore::open_in_memory().unwrap();
        let repository = RepositoryKey::new("repo1");
        let mut todo = Todo::new(TodoId::new("t1"), "Task", at(0));
        todo.set_status(Status::Blocked(BlockedState {
            reason: None,
            review_after: Some(at(100)),
        }));
        store.save_todo(&repository, todo, None).unwrap();

        let blocked = block_todo(
            &mut store,
            &repository,
            "t1",
            Some(" waiting on upstream "),
            None,
        )
        .unwrap();
        assert_eq!(
            blocked.status(),
            &Status::Blocked(BlockedState {
                reason: Some(BlockReason::Text("waiting on upstream".to_owned())),
                review_after: None,
            })
        );
    }

    #[test]
    fn claim_and_block_reject_terminal_tasks() {
        let mut store = SqliteStore::open_in_memory().unwrap();
        let repository = RepositoryKey::new("repo1");
        let mut completed = Todo::new(TodoId::new("t1"), "Done", at(0));
        completed.mark_completed(at(1));
        completed.set_verification(Some("verified".to_owned()));
        store.save_todo(&repository, completed, None).unwrap();

        assert!(claim_todo(&mut store, &repository, claim_args("t1", "alice")).is_err());
        assert!(block_todo(&mut store, &repository, "t1", Some("reason"), None).is_err());
    }

    #[test]
    fn lifecycle_commands_transition_task_status() {
        let mut store = SqliteStore::open_in_memory().unwrap();
        let repository = RepositoryKey::new("repo1");
        create_todo(
            &mut store,
            &repository,
            AddArgs {
                title: "Task".to_owned(),
                id: Some("t1".to_owned()),
                description: String::new(),
                owner: None,
                tags: Vec::new(),
                order: None,
            },
        )
        .unwrap();

        let scheduled = block_todo(&mut store, &repository, "t1", None, Some(at(100))).unwrap();
        assert_eq!(scheduled.status().review_after(), Some(at(100)));
        let resumed = resume_todo(&mut store, &repository, "t1").unwrap();
        assert_eq!(resumed.status(), &Status::Open);
        assert_eq!(resumed.status().review_after(), None);

        claim_todo(&mut store, &repository, claim_args("t1", "alice")).unwrap();

        let completed = complete_todo(&mut store, &repository, "t1", " verified ").unwrap();
        assert!(completed.status().is_completed());
        assert_eq!(completed.verification(), Some("verified"));
        let reopened = reopen_todo(&mut store, &repository, "t1").unwrap();
        assert_eq!(reopened.status(), &Status::Open);
        assert_eq!(reopened.verification(), None);

        let removed = remove_todo(&mut store, &repository, &remove_args("t1", true)).unwrap();
        assert!(removed.status().is_removed());
        let restored = restore_todo(&mut store, &repository, "t1").unwrap();
        assert_eq!(restored.status(), &Status::Open);
    }

    #[test]
    fn lifecycle_commands_reject_invalid_states() {
        let mut store = SqliteStore::open_in_memory().unwrap();
        let repository = RepositoryKey::new("repo1");
        create_todo(
            &mut store,
            &repository,
            AddArgs {
                title: "Task".to_owned(),
                id: Some("t1".to_owned()),
                description: String::new(),
                owner: None,
                tags: Vec::new(),
                order: None,
            },
        )
        .unwrap();

        assert!(resume_todo(&mut store, &repository, "t1").is_err());
        assert!(block_todo(&mut store, &repository, "t1", None, None).is_err());
        assert!(complete_todo(&mut store, &repository, "t1", "verified").is_err());
        assert!(reopen_todo(&mut store, &repository, "t1").is_err());
        assert!(remove_todo(&mut store, &repository, &remove_args("t1", false)).is_err());
        assert!(restore_todo(&mut store, &repository, "t1").is_err());
    }
}
