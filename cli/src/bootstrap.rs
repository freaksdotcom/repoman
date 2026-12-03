//! `repository-state bootstrap` command.

use std::path::PathBuf;

use anyhow::{Context, anyhow, bail};
use chrono::{DateTime, Utc};
use clap::Args;
use repository_state_domain::{ContextTopic, Plan, RecordInfo, RepositoryKey, Status, Todo};
use repository_state_store::{RecordFilter, RecordStore};
use repository_state_store_sqlite::SqliteStore;
use serde::Serialize;

use crate::config;
use crate::context::{catalog_headings, topic_abstract, topic_warnings};
use crate::output::write_stdout;
use crate::plan::{current_step_ids, plan_status_label};
use crate::repository;
use crate::todo::legacy_status;

const ACTIONABLE_LIMIT: usize = 8;
const CONTEXT_LIMIT: usize = 8;
const CONTEXT_HEADING_LIMIT: usize = 3;
const PLAN_LIMIT: usize = 4;
const SUMMARY_TEXT_LIMIT: usize = 120;
const OWNER_TEXT_LIMIT: usize = 80;

/// Arguments for `repository-state bootstrap`.
#[derive(Debug, Args)]
pub struct BootstrapArgs {
    /// Owner used to select actionable todos.
    #[arg(long)]
    pub owner: Option<String>,
    /// Return only whether the change cursor differs from this value.
    #[arg(long, value_name = "CHANGE_ID")]
    pub changed_since: Option<i64>,
}

#[derive(Debug, Serialize)]
struct RepositoryScope {
    key: String,
    root: String,
}

#[derive(Debug, Serialize)]
struct BootstrapReport {
    schema: &'static str,
    changed: bool,
    owner: Option<String>,
    repository: RepositoryScope,
    change_id: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    tasks: Option<TaskSummary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    context: Option<Vec<ContextSummary>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    plans: Option<Vec<PlanSummary>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    counts: Option<Counts>,
}

#[derive(Debug, Serialize)]
struct TaskSummary {
    actionable: Vec<ActionableTodo>,
    backlog: Backlog,
}

#[derive(Debug, Default, Serialize)]
struct Backlog {
    open: usize,
    claimed: usize,
    waiting: usize,
    blocked: usize,
    terminal: usize,
}

#[derive(Debug, Serialize)]
struct ActionableTodo {
    id: String,
    title: String,
    status: &'static str,
    owner: Option<String>,
    review_after: Option<DateTime<Utc>>,
    updated_at: DateTime<Utc>,
}

#[derive(Debug, Serialize)]
struct ContextSummary {
    id: String,
    #[serde(rename = "abstract")]
    abstract_text: String,
    last_verified_at: Option<DateTime<Utc>>,
    updated_at: DateTime<Utc>,
    headings: Vec<crate::context::CatalogHeading>,
    warnings: Vec<&'static str>,
}

#[derive(Debug, Serialize)]
struct PlanSummary {
    id: String,
    title: String,
    status: &'static str,
    owner: Option<String>,
    updated_at: DateTime<Utc>,
    current_step_ids: Vec<String>,
}

#[derive(Debug, Serialize)]
struct Counts {
    actionable_total: usize,
    context_total: usize,
    plans_total: usize,
}

/// Runs `repository-state bootstrap`.
pub fn run(
    repo: Option<PathBuf>,
    db: Option<PathBuf>,
    all_repos: bool,
    args: BootstrapArgs,
) -> anyhow::Result<()> {
    if all_repos {
        bail!("--all-repos is not supported by bootstrap");
    }
    let owner = match args.owner {
        Some(owner) => {
            let owner = owner.trim();
            if owner.is_empty() || owner.chars().count() > 300 {
                bail!("owner must contain 1-300 characters");
            }
            Some(owner.to_owned())
        }
        None => None,
    };
    let (store, _) = open_store(db)?;
    let (repository_key, root) = resolve_repository(repo)?;
    let change_id = store.change_cursor()?.unwrap_or(0);
    if let Some(changed_since) = args.changed_since {
        if changed_since < 0 {
            bail!("--changed-since must be a non-negative change ID");
        }
        if changed_since > change_id {
            bail!("--changed-since {changed_since} is ahead of current change ID {change_id}");
        }
    }
    let scope = RepositoryScope {
        key: repository_key.as_str().to_owned(),
        root: root.display().to_string(),
    };
    let report = if args.changed_since == Some(change_id) {
        BootstrapReport {
            schema: "repository-state.bootstrap.v1",
            changed: false,
            owner,
            repository: scope,
            change_id,
            tasks: None,
            context: None,
            plans: None,
            counts: None,
        }
    } else {
        build_report(&store, &repository_key, owner, scope, change_id)?
    };
    write_stdout(&serde_json::to_string_pretty(&report)?)
}

fn open_store(db: Option<PathBuf>) -> anyhow::Result<(SqliteStore, PathBuf)> {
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
    Ok((store, database_path))
}

fn resolve_repository(repo: Option<PathBuf>) -> anyhow::Result<(RepositoryKey, PathBuf)> {
    let start = repo
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| PathBuf::from("."));
    let diagnostics = repository::diagnose_local_repository(&start);
    let key = diagnostics.repository_key.ok_or_else(|| {
        anyhow!(
            "could not resolve repository key: {}",
            diagnostics.error.as_deref().unwrap_or("unknown error")
        )
    })?;
    let root = diagnostics
        .identity_path
        .or(diagnostics.canonical_start)
        .unwrap_or(start);
    Ok((key, root))
}

fn build_report(
    store: &SqliteStore,
    repository: &RepositoryKey,
    owner: Option<String>,
    scope: RepositoryScope,
    change_id: i64,
) -> anyhow::Result<BootstrapReport> {
    let filter = RecordFilter {
        include_removed: true,
        ..RecordFilter::default()
    };
    let todos = store.todos(repository, &filter)?;
    let contexts = store.contexts(repository, &filter)?;
    let plans = store.plans(repository, &filter)?;
    let now = Utc::now();
    let backlog = backlog(&todos);
    let (actionable_total, actionable) = actionable_todos(&todos, owner.as_deref(), now);
    let (context_total, context) = context_index(&contexts);
    let (plans_total, plans) = plan_index(&plans);
    Ok(BootstrapReport {
        schema: "repository-state.bootstrap.v1",
        changed: true,
        owner,
        repository: scope,
        change_id,
        tasks: Some(TaskSummary {
            actionable,
            backlog,
        }),
        context: Some(context),
        plans: Some(plans),
        counts: Some(Counts {
            actionable_total,
            context_total,
            plans_total,
        }),
    })
}

fn backlog(todos: &[Todo]) -> Backlog {
    let mut backlog = Backlog::default();
    for todo in todos {
        let status = todo.status();
        if status.is_removed() {
            continue;
        }
        match status {
            Status::Draft | Status::Open => backlog.open += 1,
            Status::Active => backlog.claimed += 1,
            Status::Blocked(state) if state.review_after.is_some() => backlog.waiting += 1,
            Status::Blocked(_) => backlog.blocked += 1,
            Status::Terminal(_) => backlog.terminal += 1,
        }
    }
    backlog
}

fn actionable_todos(
    todos: &[Todo],
    owner: Option<&str>,
    now: DateTime<Utc>,
) -> (usize, Vec<ActionableTodo>) {
    let mut matching = todos
        .iter()
        .filter(|todo| {
            !todo.status().is_removed()
                && owner.is_none_or(|owner| todo.owner() == Some(owner))
                && (todo.status() == &Status::Active
                    || todo
                        .status()
                        .review_after()
                        .is_some_and(|review_after| review_after <= now))
        })
        .collect::<Vec<_>>();
    matching.sort_by(|left, right| {
        left.sort_order()
            .cmp(&right.sort_order())
            .then_with(|| left.id().cmp(right.id()))
    });
    let total = matching.len();
    let actionable = matching
        .into_iter()
        .take(ACTIONABLE_LIMIT)
        .map(|todo| ActionableTodo {
            id: todo.id().as_str().to_owned(),
            title: bounded_text(todo.title().as_ref(), SUMMARY_TEXT_LIMIT),
            status: legacy_status(todo.status()),
            owner: todo
                .owner()
                .map(|owner| bounded_text(owner, OWNER_TEXT_LIMIT)),
            review_after: todo.status().review_after(),
            updated_at: todo.meta().updated_at(),
        })
        .collect();
    (total, actionable)
}

fn context_index(contexts: &[ContextTopic]) -> (usize, Vec<ContextSummary>) {
    let mut live = contexts
        .iter()
        .filter(|topic| !topic.status().is_terminal())
        .collect::<Vec<_>>();
    live.sort_by(|left, right| left.id().cmp(right.id()));
    let total = live.len();
    let summaries = live
        .into_iter()
        .take(CONTEXT_LIMIT)
        .map(|topic| ContextSummary {
            id: topic.id().as_str().to_owned(),
            abstract_text: bounded_text(&topic_abstract(topic), SUMMARY_TEXT_LIMIT),
            last_verified_at: topic.last_verified_at(),
            updated_at: topic.meta().updated_at(),
            headings: catalog_headings(topic.sections())
                .into_iter()
                .take(CONTEXT_HEADING_LIMIT)
                .collect(),
            warnings: topic_warnings(topic),
        })
        .collect();
    (total, summaries)
}

fn plan_index(plans: &[Plan]) -> (usize, Vec<PlanSummary>) {
    let mut active = plans
        .iter()
        .filter(|plan| plan.status() == &Status::Active)
        .collect::<Vec<_>>();
    active.sort_by(|left, right| left.id().cmp(right.id()));
    let total = active.len();
    let summaries = active
        .into_iter()
        .take(PLAN_LIMIT)
        .map(|plan| PlanSummary {
            id: plan.id().as_str().to_owned(),
            title: bounded_text(plan.title().as_ref(), SUMMARY_TEXT_LIMIT),
            status: plan_status_label(plan.status()),
            owner: plan
                .owner()
                .map(|owner| bounded_text(owner, OWNER_TEXT_LIMIT)),
            updated_at: plan.meta().updated_at(),
            current_step_ids: current_step_ids(plan).into_iter().take(3).collect(),
        })
        .collect();
    (total, summaries)
}

fn bounded_text(value: &str, limit: usize) -> String {
    if value.chars().count() <= limit {
        return value.to_owned();
    }
    let mut truncated = value
        .chars()
        .take(limit.saturating_sub(1))
        .collect::<String>();
    truncated.push('…');
    truncated
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{DateTime, Utc};
    use repository_state_domain::{BlockedState, TodoId};

    fn at(seconds: i64) -> DateTime<Utc> {
        DateTime::from_timestamp(seconds, 0).expect("valid timestamp")
    }

    fn todo(id: &str, status: Status, owner: Option<&str>, order: i64) -> Todo {
        let mut todo = Todo::new(TodoId::new(id), id, at(0));
        todo.set_status(status);
        todo.set_owner(owner.map(ToOwned::to_owned));
        todo.set_sort_order(order);
        todo
    }

    #[test]
    fn backlog_groups_unified_statuses() {
        let todos = vec![
            todo("open", Status::Open, None, 0),
            todo("active", Status::Active, None, 0),
            todo(
                "waiting",
                Status::Blocked(BlockedState {
                    reason: None,
                    review_after: Some(at(100)),
                }),
                None,
                0,
            ),
            todo("blocked", Status::Blocked(BlockedState::new()), None, 0),
            todo(
                "done",
                Status::terminal(at(1), repository_state_domain::TerminalReason::Completed),
                None,
                0,
            ),
            todo(
                "removed",
                Status::terminal(at(1), repository_state_domain::TerminalReason::Removed),
                None,
                0,
            ),
        ];
        let backlog = backlog(&todos);
        assert_eq!(backlog.open, 1);
        assert_eq!(backlog.claimed, 1);
        assert_eq!(backlog.waiting, 1);
        assert_eq!(backlog.blocked, 1);
        assert_eq!(backlog.terminal, 1);
    }

    #[test]
    fn actionable_matches_owner_and_due_schedule() {
        let todos = vec![
            todo("active", Status::Active, Some("alice"), 20),
            todo(
                "due",
                Status::Blocked(BlockedState {
                    reason: None,
                    review_after: Some(at(10)),
                }),
                Some("alice"),
                10,
            ),
            todo(
                "future",
                Status::Blocked(BlockedState {
                    reason: None,
                    review_after: Some(at(100)),
                }),
                Some("alice"),
                0,
            ),
            todo("other", Status::Active, Some("bob"), 0),
        ];
        let (total, actionable) = actionable_todos(&todos, Some("alice"), at(50));
        assert_eq!(total, 2);
        assert_eq!(
            actionable
                .iter()
                .map(|item| item.id.as_str())
                .collect::<Vec<_>>(),
            ["due", "active"]
        );
    }

    #[test]
    fn bounded_text_truncates_with_ellipsis() {
        assert_eq!(bounded_text("short", 10), "short");
        assert_eq!(bounded_text("abcdefghij", 5), "abcd…");
    }
}
