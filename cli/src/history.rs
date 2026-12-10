//! `repository-state history` command.

use std::path::{Path, PathBuf};

use anyhow::bail;
use chrono::Utc;
use clap::{Args, Subcommand};
use repository_state_domain::{
    LinkDomain, LinkId, PlanId, RecordRef, RepositoryKey, TodoId, TopicId,
};
use repository_state_store_sqlite::{RecordHistoryEntry, SqliteStore};

use crate::output::{format_history, write_stdout};
use crate::record_ref::parse_record_ref;
use crate::store::{open_existing, resolve_repository_key};

/// History subcommands.
#[derive(Debug, Args)]
pub struct HistoryArgs {
    #[command(subcommand)]
    pub command: HistoryCommand,
}

/// Commands for reading record history.
#[derive(Debug, Subcommand)]
pub enum HistoryCommand {
    /// Show revisions for one record.
    Show(ShowArgs),
    /// Keep only the latest revisions for every record.
    Prune(PruneArgs),
}

/// Arguments for `history show`.
#[derive(Debug, Args)]
pub struct ShowArgs {
    /// Record reference, such as todo:t1, context:c1, plan:p1, or link:LINK_ID.
    pub record: String,
}

/// Arguments for `history prune`.
#[derive(Debug, Args)]
pub struct PruneArgs {
    /// Number of revisions to keep per record.
    #[arg(long)]
    pub keep: usize,
    /// Confirm the irreversible pruning operation.
    #[arg(long)]
    pub yes: bool,
}

/// Runs a history subcommand.
pub fn run(
    repo: Option<PathBuf>,
    db: Option<PathBuf>,
    json: bool,
    all_repos: bool,
    args: HistoryArgs,
) -> anyhow::Result<()> {
    match args.command {
        HistoryCommand::Show(args) => run_show(repo, db, json, all_repos, args),
        HistoryCommand::Prune(args) => run_prune(repo, db, json, all_repos, args),
    }
}

fn run_prune(
    repo: Option<PathBuf>,
    db: Option<PathBuf>,
    json: bool,
    all_repos: bool,
    args: PruneArgs,
) -> anyhow::Result<()> {
    if all_repos {
        bail!("--all-repos cannot be used with history prune");
    }
    if args.keep == 0 {
        bail!("--keep must be greater than zero");
    }
    if !args.yes {
        bail!("history prune requires --yes");
    }
    let (mut store, database_path) = open_existing(db)?;
    let repository_key = resolve_repository_key(repo)?;
    let backup_path = backup_path(&database_path);
    store.backup_to(&backup_path)?;
    let removed = store.prune_history(&repository_key, args.keep)?;
    if json {
        write_stdout(&serde_json::to_string_pretty(&serde_json::json!({
            "repository": repository_key.as_str(),
            "keep": args.keep,
            "removed": removed,
            "backup": backup_path,
        }))?)
    } else {
        write_stdout(&format!(
            "pruned {removed} revisions in {}\nbackup: {}\n",
            repository_key.as_str(),
            backup_path.display()
        ))
    }
}

fn backup_path(database_path: &Path) -> PathBuf {
    let stem = database_path
        .file_stem()
        .and_then(|value| value.to_str())
        .unwrap_or("state");
    let timestamp = Utc::now().format("%Y%m%dT%H%M%S%9fZ");
    database_path.with_file_name(format!("{stem}.backup-{timestamp}.sqlite3"))
}

fn run_show(
    repo: Option<PathBuf>,
    db: Option<PathBuf>,
    json: bool,
    all_repos: bool,
    args: ShowArgs,
) -> anyhow::Result<()> {
    if all_repos {
        bail!("--all-repos cannot be used with history show");
    }
    let record = parse_history_ref(&args.record)?;
    let (store, _) = open_existing(db)?;
    let repository_key = resolve_repository_key(repo)?;
    let entries = record_history(&store, &repository_key, &record)?;
    if entries.is_empty() {
        bail!("record not found: {}", args.record);
    }
    if json {
        write_stdout(&serde_json::to_string_pretty(&entries)?)
    } else {
        write_stdout(&format_history(&entries))
    }
}

fn record_history(
    store: &SqliteStore,
    repository: &RepositoryKey,
    record: &HistoryRef,
) -> anyhow::Result<Vec<RecordHistoryEntry>> {
    match record {
        HistoryRef::Link(link_id) => Ok(store.link_history(repository, link_id)?),
        HistoryRef::Record(record) => match record.domain {
            LinkDomain::Todo => Ok(store.todo_history(repository, &TodoId::new(&record.id))?),
            LinkDomain::Context => {
                Ok(store.context_history(repository, &TopicId::new(&record.id))?)
            }
            LinkDomain::Plan => Ok(store.plan_history(repository, &PlanId::new(&record.id))?),
        },
    }
}

enum HistoryRef {
    Record(RecordRef),
    Link(LinkId),
}

fn parse_history_ref(value: &str) -> anyhow::Result<HistoryRef> {
    if let Some(id) = value.strip_prefix("link:") {
        if id.is_empty() {
            bail!("link ref ID must be non-empty");
        }
        return Ok(HistoryRef::Link(LinkId::new(id)));
    }
    Ok(HistoryRef::Record(parse_record_ref(value)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{DateTime, Utc};
    use repository_state_domain::{ContextTopic, Link, LinkType, Plan, RecordRef, Todo};
    use repository_state_store::RecordStore;

    fn at(seconds: i64) -> DateTime<Utc> {
        DateTime::from_timestamp(seconds, 0).expect("valid timestamp")
    }

    #[test]
    fn routes_history_by_record_domain() {
        let mut store = SqliteStore::open_in_memory().unwrap();
        let repository = RepositoryKey::new("repo1");
        store
            .save_todo(
                &repository,
                Todo::new(TodoId::new("t1"), "Todo", at(0)),
                None,
            )
            .unwrap();
        store
            .save_context(
                &repository,
                ContextTopic::new(TopicId::new("c1"), "Context", "", at(0)),
                None,
            )
            .unwrap();
        store
            .save_plan(
                &repository,
                Plan::new(PlanId::new("p1"), "Plan", "Objective", at(0)),
                None,
            )
            .unwrap();
        let link = store
            .save_link(
                &repository,
                Link::new(
                    &repository,
                    RecordRef::todo(&TodoId::new("t1")),
                    RecordRef::plan(&PlanId::new("p1")),
                    LinkType::References,
                    at(0),
                ),
                None,
            )
            .unwrap();

        let link_ref = format!("link:{}", link.link_id());
        let references = [
            "todo:t1".to_owned(),
            "context:c1".to_owned(),
            "plan:p1".to_owned(),
            link_ref.clone(),
        ];
        for reference in references {
            let record = parse_history_ref(&reference).unwrap();
            let history = record_history(&store, &repository, &record).unwrap();
            assert_eq!(history.len(), 1, "{reference}");
        }
        let link_history =
            record_history(&store, &repository, &parse_history_ref(&link_ref).unwrap()).unwrap();
        assert!(
            link_history[0]
                .title
                .contains("references todo:t1 -> plan:p1")
        );
    }
}
