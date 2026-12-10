//! `repository-state context` command.

use std::borrow::Cow;
use std::collections::HashSet;
use std::fmt::Write as _;
use std::io::Read;
use std::path::{Path, PathBuf};

use anyhow::{Context, anyhow, bail};
use chrono::{DateTime, Utc};
use clap::{Args, Subcommand};
use repository_state_domain::{
    ContextSection, ContextTopic, Link, RecordInfo, RecordRef, RecordTags, RepositoryKey,
    SectionId, Status, Tags, TopicId,
};
use repository_state_store::{RecordFilter, RecordStore};
use repository_state_store_sqlite::{SqliteStore, diagnostics};
use serde::{Deserialize, Serialize};

use crate::output::{format_history, write_stdout};
use crate::record_ref::ReferenceKind;
use crate::store::{open_existing, resolve_record_target, resolve_repository_key};

const RECOMMENDED_CONTENT_BYTES: usize = 32 * 1024; // 32 KiB
const HEADINGLESS_WARNING_BYTES: usize = 4 * 1024; // 4 KiB

/// Context subcommands.
#[derive(Debug, Subcommand)]
pub enum ContextCommand {
    /// List context topic catalog entries.
    List(ListArgs),
    /// Read one or more context topics or one section.
    Read(ReadArgs),
    /// List the sections of one context topic.
    Sections(SectionsArgs),
    /// Inspect one complete context topic record.
    Inspect(InspectArgs),
    /// Add a context topic from a JSON document.
    Add(WriteArgs),
    /// Edit a context topic from a JSON document.
    Edit(WriteArgs),
    /// Remove a live context topic.
    Remove(RemoveArgs),
    /// Restore a removed context topic.
    Restore(RestoreArgs),
    /// Show a context topic's revision history.
    History(HistoryArgs),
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

/// Arguments for `context read`.
#[derive(Debug, Args, Default)]
pub struct ReadArgs {
    /// Exact topic ID. Repeat to read multiple topics.
    #[arg(required = true, value_name = "TOPIC_ID")]
    pub topic_id: Vec<String>,
    /// Include removed context topics.
    #[arg(long)]
    pub include_removed: bool,
    /// Read one section instead of the complete topic. Requires one topic ID.
    #[arg(long, value_name = "SECTION_ID")]
    pub section: Option<String>,
}

/// Arguments for `context sections`.
#[derive(Debug, Args)]
pub struct SectionsArgs {
    /// Exact topic ID.
    pub topic_id: String,
    /// Include removed context topics.
    #[arg(long)]
    pub include_removed: bool,
}

/// Arguments for `context inspect`.
#[derive(Debug, Args)]
pub struct InspectArgs {
    /// Exact topic ID.
    pub topic_id: String,
    /// Include removed context topics.
    #[arg(long)]
    pub include_removed: bool,
}

/// Arguments for `context add` and `context edit`.
#[derive(Debug, Args)]
pub struct WriteArgs {
    /// Exact topic ID.
    pub topic_id: String,
    /// JSON document to read, or `-` for stdin.
    #[arg(long)]
    pub file: String,
}

#[derive(Debug, Deserialize)]
struct ContextDocument {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    description: String,
    #[serde(default)]
    last_verified_at: Option<DateTime<Utc>>,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    sections: Vec<ContextSection>,
}

/// Arguments for `context remove`.
#[derive(Debug, Args)]
pub struct RemoveArgs {
    /// Exact topic ID.
    pub topic_id: String,
    /// Confirm the removal.
    #[arg(long)]
    pub approved: bool,
}

/// Arguments for `context restore`.
#[derive(Debug, Args)]
pub struct RestoreArgs {
    /// Exact topic ID.
    pub topic_id: String,
}

/// Arguments for `context history`.
#[derive(Debug, Args)]
pub struct HistoryArgs {
    /// Exact topic ID.
    pub topic_id: String,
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
        ContextCommand::Read(args) => run_read(repo, db, json, all_repos, args),
        ContextCommand::Sections(args) => run_sections(repo, db, json, all_repos, args),
        ContextCommand::Inspect(args) => run_inspect(repo, db, all_repos, args),
        ContextCommand::Add(args) => run_add(repo, db, json, all_repos, args),
        ContextCommand::Edit(args) => run_edit(repo, db, json, all_repos, args),
        ContextCommand::Remove(args) => run_remove(repo, db, json, all_repos, args),
        ContextCommand::Restore(args) => run_restore(repo, db, json, all_repos, args),
        ContextCommand::History(args) => run_history(repo, db, json, all_repos, args),
    }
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
    let (store, database_path) = open_existing(db)?;
    let entries = load_entries(&store, &database_path, repo, all_repos, &args)?;
    let entries = limit_entries(sort_entries(entries), args.limit);
    if json {
        write_stdout(&entries_json(&store, &entries, all_repos)?)?;
    } else {
        write_stdout(&human_list(&entries, all_repos))?;
    }
    Ok(())
}

fn run_read(
    repo: Option<PathBuf>,
    db: Option<PathBuf>,
    json: bool,
    all_repos: bool,
    args: ReadArgs,
) -> anyhow::Result<()> {
    if all_repos {
        bail!("--all-repos cannot be used with context read");
    }
    if args.section.is_some() && args.topic_id.len() != 1 {
        bail!("--section requires exactly one context topic");
    }
    let (store, _) = open_existing(db)?;
    let (repository_key, topic_ids) = resolve_topic_targets(repo, &args.topic_id)?;
    if let Some(section_id) = args.section.as_deref() {
        let topic = load_topic(&store, &repository_key, &topic_ids[0], args.include_removed)?;
        let section_id = SectionId::new(section_id);
        let (section, depth) = find_section_with_depth(topic.sections(), &section_id, 0)
            .ok_or_else(|| anyhow!("context section not found: {}:{}", topic.id(), section_id))?;
        let content = render_section(section, depth + 2);
        if json {
            let section_read = SectionRead {
                id: topic.id().as_str().to_owned(),
                section_id: section.id().as_str().to_owned(),
                heading: catalog_heading(section, depth),
                content,
            };
            write_stdout(&serde_json::to_string_pretty(&section_read)?)?;
        } else {
            write_stdout(&content)?;
        }
        return Ok(());
    }

    let topics = topic_ids
        .iter()
        .map(|topic_id| load_topic(&store, &repository_key, topic_id, args.include_removed))
        .collect::<anyhow::Result<Vec<_>>>()?;
    if json {
        let values = topics
            .iter()
            .map(|topic| topic_json(&store, &repository_key, topic))
            .collect::<anyhow::Result<Vec<_>>>()?;
        let value = if values.len() == 1 {
            values.into_iter().next().expect("one topic value")
        } else {
            serde_json::Value::Array(values)
        };
        write_stdout(&serde_json::to_string_pretty(&value)?)?;
    } else {
        write_stdout(&human_read(&topics))?;
    }
    Ok(())
}

fn resolve_topic_targets(
    repo: Option<PathBuf>,
    values: &[String],
) -> anyhow::Result<(RepositoryKey, Vec<String>)> {
    let mut repository = None;
    let mut ids = Vec::with_capacity(values.len());
    for value in values {
        let (target, id) = resolve_record_target(repo.clone(), value, ReferenceKind::Context)?;
        if let Some(existing) = &repository {
            if existing != &target {
                bail!("context IDs resolve to different repositories; read them separately");
            }
        } else {
            repository = Some(target);
        }
        ids.push(id);
    }
    Ok((
        repository.ok_or_else(|| anyhow!("at least one context topic ID is required"))?,
        ids,
    ))
}

fn run_inspect(
    repo: Option<PathBuf>,
    db: Option<PathBuf>,
    all_repos: bool,
    args: InspectArgs,
) -> anyhow::Result<()> {
    if all_repos {
        bail!("--all-repos cannot be used with context inspect");
    }
    let (store, _) = open_existing(db)?;
    let (repository_key, topic_id) =
        resolve_record_target(repo, &args.topic_id, ReferenceKind::Context)?;
    let topic = load_topic(&store, &repository_key, &topic_id, args.include_removed)?;
    let value = topic_json(&store, &repository_key, &topic)?;
    write_stdout(&serde_json::to_string_pretty(&value)?)
}

fn run_sections(
    repo: Option<PathBuf>,
    db: Option<PathBuf>,
    json: bool,
    all_repos: bool,
    args: SectionsArgs,
) -> anyhow::Result<()> {
    if all_repos {
        bail!("--all-repos cannot be used with context sections");
    }
    let (store, _) = open_existing(db)?;
    let (repository_key, topic_id) =
        resolve_record_target(repo, &args.topic_id, ReferenceKind::Context)?;
    let topic = load_topic(&store, &repository_key, &topic_id, args.include_removed)?;
    let headings = catalog_headings(topic.sections());
    if json {
        write_stdout(&serde_json::to_string_pretty(&headings)?)?;
    } else {
        write_stdout(&human_sections(&headings))?;
    }
    Ok(())
}

fn run_add(
    repo: Option<PathBuf>,
    db: Option<PathBuf>,
    json: bool,
    all_repos: bool,
    args: WriteArgs,
) -> anyhow::Result<()> {
    if all_repos {
        bail!("--all-repos cannot be used with context add");
    }
    validate_topic_id(&args.topic_id)?;
    let (mut store, _) = open_existing(db)?;
    let repository_key = resolve_repository_key(repo)?;
    if store
        .context(&repository_key, &TopicId::new(&args.topic_id))?
        .is_some()
    {
        bail!("context topic already exists: {}", args.topic_id);
    }
    let document = read_document(&args.file)?;
    let topic = topic_from_document(&args.topic_id, document, Utc::now())?;
    let topic = store.save_context(&repository_key, topic, None)?;
    write_topic_result(&store, &repository_key, &topic, json, "added")
}

fn run_edit(
    repo: Option<PathBuf>,
    db: Option<PathBuf>,
    json: bool,
    all_repos: bool,
    args: WriteArgs,
) -> anyhow::Result<()> {
    if all_repos {
        bail!("--all-repos cannot be used with context edit");
    }
    let (mut store, _) = open_existing(db)?;
    let (repository_key, topic_id) =
        resolve_record_target(repo, &args.topic_id, ReferenceKind::Context)?;
    validate_topic_id(&topic_id)?;
    let current = load_topic(&store, &repository_key, &topic_id, false)?;
    let document = read_document(&args.file)?;
    let mut topic = current.clone();
    apply_document(&mut topic, &topic_id, document)?;
    if topic == current {
        bail!("context topic is unchanged: {topic_id}");
    }
    let revision = current.meta().revision();
    topic.touch(Utc::now());
    let topic = store.save_context(&repository_key, topic, Some(revision))?;
    write_topic_result(&store, &repository_key, &topic, json, "edited")
}

fn run_remove(
    repo: Option<PathBuf>,
    db: Option<PathBuf>,
    json: bool,
    all_repos: bool,
    args: RemoveArgs,
) -> anyhow::Result<()> {
    if all_repos {
        bail!("--all-repos cannot be used with context remove");
    }
    let (mut store, _) = open_existing(db)?;
    let (repository_key, topic_id) =
        resolve_record_target(repo, &args.topic_id, ReferenceKind::Context)?;
    let mut args = args;
    args.topic_id = topic_id;
    let topic = remove_context(&mut store, &repository_key, &args)?;
    write_topic_result(&store, &repository_key, &topic, json, "removed")
}

fn remove_context(
    store: &mut SqliteStore,
    repository: &RepositoryKey,
    args: &RemoveArgs,
) -> anyhow::Result<ContextTopic> {
    if !args.approved {
        bail!("removal requires explicit user approval and --approved");
    }
    let current = load_topic(store, repository, &args.topic_id, false)?;
    if current.status().is_terminal() {
        bail!("only live context topics can be removed");
    }
    let revision = current.meta().revision();
    let mut topic = current;
    topic.mark_removed(Utc::now());
    Ok(store.save_context(repository, topic, Some(revision))?)
}

fn run_restore(
    repo: Option<PathBuf>,
    db: Option<PathBuf>,
    json: bool,
    all_repos: bool,
    args: RestoreArgs,
) -> anyhow::Result<()> {
    if all_repos {
        bail!("--all-repos cannot be used with context restore");
    }
    let (mut store, _) = open_existing(db)?;
    let (repository_key, topic_id) =
        resolve_record_target(repo, &args.topic_id, ReferenceKind::Context)?;
    let topic = restore_context(&mut store, &repository_key, &topic_id)?;
    write_topic_result(&store, &repository_key, &topic, json, "restored")
}

fn restore_context(
    store: &mut SqliteStore,
    repository: &RepositoryKey,
    topic_id: &str,
) -> anyhow::Result<ContextTopic> {
    let current = store
        .context(repository, &TopicId::new(topic_id))?
        .ok_or_else(|| anyhow!("context topic not found: {topic_id}"))?;
    if !current.status().is_removed() {
        bail!("only removed context topics can be restored");
    }
    let revision = current.meta().revision();
    let mut topic = current;
    topic.set_status(Status::Active);
    topic.touch(Utc::now());
    Ok(store.save_context(repository, topic, Some(revision))?)
}

fn run_history(
    repo: Option<PathBuf>,
    db: Option<PathBuf>,
    json: bool,
    all_repos: bool,
    args: HistoryArgs,
) -> anyhow::Result<()> {
    if all_repos {
        bail!("--all-repos cannot be used with context history");
    }
    let (repository_key, topic_id) =
        resolve_record_target(repo, &args.topic_id, ReferenceKind::Context)?;
    validate_topic_id(&topic_id)?;
    let (store, _) = open_existing(db)?;
    let entries = store.context_history(&repository_key, &TopicId::new(&topic_id))?;
    if entries.is_empty() {
        bail!("context topic not found: {}", topic_id);
    }
    if json {
        write_stdout(&serde_json::to_string_pretty(&entries)?)
    } else {
        write_stdout(&format_history(&entries))
    }
}

fn read_document(path: &str) -> anyhow::Result<ContextDocument> {
    let content = if path == "-" {
        let mut content = String::new();
        std::io::stdin()
            .read_to_string(&mut content)
            .context("read context JSON from stdin")?;
        content
    } else {
        std::fs::read_to_string(path).with_context(|| format!("read context JSON {path}"))?
    };
    serde_json::from_str(&content).with_context(|| format!("parse context JSON from {path}"))
}

fn topic_from_document(
    topic_id: &str,
    document: ContextDocument,
    created_at: DateTime<Utc>,
) -> anyhow::Result<ContextTopic> {
    validate_document_id(document.id.as_deref(), topic_id)?;
    let title = document_title(topic_id, document.title)?;
    let tags = document_tags(document.tags)?;
    validate_sections(&document.sections)?;
    let mut topic = ContextTopic::new(
        TopicId::new(topic_id),
        title,
        document.description,
        created_at,
    );
    topic.set_last_verified_at(document.last_verified_at);
    topic.set_sections(document.sections);
    topic.set_tags(tags);
    Ok(topic)
}

fn apply_document(
    topic: &mut ContextTopic,
    topic_id: &str,
    document: ContextDocument,
) -> anyhow::Result<()> {
    validate_document_id(document.id.as_deref(), topic_id)?;
    let title = document_title(topic_id, document.title)?;
    let tags = document_tags(document.tags)?;
    validate_sections(&document.sections)?;
    topic.set_title(title);
    topic.set_description(document.description);
    topic.set_last_verified_at(document.last_verified_at);
    topic.set_sections(document.sections);
    topic.set_tags(tags);
    Ok(())
}

fn validate_document_id(id: Option<&str>, topic_id: &str) -> anyhow::Result<()> {
    if let Some(id) = id
        && id != topic_id
    {
        bail!("document ID {id:?} does not match topic ID {topic_id:?}");
    }
    Ok(())
}

fn document_title(topic_id: &str, title: Option<String>) -> anyhow::Result<String> {
    let title = title.unwrap_or_else(|| topic_id.to_owned());
    let title = title.trim();
    if !(1..=200).contains(&title.chars().count()) {
        bail!("title must contain 1-200 characters");
    }
    Ok(title.to_owned())
}

fn document_tags(tags: Vec<String>) -> anyhow::Result<Tags> {
    let tags = Tags::try_from(tags)?;
    if tags.len() > 32 {
        bail!("a context topic may carry at most 32 tags");
    }
    Ok(tags)
}

fn validate_sections(sections: &[ContextSection]) -> anyhow::Result<()> {
    let mut count = 0;
    let mut total_bytes = 0;
    let mut ids = HashSet::new();
    validate_section_tree(sections, &mut count, &mut total_bytes, &mut ids)?;
    if count > 100 {
        bail!("a context topic may contain at most 100 sections");
    }
    if total_bytes > 1024 * 1024 {
        bail!("context section text exceeds 1 MiB");
    }
    Ok(())
}

fn validate_section_tree(
    sections: &[ContextSection],
    count: &mut usize,
    total_bytes: &mut usize,
    ids: &mut HashSet<String>,
) -> anyhow::Result<()> {
    for section in sections {
        *count += 1;
        if section.id().as_str().is_empty() {
            bail!("section IDs must be non-empty");
        }
        if !ids.insert(section.id().as_str().to_owned()) {
            bail!("duplicate section ID: {}", section.id());
        }
        let bytes = section.description().len();
        if bytes > 256 * 1024 {
            bail!("section {} exceeds 256 KiB", section.id());
        }
        *total_bytes += bytes;
        validate_section_tree(section.children(), count, total_bytes, ids)?;
    }
    Ok(())
}

fn validate_topic_id(value: &str) -> anyhow::Result<()> {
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
        bail!("topic ID must contain 1-64 lowercase letters, digits, or internal hyphens")
    }
}

fn write_topic_result(
    store: &SqliteStore,
    repository: &RepositoryKey,
    topic: &ContextTopic,
    json: bool,
    action: &str,
) -> anyhow::Result<()> {
    if json {
        write_stdout(&serde_json::to_string_pretty(&topic_json(
            store, repository, topic,
        )?)?)
    } else {
        write_stdout(&format!("{action} {}  {}\n", topic.id(), topic.title()))
    }
}

fn load_topic(
    store: &SqliteStore,
    repository: &RepositoryKey,
    topic_id: &str,
    include_removed: bool,
) -> anyhow::Result<ContextTopic> {
    let topic = store
        .context(repository, &TopicId::new(topic_id))?
        .ok_or_else(|| anyhow!("context topic not found: {topic_id}"))?;
    if !include_removed && topic.status().is_removed() {
        bail!("context topic not found: {topic_id}");
    }
    Ok(topic)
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
    #[serde(skip_serializing_if = "Option::is_none")]
    record_ref: Option<String>,
    #[serde(rename = "abstract")]
    summary: String,
    status: &'static str,
    updated_at: DateTime<Utc>,
    /// UTF-8 bytes in the topic description and section text, not serialized
    /// JSON.
    bytes: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_verified_at: Option<DateTime<Utc>>,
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
pub(crate) struct CatalogHeading {
    pub(crate) id: String,
    pub(crate) title: String,
    /// Nesting depth under the root sections.
    pub(crate) depth: usize,
}

#[derive(Debug, Serialize)]
struct SectionRead {
    id: String,
    section_id: String,
    heading: CatalogHeading,
    content: String,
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
        record_ref: repository_key.map(|key| format!("context:{key}:{}", topic.id().as_str())),
        summary: topic_abstract(topic),
        status: status_label(topic.status()),
        updated_at: topic.meta().updated_at(),
        bytes: content_bytes(topic),
        last_verified_at: topic.last_verified_at(),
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

fn topic_json(
    store: &SqliteStore,
    repository: &RepositoryKey,
    topic: &ContextTopic,
) -> anyhow::Result<serde_json::Value> {
    let links = store.links_from(repository, &RecordRef::context(topic.id()))?;
    let mut value = serde_json::to_value(topic)?;
    if let Some(object) = value.as_object_mut() {
        object.insert(
            "links".to_owned(),
            serde_json::to_value(catalog_links(&links))?,
        );
    }
    Ok(value)
}

fn human_read(topics: &[ContextTopic]) -> String {
    if topics.len() == 1 {
        return render_topic(&topics[0]);
    }
    let mut output = String::new();
    for (index, topic) in topics.iter().enumerate() {
        if index > 0 {
            output.push('\n');
        }
        let _ = writeln!(output, "== {} ==", topic.id());
        output.push_str(&render_topic(topic));
    }
    output
}

fn render_topic(topic: &ContextTopic) -> String {
    let mut output = String::new();
    let _ = writeln!(output, "# {}", topic.title());
    if let Some(last_verified) = topic.last_verified_at() {
        output.push('\n');
        let _ = writeln!(
            output,
            "Last verified: {}",
            last_verified.format("%Y-%m-%d")
        );
    }
    if !topic.description().trim().is_empty() {
        output.push('\n');
        output.push_str(topic.description().trim());
        output.push('\n');
    }
    for section in topic.sections() {
        output.push('\n');
        render_section_into(section, 2, &mut output);
    }
    output
}

fn render_section(section: &ContextSection, level: usize) -> String {
    let mut output = String::new();
    render_section_into(section, level, &mut output);
    output
}

fn render_section_into(section: &ContextSection, level: usize, output: &mut String) {
    let level = level.clamp(1, 6);
    let _ = writeln!(output, "{} {}", "#".repeat(level), section.heading());
    if !section.description().trim().is_empty() {
        output.push('\n');
        output.push_str(section.description().trim());
        output.push('\n');
    }
    for child in section.children() {
        output.push('\n');
        render_section_into(child, level + 1, output);
    }
}

pub(crate) fn catalog_headings(sections: &[ContextSection]) -> Vec<CatalogHeading> {
    let mut headings = Vec::new();
    flatten_headings(sections, 0, &mut headings);
    headings
}

fn flatten_headings(sections: &[ContextSection], depth: usize, headings: &mut Vec<CatalogHeading>) {
    for section in sections {
        headings.push(catalog_heading(section, depth));
        flatten_headings(section.children(), depth + 1, headings);
    }
}

fn catalog_heading(section: &ContextSection, depth: usize) -> CatalogHeading {
    CatalogHeading {
        id: section.id().as_str().to_owned(),
        title: section.heading().to_owned(),
        depth,
    }
}

fn find_section_with_depth<'a>(
    sections: &'a [ContextSection],
    id: &SectionId,
    depth: usize,
) -> Option<(&'a ContextSection, usize)> {
    for section in sections {
        if section.id() == id {
            return Some((section, depth));
        }
        if let Some(found) = find_section_with_depth(section.children(), id, depth + 1) {
            return Some(found);
        }
    }
    None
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

pub(crate) fn topic_abstract(topic: &ContextTopic) -> String {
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

pub(crate) fn topic_warnings(topic: &ContextTopic) -> Vec<&'static str> {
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
        let id = if all_repos {
            format!(
                "context:{}:{}",
                entry.repository_key.as_str(),
                entry.topic.id().as_str()
            )
        } else {
            entry.topic.id().as_str().to_owned()
        };
        let _ = writeln!(
            output,
            "{status:<width$}  {id}  {} bytes",
            content_bytes(&entry.topic)
        );
    }
    output
}

fn human_sections(headings: &[CatalogHeading]) -> String {
    if headings.is_empty() {
        return "No sections.\n".to_owned();
    }
    let mut output = String::new();
    for heading in headings {
        let _ = writeln!(
            output,
            "{}{}  {}  {}",
            "  ".repeat(heading.depth),
            heading.depth,
            heading.id,
            heading.title
        );
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;
    use repository_state_domain::{ChangeAction, LinkType, Revision, SectionId, TodoId, TopicId};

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
    fn json_document_accepts_inspect_shape_and_normalizes_tags() {
        let document: ContextDocument = serde_json::from_value(serde_json::json!({
            "id": "topic",
            "revision": 3,
            "title": "Title",
            "status": "active",
            "created_at": "2026-08-14T00:00:00Z",
            "updated_at": "2026-08-14T00:00:00Z",
            "started_at": null,
            "description": "Body",
            "last_verified_at": "2026-08-16T00:00:00Z",
            "tags": ["Backend Ops"],
            "sections": [{
                "id": "s1",
                "heading": "Heading",
                "description": "Section body",
                "children": [{
                    "id": "s2",
                    "heading": "Child",
                    "description": "",
                    "children": []
                }]
            }],
            "links": []
        }))
        .unwrap();
        let topic = topic_from_document("topic", document, at(0)).unwrap();
        assert_eq!(topic.title(), "Title");
        assert_eq!(topic.description(), "Body");
        assert_eq!(
            topic.last_verified_at(),
            Some(
                DateTime::parse_from_rfc3339("2026-08-16T00:00:00Z")
                    .unwrap()
                    .with_timezone(&Utc)
            )
        );
        assert_eq!(
            topic.tags().iter().map(String::as_str).collect::<Vec<_>>(),
            ["backend-ops"]
        );
        assert_eq!(topic.sections().len(), 1);
        assert_eq!(topic.sections()[0].children().len(), 1);
    }

    #[test]
    fn json_document_rejects_id_mismatches_and_duplicate_section_ids() {
        let mismatch = ContextDocument {
            id: Some("other".to_owned()),
            title: Some("Title".to_owned()),
            description: String::new(),
            last_verified_at: None,
            tags: Vec::new(),
            sections: Vec::new(),
        };
        assert!(topic_from_document("topic", mismatch, at(0)).is_err());

        let duplicate = ContextDocument {
            id: Some("topic".to_owned()),
            title: Some("Title".to_owned()),
            description: String::new(),
            last_verified_at: None,
            tags: Vec::new(),
            sections: vec![
                ContextSection::new(SectionId::new("same"), "One", ""),
                ContextSection::new(SectionId::new("same"), "Two", ""),
            ],
        };
        assert!(topic_from_document("topic", duplicate, at(0)).is_err());
    }

    #[test]
    fn applying_a_document_preserves_topic_status() {
        let mut current = topic("Old", Vec::new());
        current.set_status(Status::Blocked(Default::default()));
        let document = ContextDocument {
            id: Some("topic".to_owned()),
            title: Some("New title".to_owned()),
            description: "New body".to_owned(),
            last_verified_at: None,
            tags: Vec::new(),
            sections: Vec::new(),
        };
        apply_document(&mut current, "topic", document).unwrap();
        assert_eq!(current.title(), "New title");
        assert_eq!(current.description(), "New body");
        assert_eq!(current.status(), &Status::Blocked(Default::default()));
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
    fn human_sections_indent_by_depth() {
        let mut parent = ContextSection::new(SectionId::new("s1"), "Parent", "");
        parent.add_child(ContextSection::new(SectionId::new("s2"), "Child", ""));
        let headings = catalog_headings(&[parent]);
        assert_eq!(human_sections(&headings), "0  s1  Parent\n  1  s2  Child\n");
        assert_eq!(human_sections(&[]), "No sections.\n");
    }

    #[test]
    fn renders_topic_content_from_the_section_tree() {
        let mut parent = ContextSection::new(SectionId::new("s1"), "Parent", "Parent body");
        parent.add_child(ContextSection::new(
            SectionId::new("s2"),
            "Child",
            "Child body",
        ));
        let output = render_topic(&topic("Summary", vec![parent]));
        assert_eq!(
            output,
            "# Topic title\n\nSummary\n\n## Parent\n\nParent body\n\n### Child\n\nChild body\n"
        );
    }

    #[test]
    fn renders_last_verified_before_the_description() {
        let mut topic = topic("Summary", Vec::new());
        topic.set_last_verified_at(Some(at(0)));
        assert_eq!(
            render_topic(&topic),
            "# Topic title\n\nLast verified: 1970-01-01\n\nSummary\n"
        );
    }

    #[test]
    fn section_read_finds_nested_sections_and_renders_their_subtree() {
        let mut parent = ContextSection::new(SectionId::new("s1"), "Parent", "Parent body");
        parent.add_child(ContextSection::new(
            SectionId::new("s2"),
            "Child",
            "Child body",
        ));
        let sections = vec![parent];
        let (section, depth) =
            find_section_with_depth(&sections, &SectionId::new("s2"), 0).expect("section exists");
        assert_eq!(depth, 1);
        assert_eq!(
            render_section(section, depth + 2),
            "### Child\n\nChild body\n"
        );
    }

    #[test]
    fn multi_topic_read_separates_topics() {
        let first = ContextTopic::new(TopicId::new("a"), "A", "", at(0));
        let second = ContextTopic::new(TopicId::new("b"), "B", "", at(0));
        assert_eq!(
            human_read(&[first, second]),
            "== a ==\n# A\n\n== b ==\n# B\n"
        );
    }

    #[test]
    fn record_json_includes_outgoing_links() {
        let mut store = SqliteStore::open_in_memory().unwrap();
        let repository = RepositoryKey::new("repo1");
        let topic = topic("summary", Vec::new());
        store
            .save_context(&repository, topic.clone(), None)
            .expect("save context");
        store
            .save_link(
                &repository,
                Link::new(
                    &repository,
                    RecordRef::context(topic.id()),
                    RecordRef::todo(&TodoId::new("t1")),
                    LinkType::References,
                    at(0),
                ),
                None,
            )
            .expect("save link");

        let value = topic_json(&store, &repository, &topic).expect("serialize topic");
        assert_eq!(value["links"][0]["type"], "references");
        assert_eq!(value["links"][0]["target"]["kind"], "todo");
        assert_eq!(value["links"][0]["target"]["id"], "t1");
    }

    #[test]
    fn load_topic_hides_removed_topics_unless_requested() {
        let mut store = SqliteStore::open_in_memory().unwrap();
        let repository = RepositoryKey::new("repo1");
        let mut removed = topic("summary", Vec::new());
        removed.mark_removed(at(1));
        store
            .save_context(&repository, removed, None)
            .expect("save removed context");

        assert!(load_topic(&store, &repository, "topic", false).is_err());
        assert!(load_topic(&store, &repository, "topic", true).is_ok());
    }

    fn remove_args(topic_id: &str, approved: bool) -> RemoveArgs {
        RemoveArgs {
            topic_id: topic_id.to_owned(),
            approved,
        }
    }

    #[test]
    fn remove_requires_approval_and_hides_the_topic() {
        let mut store = SqliteStore::open_in_memory().unwrap();
        let repository = RepositoryKey::new("repo1");
        store
            .save_context(&repository, topic("summary", Vec::new()), None)
            .unwrap();

        assert!(remove_context(&mut store, &repository, &remove_args("topic", false)).is_err());
        let removed = remove_context(&mut store, &repository, &remove_args("topic", true)).unwrap();
        assert!(removed.status().is_removed());
        assert!(load_topic(&store, &repository, "topic", false).is_err());
        assert!(load_topic(&store, &repository, "topic", true).is_ok());
        assert!(remove_context(&mut store, &repository, &remove_args("topic", true)).is_err());
    }

    #[test]
    fn remove_rejects_terminal_topics() {
        let mut store = SqliteStore::open_in_memory().unwrap();
        let repository = RepositoryKey::new("repo1");
        let mut cancelled = topic("summary", Vec::new());
        cancelled.mark_cancelled(at(1));
        store.save_context(&repository, cancelled, None).unwrap();

        let error =
            remove_context(&mut store, &repository, &remove_args("topic", true)).unwrap_err();
        assert!(error.to_string().contains("only live context topics"));
    }

    #[test]
    fn restore_reopens_a_removed_topic() {
        let mut store = SqliteStore::open_in_memory().unwrap();
        let repository = RepositoryKey::new("repo1");
        store
            .save_context(
                &repository,
                topic(
                    "summary",
                    vec![ContextSection::new(SectionId::new("s1"), "Heading", "Body")],
                ),
                None,
            )
            .unwrap();
        remove_context(&mut store, &repository, &remove_args("topic", true)).unwrap();

        let restored = restore_context(&mut store, &repository, "topic").unwrap();
        assert_eq!(restored.status(), &Status::Active);
        assert_eq!(restored.sections().len(), 1);
        assert!(load_topic(&store, &repository, "topic", false).is_ok());
        assert!(restore_context(&mut store, &repository, "topic").is_err());
    }

    #[test]
    fn history_lists_revisions_newest_first() {
        let mut store = SqliteStore::open_in_memory().unwrap();
        let repository = RepositoryKey::new("repo1");
        store
            .save_context(&repository, topic("summary", Vec::new()), None)
            .unwrap();

        let mut edited = store
            .context(&repository, &TopicId::new("topic"))
            .unwrap()
            .unwrap();
        edited.set_title("Edited");
        edited.touch(at(2));
        store
            .save_context(&repository, edited, Some(Revision::FIRST))
            .unwrap();

        let mut removed = store
            .context(&repository, &TopicId::new("topic"))
            .unwrap()
            .unwrap();
        removed.mark_removed(at(3));
        store
            .save_context(
                &repository,
                removed,
                Some(Revision::FIRST.checked_next().unwrap()),
            )
            .unwrap();

        let mut restored = store
            .context(&repository, &TopicId::new("topic"))
            .unwrap()
            .unwrap();
        restored.set_status(Status::Active);
        restored.touch(at(4));
        store
            .save_context(&repository, restored, Some(Revision::new(3).unwrap()))
            .unwrap();

        let history = store
            .context_history(&repository, &TopicId::new("topic"))
            .unwrap();
        let revisions = history
            .iter()
            .map(|entry| entry.revision.get())
            .collect::<Vec<_>>();
        assert_eq!(revisions, [4, 3, 2, 1]);
        let actions = history
            .iter()
            .map(|entry| entry.action.as_ref().map(ChangeAction::as_str))
            .collect::<Vec<_>>();
        assert_eq!(
            actions,
            [
                Some("restore"),
                Some("remove"),
                Some("edit"),
                Some("create")
            ]
        );
        assert_eq!(history[2].title, "Edited");
        assert!(history[1].terminal_reason.is_some());
        let human = format_history(&history);
        assert!(human.contains("4  restore  active"));
        assert!(human.contains("3  remove  removed"));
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
        assert_eq!(
            status_label(&Status::terminal(
                at(1),
                repository_state_domain::TerminalReason::Skipped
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
