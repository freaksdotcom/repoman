//! Embedding index, vector status, and semantic search commands.

use std::path::PathBuf;

use anyhow::{Context, anyhow, bail};
use clap::{Args, Subcommand};
use repository_state_domain::{LinkDomain, RepositoryKey};
use repository_state_store::{ChunkAnchorId, EmbeddingConfig, SemanticSearchHit};
use repository_state_store_sqlite::{Embedder, HttpEmbedder, SqliteStore, diagnostics};

use crate::config;
use crate::output::write_stdout;
use crate::store::{open_existing, resolve_repository_key};

/// Arguments for `index`.
#[derive(Debug, Args, Default)]
pub struct IndexArgs {
    /// Index every known repository.
    #[arg(long)]
    pub all: bool,
}

/// Arguments for `reindex`.
#[derive(Debug, Args, Default)]
pub struct ReindexArgs {
    /// Reindex every known repository.
    #[arg(long)]
    pub all: bool,
}

/// Arguments for `search`.
#[derive(Debug, Args)]
pub struct SearchArgs {
    /// Search text.
    pub query: String,
    /// Restrict results to todo, context, or plan.
    #[arg(long)]
    pub domain: Option<String>,
    /// Maximum results.
    #[arg(long, default_value_t = 5)]
    pub limit: usize,
    /// Run an incremental index before searching.
    #[arg(long)]
    pub refresh: bool,
}

/// Arguments for the nested `vector` command.
#[derive(Debug, Args)]
pub struct VectorArgs {
    #[command(subcommand)]
    pub command: VectorCommand,
}

/// Vector maintenance subcommands.
#[derive(Debug, Subcommand)]
pub enum VectorCommand {
    /// Show vector index configuration and counts.
    Status,
}

/// Runs `index`.
pub fn run_index(
    repo: Option<PathBuf>,
    db: Option<PathBuf>,
    all_repos: bool,
    json: bool,
    args: IndexArgs,
) -> anyhow::Result<()> {
    run_index_mode(repo, db, all_repos || args.all, json, false)
}

/// Runs `reindex`.
pub fn run_reindex(
    repo: Option<PathBuf>,
    db: Option<PathBuf>,
    all_repos: bool,
    json: bool,
    args: ReindexArgs,
) -> anyhow::Result<()> {
    run_index_mode(repo, db, all_repos || args.all, json, true)
}

/// Runs `vector status`.
pub fn run_vector(db: Option<PathBuf>, json: bool, args: VectorArgs) -> anyhow::Result<()> {
    match args.command {
        VectorCommand::Status => {
            let (store, _) = open_existing(db)?;
            let status = store.vector_status()?;
            if json {
                write_stdout(&serde_json::to_string_pretty(&status)?)
            } else {
                write_stdout(&human_status(&status))
            }
        }
    }
}

/// Runs `search`.
pub fn run_search(
    repo: Option<PathBuf>,
    db: Option<PathBuf>,
    all_repos: bool,
    json: bool,
    args: SearchArgs,
) -> anyhow::Result<()> {
    if args.limit == 0 {
        bail!("--limit must be greater than zero");
    }
    let domain =
        match args.domain.as_deref() {
            Some(value) => Some(LinkDomain::from_text(value).ok_or_else(|| {
                anyhow!("invalid domain {value:?}; expected todo, context, or plan")
            })?),
            None => None,
        };
    let (_, config) = config::load_default_config().context("load config")?;
    let embedding = config
        .embedding_config()
        .map_err(|error| anyhow!("state-embedding-unconfigured: {error}"))?
        .ok_or_else(|| anyhow!("state-embedding-unconfigured: embedding is not configured"))?;
    let embedder = build_embedder(&embedding)?;
    let (mut store, database_path) = open_existing(db)?;
    let repositories = select_repositories(&store, &database_path, repo, all_repos)?;
    if args.refresh {
        let mut progress = std::io::stderr().lock();
        store.index_repositories(
            &repositories,
            &embedding,
            &embedder,
            false,
            all_repos,
            &mut progress,
        )?;
    }
    let query = embedder.embed(&[args.text()])?;
    let query = query
        .into_iter()
        .next()
        .ok_or_else(|| anyhow!("embedding provider returned no query vector"))?;
    let mut hits = Vec::new();
    for repository in &repositories {
        for hit in store.search_vectors(repository, &query, args.limit, domain)? {
            let title = first_line(&hit.text);
            hits.push(SemanticSearchHit {
                repository: repository.clone(),
                domain: hit.domain,
                record_id: hit.record_id,
                section_id: hit.section_id.map(ChunkAnchorId::new),
                revision: hit.record_revision,
                distance: hit.distance,
                title,
                snippet: snippet(&hit.text),
                stale: hit.stale,
            });
        }
    }
    hits.sort_by(|left, right| left.distance.total_cmp(&right.distance));
    hits.truncate(args.limit);
    if json {
        write_stdout(&serde_json::to_string_pretty(&hits)?)
    } else {
        write_stdout(&human_hits(&hits))
    }
}

impl SearchArgs {
    fn text(&self) -> String {
        self.query.clone()
    }
}

fn run_index_mode(
    repo: Option<PathBuf>,
    db: Option<PathBuf>,
    all_repos: bool,
    json: bool,
    rebuild: bool,
) -> anyhow::Result<()> {
    if all_repos && repo.is_some() {
        bail!("--repo and --all cannot be combined");
    }
    let (_, config) = config::load_default_config().context("load config")?;
    let embedding = config
        .embedding_config()
        .map_err(|error| anyhow!("state-embedding-unconfigured: {error}"))?
        .ok_or_else(|| anyhow!("state-embedding-unconfigured: embedding is not configured"))?;
    let embedder = build_embedder(&embedding)?;
    let (mut store, database_path) = open_existing(db)?;
    let repositories = select_repositories(&store, &database_path, repo, all_repos)?;
    let mut progress = std::io::stderr().lock();
    let summary = store.index_repositories(
        &repositories,
        &embedding,
        &embedder,
        rebuild,
        all_repos,
        &mut progress,
    )?;
    if json {
        write_stdout(&serde_json::to_string_pretty(&summary)?)
    } else {
        write_stdout(&format!(
            "embedded={} reused={} removed={} stale={} failed={}\n",
            summary.embedded, summary.reused, summary.removed, summary.stale, summary.failed
        ))
    }
}

fn build_embedder(config: &EmbeddingConfig) -> anyhow::Result<HttpEmbedder> {
    let api_key = std::env::var("REPOSITORY_STATE_EMBEDDING_API_KEY").ok();
    HttpEmbedder::new(config, api_key).map_err(Into::into)
}

fn select_repositories(
    store: &SqliteStore,
    database_path: &std::path::Path,
    repo: Option<PathBuf>,
    all_repos: bool,
) -> anyhow::Result<Vec<RepositoryKey>> {
    if all_repos {
        let diagnostics = diagnostics::diagnose(database_path)?;
        return Ok(diagnostics
            .repositories
            .into_iter()
            .map(|repository| RepositoryKey::new(repository.repository_key))
            .collect());
    }
    let _ = store;
    Ok(vec![resolve_repository_key(repo)?])
}

fn human_status(status: &repository_state_store::VectorStatus) -> String {
    let mut output = String::new();
    output.push_str(&format!("configured: {}\n", status.configured));
    output.push_str(&format!(
        "model: {}\n",
        status
            .embedding_model
            .as_ref()
            .map(|model| model.as_str())
            .unwrap_or("<none>")
    ));
    output.push_str(&format!(
        "dimension: {}\n",
        status
            .vector_dim
            .map(|dimension| dimension.get().to_string())
            .unwrap_or_else(|| "<none>".to_owned())
    ));
    output.push_str(&format!(
        "normalize: {}\n",
        status
            .normalize
            .map(|value| value.to_string())
            .unwrap_or_else(|| "<none>".to_owned())
    ));
    output.push_str(&format!(
        "chunk_max_bytes: {}\n",
        status
            .chunk_max_bytes
            .map(|value| value.to_string())
            .unwrap_or_else(|| "<none>".to_owned())
    ));
    output.push_str(&format!("generation: {}\n", status.index_generation));
    output.push_str(&format!("chunks: {}\n", status.chunks));
    output.push_str(&format!("stale_chunks: {}\n", status.stale_chunks));
    output.push_str(&format!("missing_vectors: {}\n", status.missing_vectors));
    output
}

fn human_hits(hits: &[SemanticSearchHit]) -> String {
    if hits.is_empty() {
        return "No matches.\n".to_owned();
    }
    let mut output = String::new();
    for hit in hits {
        let stale = if hit.stale { " stale" } else { "" };
        let section = hit
            .section_id
            .as_ref()
            .map(|section| format!("/{}", section.as_str()))
            .unwrap_or_default();
        output.push_str(&format!(
            "{:.4}  {}:{}{}  {}{}\n",
            hit.distance,
            hit.domain.as_str(),
            hit.record_id,
            section,
            hit.title,
            stale
        ));
    }
    output
}

fn first_line(text: &str) -> String {
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("record")
        .to_owned()
}

fn snippet(text: &str) -> String {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() <= 160 {
        collapsed
    } else {
        let mut value = collapsed.chars().take(159).collect::<String>();
        value.push('…');
        value
    }
}
