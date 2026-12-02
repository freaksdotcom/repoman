//! `repository-state context` command.

use std::borrow::Cow;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context, anyhow, bail};
use chrono::{DateTime, Utc};
use clap::{Args, Subcommand};
use repository_state_domain::{
    ContextSection, ContextTopic, Link, RecordInfo, RecordRef, RecordTags, RepositoryKey, Status,
    Tags,
};
use repository_state_store::{RecordFilter, RecordStore};
use repository_state_store_sqlite::{SqliteStore, diagnostics};
use serde::Serialize;

use crate::config;
use crate::output::write_stdout;
use crate::repository;

const RECOMMENDED_CONTENT_BYTES: usize = 32 * 1024; // 32 KiB
const HEADINGLESS_WARNING_BYTES: usize = 4 * 1024; // 4 KiB

/// Context subcommands.
#[derive(Debug, Subcommand)]
pub enum ContextCommand {
    /// List context topic catalog entries.
    List(ListArgs),
    /// Read one or more complete context topics. Not implemented yet.
    Read(StubArgs),
    /// Inspect one context topic. Not implemented yet.
    Inspect(StubArgs),
    /// Validate context history. Not implemented yet.
    Validate(StubArgs),
    /// Create or update a context topic. Not implemented yet.
    Put(StubArgs),
    /// Remove a context topic. Not implemented yet.
    Remove(StubArgs),
    /// Migrate repository Markdown context files. Not implemented yet.
    #[command(name = "migrate-markdown")]
    MigrateMarkdown(StubArgs),
}

/// Arguments for `context list`.
#[derive(Debug, Args, Default)]
pub struct ListArgs {
    /// Include removed context topics.
    #[arg(long)]
    pub include_removed: bool,
    /// Filter by tag.
    #[arg(long)]
    pub tag: Option<String>,
    /// Maximum number of topics to return.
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

struct Entry {
    repository_key: RepositoryKey,
    topic: ContextTopic,
}

/// Runs a context subcommand.
pub fn run(
    repo: Option<PathBuf>,
    db: Option<PathBuf>,
    json: bool,
    all_repos: bool,
    command: ContextCommand,
) -> anyhow::Result<()> {
    match command {
        ContextCommand::List(args) => run_list(repo, db, json, all_repos, args),
        ContextCommand::Read(_) => stub("read"),
        ContextCommand::Inspect(_) => stub("inspect"),
        ContextCommand::Validate(_) => stub("validate"),
        ContextCommand::Put(_) => stub("put"),
        ContextCommand::Remove(_) => stub("remove"),
        ContextCommand::MigrateMarkdown(_) => stub("migrate-markdown"),
    }
}

fn stub(command: &str) -> anyhow::Result<()> {
    bail!("context {command} is not implemented yet")
}

fn run_list(
    repo: Option<PathBuf>,
    db: Option<PathBuf>,
    json: bool,
    all_repos: bool,
    args: ListArgs,
) -> anyhow::Result<()> {
    if args.cursor.is_some() || args.fields.is_some() {
        bail!("--cursor and --fields are not implemented yet");
    }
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
    let entries = load_entries(&store, &database_path, repo, all_repos, &args)?;
    let entries = limit_entries(sort_entries(entries), args.limit);
    if json {
        write_stdout(&entries_json(&store, &entries, all_repos)?)?;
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
    args: &ListArgs,
) -> anyhow::Result<Vec<Entry>> {
    let filter = RecordFilter {
        tags: args
            .tag
            .as_deref()
            .map(normalized_tag)
            .transpose()?
            .into_iter()
            .collect(),
        include_removed: args.include_removed,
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
            for topic in store.contexts(&repository_key, &filter)? {
                entries.push(Entry {
                    repository_key: repository_key.clone(),
                    topic,
                });
            }
        }
        return Ok(entries);
    }

    let repository_key = resolve_repository_key(repo)?;
    Ok(store
        .contexts(&repository_key, &filter)?
        .into_iter()
        .map(|topic| Entry {
            repository_key: repository_key.clone(),
            topic,
        })
        .collect())
}

fn normalized_tag(tag: &str) -> anyhow::Result<String> {
    let tags = Tags::try_from(vec![tag.to_owned()])?;
    tags.iter()
        .next()
        .cloned()
        .ok_or_else(|| anyhow!("tag must contain at least one character"))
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

fn sort_entries(mut entries: Vec<Entry>) -> Vec<Entry> {
    entries.sort_by(|left, right| {
        left.repository_key
            .as_str()
            .cmp(right.repository_key.as_str())
            .then_with(|| left.topic.id().cmp(right.topic.id()))
    });
    entries
}

fn limit_entries(mut entries: Vec<Entry>, limit: Option<usize>) -> Vec<Entry> {
    if let Some(limit) = limit {
        entries.truncate(limit);
    }
    entries
}

#[derive(Debug, Serialize)]
struct CatalogEntry {
    id: String,
    #[serde(rename = "abstract")]
    summary: String,
    status: &'static str,
    updated_at: DateTime<Utc>,
    /// UTF-8 bytes in the topic description and section text, not serialized
    /// JSON.
    bytes: usize,
    tags: Vec<String>,
    links: Vec<CatalogLink>,
    headings: Vec<CatalogHeading>,
    warnings: Vec<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    repository_key: Option<String>,
}

#[derive(Debug, Serialize)]
struct CatalogLink {
    #[serde(rename = "type")]
    link_type: &'static str,
    target: CatalogTarget,
}

#[derive(Debug, Serialize)]
struct CatalogTarget {
    kind: &'static str,
    id: String,
}

#[derive(Debug, Serialize)]
struct CatalogHeading {
    id: String,
    title: String,
    /// Nesting depth under the root sections.
    depth: usize,
}

fn entries_json(store: &SqliteStore, entries: &[Entry], all_repos: bool) -> anyhow::Result<String> {
    let catalogs = entries
        .iter()
        .map(|entry| {
            let links =
                store.links_from(&entry.repository_key, &RecordRef::context(entry.topic.id()))?;
            Ok(catalog_entry(
                &entry.topic,
                all_repos.then_some(entry.repository_key.as_str()),
                &links,
            ))
        })
        .collect::<anyhow::Result<Vec<_>>>()?;
    Ok(serde_json::to_string_pretty(&catalogs)?)
}

fn catalog_entry(
    topic: &ContextTopic,
    repository_key: Option<&str>,
    links: &[Link],
) -> CatalogEntry {
    CatalogEntry {
        id: topic.id().as_str().to_owned(),
        summary: topic_abstract(topic),
        status: status_label(topic.status()),
        updated_at: topic.meta().updated_at(),
        bytes: content_bytes(topic),
        tags: topic.tags().iter().cloned().collect(),
        links: catalog_links(links),
        headings: catalog_headings(topic.sections()),
        warnings: topic_warnings(topic),
        repository_key: repository_key.map(ToOwned::to_owned),
    }
}

fn catalog_links(links: &[Link]) -> Vec<CatalogLink> {
    let mut links = links
        .iter()
        .map(|link| CatalogLink {
            link_type: link.link_type().as_str(),
            target: CatalogTarget {
                kind: link.target().domain.as_str(),
                id: link.target().id.clone(),
            },
        })
        .collect::<Vec<_>>();
    links.sort_by(|left, right| {
        left.link_type
            .cmp(right.link_type)
            .then_with(|| left.target.kind.cmp(right.target.kind))
            .then_with(|| left.target.id.cmp(&right.target.id))
    });
    links
}

fn catalog_headings(sections: &[ContextSection]) -> Vec<CatalogHeading> {
    let mut headings = Vec::new();
    flatten_headings(sections, 0, &mut headings);
    headings
}

fn flatten_headings(sections: &[ContextSection], depth: usize, headings: &mut Vec<CatalogHeading>) {
    for section in sections {
        headings.push(CatalogHeading {
            id: section.id().as_str().to_owned(),
            title: section.heading().to_owned(),
            depth,
        });
        flatten_headings(section.children(), depth + 1, headings);
    }
}

fn status_label(status: &Status) -> &'static str {
    match status {
        Status::Draft => "draft",
        Status::Open => "open",
        Status::Active => "active",
        Status::Blocked(_) => "blocked",
        Status::Terminal(state) => state.reason.as_str(),
    }
}

fn topic_abstract(topic: &ContextTopic) -> String {
    let source = if !topic.description().trim().is_empty() {
        Cow::Borrowed(topic.description())
    } else if let Some(section) = first_section_with_description(topic.sections()) {
        Cow::Borrowed(section.description())
    } else {
        topic.title()
    };
    abstract_line(&source)
}

fn first_section_with_description(sections: &[ContextSection]) -> Option<&ContextSection> {
    for section in sections {
        if !section.description().trim().is_empty() {
            return Some(section);
        }
        if let Some(found) = first_section_with_description(section.children()) {
            return Some(found);
        }
    }
    None
}

fn abstract_line(value: &str) -> String {
    let line = value
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("Context topic");
    let line = strip_list_prefix(line);
    let collapsed = line.split_whitespace().collect::<Vec<_>>().join(" ");
    let collapsed = if collapsed.is_empty() {
        "Context topic".to_owned()
    } else {
        collapsed
    };
    truncate_chars(&collapsed, 160)
}

fn strip_list_prefix(mut line: &str) -> &str {
    while let Some(rest) = line
        .strip_prefix('-')
        .or_else(|| line.strip_prefix('*'))
        .or_else(|| line.strip_prefix('>'))
    {
        line = rest.trim_start();
    }
    let digits = line.chars().take_while(char::is_ascii_digit).count();
    if digits > 0 {
        let rest = &line[digits..];
        if let Some(rest) = rest.strip_prefix('.').or_else(|| rest.strip_prefix(')')) {
            return rest.trim_start();
        }
    }
    line
}

fn truncate_chars(value: &str, limit: usize) -> String {
    if value.chars().count() <= limit {
        return value.to_owned();
    }
    let mut truncated = value.chars().take(limit - 1).collect::<String>();
    truncated.push('…');
    truncated
}

fn content_bytes(topic: &ContextTopic) -> usize {
    topic.description().len() + topic.sections().iter().map(section_bytes).sum::<usize>()
}

fn section_bytes(section: &ContextSection) -> usize {
    section.heading().len()
        + section.description().len()
        + section.children().iter().map(section_bytes).sum::<usize>()
}

fn topic_warnings(topic: &ContextTopic) -> Vec<&'static str> {
    let bytes = content_bytes(topic);
    let mut warnings = Vec::new();
    if bytes > RECOMMENDED_CONTENT_BYTES {
        warnings.push("oversized-content");
    }
    if bytes > HEADINGLESS_WARNING_BYTES && topic.sections().is_empty() {
        warnings.push("headingless-content");
    }
    warnings
}

fn human_list(entries: &[Entry], all_repos: bool) -> String {
    if entries.is_empty() {
        return "No context topics.\n".to_owned();
    }
    let width = entries
        .iter()
        .map(|entry| status_label(entry.topic.status()).len())
        .max()
        .unwrap_or(0);
    let mut output = String::new();
    for entry in entries {
        let status = status_label(entry.topic.status());
        let repository = if all_repos {
            format!("{}  ", entry.repository_key.as_str())
        } else {
            String::new()
        };
        let _ = writeln!(
            output,
            "{repository}{status:<width$}  {}  {} bytes",
            entry.topic.id(),
            content_bytes(&entry.topic)
        );
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;
    use repository_state_domain::{SectionId, TopicId};

    fn at(seconds: i64) -> DateTime<Utc> {
        DateTime::from_timestamp(seconds, 0).expect("valid timestamp")
    }

    fn entry(topic: ContextTopic) -> Entry {
        Entry {
            repository_key: RepositoryKey::new("repo1"),
            topic,
        }
    }

    fn topic(description: &str, sections: Vec<ContextSection>) -> ContextTopic {
        ContextTopic::with_sections(
            TopicId::new("topic"),
            "Topic title",
            description,
            sections,
            at(0),
        )
    }

    #[test]
    fn abstract_prefers_the_description_then_a_section_then_the_title() {
        let described = topic("  A short summary.  ", Vec::new());
        assert_eq!(topic_abstract(&described), "A short summary.");

        let sectioned = topic(
            "",
            vec![ContextSection::new(
                SectionId::new("s1"),
                "Heading",
                "Section body",
            )],
        );
        assert_eq!(topic_abstract(&sectioned), "Section body");

        let title_only = topic("", Vec::new());
        assert_eq!(topic_abstract(&title_only), "Topic title");
    }

    #[test]
    fn abstract_strips_markdown_list_prefixes_and_truncates() {
        let listed = topic("- item one\r\n- item two", Vec::new());
        assert_eq!(topic_abstract(&listed), "item one");

        let numbered = topic("1. first item", Vec::new());
        assert_eq!(topic_abstract(&numbered), "first item");

        let long = topic(&"a".repeat(200), Vec::new());
        let value = topic_abstract(&long);
        assert_eq!(value.chars().count(), 160);
        assert!(value.ends_with('…'));
    }

    #[test]
    fn content_bytes_counts_structured_text() {
        let mut parent = ContextSection::new(SectionId::new("s1"), "é", "body");
        parent.add_child(ContextSection::new(SectionId::new("s2"), "child", "x"));
        let topic = topic("summary", vec![parent]);
        assert_eq!(
            content_bytes(&topic),
            "summary".len() + "é".len() + "body".len() + "child".len() + 1
        );
    }

    #[test]
    fn headings_flatten_in_document_order_with_depth() {
        let mut parent = ContextSection::new(SectionId::new("s1"), "Parent", "");
        parent.add_child(ContextSection::new(SectionId::new("s2"), "Child", ""));
        let headings = catalog_headings(&[parent]);
        assert_eq!(
            headings
                .iter()
                .map(|heading| (heading.id.as_str(), heading.title.as_str(), heading.depth))
                .collect::<Vec<_>>(),
            [("s1", "Parent", 0), ("s2", "Child", 1)]
        );
    }

    #[test]
    fn status_labels_use_the_shared_status_set() {
        assert_eq!(status_label(&Status::Draft), "draft");
        assert_eq!(status_label(&Status::Open), "open");
        assert_eq!(status_label(&Status::Active), "active");
        assert_eq!(
            status_label(&Status::Blocked(Default::default())),
            "blocked"
        );
        assert_eq!(
            status_label(&Status::terminal(
                at(1),
                repository_state_domain::TerminalReason::Removed
            )),
            "removed"
        );
    }

    #[test]
    fn human_output_matches_the_legacy_shape() {
        let output = human_list(&[entry(topic("summary", Vec::new()))], false);
        assert!(output.contains("active  topic  7 bytes"));
    }

    #[test]
    fn empty_human_output_reports_no_topics() {
        assert_eq!(human_list(&[], false), "No context topics.\n");
    }

    #[test]
    fn oversized_and_headingless_topics_warn() {
        let large = "a".repeat(HEADINGLESS_WARNING_BYTES + 1);
        assert_eq!(
            topic_warnings(&topic(&large, Vec::new())),
            ["headingless-content"]
        );

        let huge = "a".repeat(RECOMMENDED_CONTENT_BYTES + 1);
        let warnings = topic_warnings(&topic(&huge, Vec::new()));
        assert!(warnings.contains(&"oversized-content"));
        assert!(warnings.contains(&"headingless-content"));
    }

    #[test]
    fn sorts_by_repository_then_id() {
        let entries = vec![
            Entry {
                repository_key: RepositoryKey::new("repo2"),
                topic: ContextTopic::new(TopicId::new("a"), "A", "", at(0)),
            },
            Entry {
                repository_key: RepositoryKey::new("repo1"),
                topic: ContextTopic::new(TopicId::new("b"), "B", "", at(0)),
            },
            Entry {
                repository_key: RepositoryKey::new("repo1"),
                topic: ContextTopic::new(TopicId::new("a"), "A", "", at(0)),
            },
        ];
        let sorted = sort_entries(entries);
        assert_eq!(
            sorted
                .iter()
                .map(|entry| (entry.repository_key.as_str(), entry.topic.id().as_str()))
                .collect::<Vec<_>>(),
            [("repo1", "a"), ("repo1", "b"), ("repo2", "a")]
        );
    }

    #[test]
    fn normalizes_tag_filters() {
        assert_eq!(normalized_tag(" Backend Ops ").unwrap(), "backend-ops");
        assert!(normalized_tag("bad/tag").is_err());
    }
}
