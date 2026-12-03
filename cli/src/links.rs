//! `repository-state links` command.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use clap::{Args, Subcommand, ValueEnum};
use repository_state_domain::{Link, LinkDomain, RecordInfo, RecordRef, RepositoryKey, Status};
use repository_state_store::{RecordFilter, RecordStore};
use repository_state_store_sqlite::{SqliteStore, diagnostics};
use serde::Serialize;

use crate::output::write_stdout;
use crate::store::{open_existing, resolve_repository_key};

/// Link subcommands.
#[derive(Debug, Args)]
pub struct LinksArgs {
    #[command(subcommand)]
    pub command: LinksCommand,
}

/// Commands for inspecting links.
#[derive(Debug, Subcommand)]
pub enum LinksCommand {
    /// List links for the selected repository.
    List(ListArgs),
}

/// Arguments for `links list`.
#[derive(Debug, Args, Default)]
pub struct ListArgs {
    /// Include removed links.
    #[arg(long)]
    pub include_removed: bool,
    /// Record reference, such as plan:p1, todo:t1, or context:c1.
    #[arg(long, value_name = "REF")]
    pub record: Option<String>,
    /// Direction relative to --record.
    #[arg(long, value_enum, requires = "record")]
    pub direction: Option<Direction>,
}

/// Link direction relative to a record.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Direction {
    /// Outgoing links.
    From,
    /// Incoming links.
    To,
    /// Both incoming and outgoing links.
    Both,
}

struct Entry {
    repository_key: RepositoryKey,
    link: Link,
}

/// Runs a link subcommand.
pub fn run(
    repo: Option<PathBuf>,
    db: Option<PathBuf>,
    json: bool,
    all_repos: bool,
    command: LinksCommand,
) -> anyhow::Result<()> {
    match command {
        LinksCommand::List(args) => run_list(repo, db, json, all_repos, args),
    }
}

fn run_list(
    repo: Option<PathBuf>,
    db: Option<PathBuf>,
    json: bool,
    all_repos: bool,
    args: ListArgs,
) -> anyhow::Result<()> {
    let record = args.record.as_deref().map(parse_record_ref).transpose()?;
    let direction = args.direction.unwrap_or(Direction::Both);
    let (store, database_path) = open_existing(db)?;
    let entries = load_entries(
        &store,
        &database_path,
        repo,
        all_repos,
        args.include_removed,
        record.as_ref(),
        direction,
    )?;
    let entries = sort_entries(entries);
    if json {
        write_stdout(&records_json(&entries, all_repos)?)?;
    } else {
        write_stdout(&human_list(&entries, all_repos))?;
    }
    Ok(())
}

fn load_entries(
    store: &SqliteStore,
    database_path: &Path,
    repo: Option<PathBuf>,
    all_repos: bool,
    include_removed: bool,
    record: Option<&RecordRef>,
    direction: Direction,
) -> anyhow::Result<Vec<Entry>> {
    let filter = RecordFilter {
        include_removed,
        ..RecordFilter::default()
    };
    if all_repos {
        let diagnostics = diagnostics::diagnose(database_path)?;
        let mut entries = Vec::new();
        for repository in diagnostics.repositories {
            let repository_key = RepositoryKey::new(repository.repository_key);
            for link in store.links(&repository_key, &filter)? {
                if !matches_record(&link, record, direction) {
                    continue;
                }
                entries.push(Entry {
                    repository_key: repository_key.clone(),
                    link,
                });
            }
        }
        return Ok(entries);
    }
    let repository_key = resolve_repository_key(repo)?;
    Ok(store
        .links(&repository_key, &filter)?
        .into_iter()
        .filter(|link| matches_record(link, record, direction))
        .map(|link| Entry {
            repository_key: repository_key.clone(),
            link,
        })
        .collect())
}

fn parse_record_ref(value: &str) -> anyhow::Result<RecordRef> {
    let (kind, id) = value
        .split_once(':')
        .ok_or_else(|| anyhow::anyhow!("record ref must be KIND:ID, such as plan:p1 or todo:t1"))?;
    let domain = LinkDomain::from_text(kind).ok_or_else(|| {
        anyhow::anyhow!("invalid record ref kind {kind:?}; expected todo, context, or plan")
    })?;
    if id.is_empty() {
        anyhow::bail!("record ref ID must be non-empty");
    }
    Ok(RecordRef::new(domain, id))
}

fn matches_record(link: &Link, record: Option<&RecordRef>, direction: Direction) -> bool {
    let Some(record) = record else {
        return true;
    };
    match direction {
        Direction::From => link.source() == record,
        Direction::To => link.target() == record,
        Direction::Both => link.source() == record || link.target() == record,
    }
}

fn sort_entries(mut entries: Vec<Entry>) -> Vec<Entry> {
    entries.sort_by(|left, right| {
        left.repository_key
            .as_str()
            .cmp(right.repository_key.as_str())
            .then_with(|| left.link.id().cmp(right.link.id()))
    });
    entries
}

#[derive(Debug, Serialize)]
struct LinkRecord {
    id: String,
    #[serde(rename = "type")]
    link_type: &'static str,
    source: LinkEndpoint,
    target: LinkEndpoint,
    status: &'static str,
    revision: u32,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    terminal_at: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    repository_key: Option<String>,
}

#[derive(Debug, Serialize)]
struct LinkEndpoint {
    kind: &'static str,
    id: String,
}

fn records_json(entries: &[Entry], all_repos: bool) -> anyhow::Result<String> {
    let records = entries
        .iter()
        .map(|entry| LinkRecord {
            id: entry.link.id().as_str().to_owned(),
            link_type: entry.link.link_type().as_str(),
            source: LinkEndpoint {
                kind: entry.link.source().domain.as_str(),
                id: entry.link.source().id.clone(),
            },
            target: LinkEndpoint {
                kind: entry.link.target().domain.as_str(),
                id: entry.link.target().id.clone(),
            },
            status: status_label(entry.link.status()),
            revision: entry.link.meta().revision().get(),
            created_at: entry.link.meta().created_at(),
            updated_at: entry.link.meta().updated_at(),
            terminal_at: entry.link.status().terminal_at(),
            repository_key: all_repos.then(|| entry.repository_key.as_str().to_owned()),
        })
        .collect::<Vec<_>>();
    Ok(serde_json::to_string_pretty(&records)?)
}

fn status_label(status: &Status) -> &'static str {
    match status {
        Status::Draft => "draft",
        Status::Open => "open",
        Status::Active => "active",
        Status::Blocked(_) => "blocked",
        Status::Terminal(state) if state.reason.is_removed() => "removed",
        Status::Terminal(state) => state.reason.as_str(),
    }
}

fn human_list(entries: &[Entry], all_repos: bool) -> String {
    if entries.is_empty() {
        return "No links.\n".to_owned();
    }
    let width = entries
        .iter()
        .map(|entry| status_label(entry.link.status()).len())
        .max()
        .unwrap_or(0);
    let mut output = String::new();
    for entry in entries {
        let status = status_label(entry.link.status());
        let repository = if all_repos {
            format!("{}  ", entry.repository_key.as_str())
        } else {
            String::new()
        };
        let _ = writeln!(
            output,
            "{repository}{status:<width$}  {}:{}  {}  {}:{}",
            entry.link.source().domain.as_str(),
            entry.link.source().id,
            entry.link.link_type().as_str(),
            entry.link.target().domain.as_str(),
            entry.link.target().id,
        );
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{DateTime, Utc};
    use repository_state_domain::{LinkType, PlanId, RecordRef, TodoId};

    fn at(seconds: i64) -> DateTime<Utc> {
        DateTime::from_timestamp(seconds, 0).expect("valid timestamp")
    }

    fn entry() -> Entry {
        let repository = RepositoryKey::new("repo1");
        let link = Link::new(
            &repository,
            RecordRef::plan(&PlanId::new("p1")),
            RecordRef::todo(&TodoId::new("t1")),
            LinkType::Tracks,
            at(0),
        );
        Entry {
            repository_key: repository,
            link,
        }
    }

    #[test]
    fn human_list_includes_endpoints_and_type() {
        let output = human_list(&[entry()], false);
        assert!(output.contains("active"));
        assert!(output.contains("plan:p1  tracks  todo:t1"));
    }

    #[test]
    fn empty_list_reports_no_links() {
        assert_eq!(human_list(&[], false), "No links.\n");
    }

    #[test]
    fn record_ref_parser_accepts_known_kinds() {
        assert_eq!(
            parse_record_ref("plan:p1").unwrap(),
            RecordRef::plan(&PlanId::new("p1"))
        );
        assert_eq!(
            parse_record_ref("todo:t1").unwrap(),
            RecordRef::todo(&TodoId::new("t1"))
        );
        assert!(parse_record_ref("unknown:id").is_err());
        assert!(parse_record_ref("plan:").is_err());
        assert!(parse_record_ref("plan").is_err());
    }

    #[test]
    fn matches_record_filters_by_direction() {
        let entry = entry();
        let plan = RecordRef::plan(&PlanId::new("p1"));
        let todo = RecordRef::todo(&TodoId::new("t1"));
        assert!(matches_record(&entry.link, None, Direction::Both));
        assert!(matches_record(&entry.link, Some(&plan), Direction::From));
        assert!(matches_record(&entry.link, Some(&todo), Direction::To));
        assert!(matches_record(&entry.link, Some(&plan), Direction::Both));
        assert!(matches_record(&entry.link, Some(&todo), Direction::Both));
        assert!(!matches_record(&entry.link, Some(&todo), Direction::From));
        assert!(!matches_record(&entry.link, Some(&plan), Direction::To));
    }
}
