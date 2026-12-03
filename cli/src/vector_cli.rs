//! Embedding index, vector status, and semantic search commands.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use anyhow::{Context, anyhow, bail};
use chrono::Utc;
use clap::{Args, Subcommand};
use repository_state_domain::{LinkDomain, RepositoryKey};
use repository_state_store::{ChunkAnchorId, EmbeddingConfig, IndexSummary, SemanticSearchHit};
use repository_state_store_sqlite::{SqliteStore, StoredVectorChunk, VectorMetadata, diagnostics};

use crate::chunking::{ChunkCandidate, chunks_for_repository};
use crate::config;
use crate::embedder::{Embedder, HttpEmbedder};
use crate::output::{write_stderr, write_stdout};
use crate::store::{open_existing, resolve_repository_key};

const EMBED_BATCH_SIZE: usize = 32;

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
        index_repositories(
            &mut store,
            &repositories,
            &embedding,
            &embedder,
            false,
            all_repos,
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
    let summary = index_repositories(
        &mut store,
        &repositories,
        &embedding,
        &embedder,
        rebuild,
        all_repos,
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

fn index_repositories(
    store: &mut SqliteStore,
    repositories: &[RepositoryKey],
    config: &EmbeddingConfig,
    embedder: &dyn Embedder,
    rebuild: bool,
    all_scope: bool,
) -> anyhow::Result<IndexSummary> {
    let action = if rebuild { "reindexing" } else { "indexing" };
    write_stderr(&format!(
        "{action} repositories={} model={} dimension={} normalize={} chunk_max_bytes={}",
        repositories.len(),
        config.model.as_str(),
        config.dimension.get(),
        config.normalize,
        config.chunk_max_bytes
    ))?;
    let existing_metadata = store.vector_metadata()?;
    if rebuild {
        if !all_scope
            && existing_metadata
                .as_ref()
                .is_some_and(|metadata| metadata.vector_dim != config.dimension)
        {
            bail!("embedding dimension change requires `repository-state reindex --all`");
        }
        if all_scope {
            store.recreate_vector_table(config.dimension.get())?;
        } else {
            store.ensure_vector_table(config.dimension.get())?;
        }
    } else {
        if let Some(metadata) = &existing_metadata
            && (metadata.embedding_model != config.model
                || metadata.vector_dim != config.dimension
                || metadata.normalize != config.normalize
                || metadata.chunk_max_bytes != config.chunk_max_bytes)
        {
            bail!("vector index configuration changed; run `repository-state reindex`");
        }
        store.ensure_vector_table(config.dimension.get())?;
    }
    let generation = if rebuild {
        existing_metadata
            .as_ref()
            .map_or(1, |metadata| metadata.index_generation.saturating_add(1))
    } else {
        existing_metadata
            .as_ref()
            .map_or(1, |metadata| metadata.index_generation)
    };
    let metadata = VectorMetadata {
        embedding_model: config.model.clone(),
        vector_dim: config.dimension,
        normalize: config.normalize,
        chunk_max_bytes: config.chunk_max_bytes,
        index_generation: generation,
    };
    let mut summary = IndexSummary::default();
    for repository in repositories {
        write_stderr(&format!(
            "repository {}: collecting chunks",
            repository.as_str()
        ))?;
        let candidates = chunks_for_repository(store, repository, config.chunk_max_bytes)?;
        let existing = store.vector_chunks(repository)?;
        let existing_by_key = existing
            .into_iter()
            .map(|chunk| {
                (
                    chunk_key(
                        chunk.domain,
                        &chunk.record_id,
                        &chunk.section_id,
                        chunk.chunk_index,
                    ),
                    chunk,
                )
            })
            .collect::<HashMap<_, _>>();
        let mut desired_keys = HashSet::new();
        let mut stored = Vec::new();
        let mut to_embed = Vec::new();
        let mut reused = 0;
        for candidate in candidates {
            let key = chunk_key(
                candidate.domain,
                &candidate.record_id,
                candidate.section_id.as_deref().unwrap_or(""),
                candidate.chunk_index,
            );
            desired_keys.insert(key.clone());
            if !rebuild
                && let Some(current) = existing_by_key.get(&key)
                && current.content_sha256 == candidate.content_sha256
                && current.embedding_model == config.model
                && current.vector.len() == config.dimension.get()
            {
                let mut current = current.clone();
                current.record_revision = candidate.record_revision;
                stored.push(current);
                reused += 1;
                summary.reused += 1;
                continue;
            }
            to_embed.push(candidate);
        }
        let removed = existing_by_key
            .keys()
            .filter(|key| !desired_keys.contains(*key))
            .count();
        summary.removed += removed;
        let batch_count = to_embed.len().div_ceil(EMBED_BATCH_SIZE);
        write_stderr(&format!(
            "repository {}: chunks={} reused={} embed={} remove={}",
            repository.as_str(),
            desired_keys.len(),
            reused,
            to_embed.len(),
            removed
        ))?;
        for (batch_index, batch) in to_embed.chunks(EMBED_BATCH_SIZE).enumerate() {
            write_stderr(&format!(
                "repository {}: embedding batch={}/{} chunks={}",
                repository.as_str(),
                batch_index + 1,
                batch_count,
                batch.len()
            ))?;
            let texts = batch
                .iter()
                .map(|candidate| candidate.text.clone())
                .collect::<Vec<_>>();
            let vectors = embedder.embed(&texts)?;
            for (candidate, vector) in batch.iter().zip(vectors) {
                stored.push(stored_chunk(candidate, vector, config));
                summary.embedded += 1;
            }
        }
        write_stderr(&format!(
            "repository {}: storing chunks={}",
            repository.as_str(),
            stored.len()
        ))?;
        store.replace_vectors(repository, &metadata, &stored)?;
    }
    Ok(summary)
}

fn stored_chunk(
    candidate: &ChunkCandidate,
    vector: Vec<f32>,
    config: &EmbeddingConfig,
) -> StoredVectorChunk {
    StoredVectorChunk {
        domain: candidate.domain,
        record_id: candidate.record_id.clone(),
        section_id: candidate.section_id.clone().unwrap_or_default(),
        chunk_index: candidate.chunk_index,
        record_revision: candidate.record_revision,
        content_sha256: candidate.content_sha256.clone(),
        embedding_model: config.model.clone(),
        vector,
        text: candidate.text.clone(),
        embedded_at: Utc::now(),
    }
}

fn chunk_key(
    domain: LinkDomain,
    record_id: &str,
    section_id: &str,
    chunk_index: usize,
) -> (String, String, String, usize) {
    (
        domain.as_str().to_owned(),
        record_id.to_owned(),
        section_id.to_owned(),
        chunk_index,
    )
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

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use repository_state_domain::{RepositoryKey, Todo, TodoId};
    use repository_state_store::{EmbeddingModel, RecordStore, VectorDimension};

    struct FakeEmbedder;

    impl Embedder for FakeEmbedder {
        fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, crate::embedder::EmbedError> {
            Ok(texts.iter().map(|_| vec![1.0, 0.0]).collect())
        }
    }

    #[test]
    fn index_reuses_unchanged_chunks() {
        let mut store = SqliteStore::open_in_memory().unwrap();
        let repository = RepositoryKey::new("repo1");
        store
            .save_todo(
                &repository,
                Todo::new(TodoId::new("t1"), "Title", Utc::now()),
                None,
            )
            .unwrap();
        let config = EmbeddingConfig {
            endpoint: "https://example.test/v1".to_owned(),
            model: EmbeddingModel::new("test"),
            dimension: VectorDimension::new(2).unwrap(),
            normalize: true,
            chunk_max_bytes: 4096,
        };
        let first = index_repositories(
            &mut store,
            std::slice::from_ref(&repository),
            &config,
            &FakeEmbedder,
            false,
            false,
        )
        .unwrap();
        assert!(first.embedded > 0);
        let second = index_repositories(
            &mut store,
            std::slice::from_ref(&repository),
            &config,
            &FakeEmbedder,
            false,
            false,
        )
        .unwrap();
        assert_eq!(second.embedded, 0);
        assert_eq!(second.reused, first.embedded);
        let hits = store
            .search_vectors(&repository, &[1.0, 0.0], 5, None)
            .unwrap();
        assert!(!hits.is_empty());
    }
}
