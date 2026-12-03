//! Embedding index, vector status, and semantic search commands.

use std::cmp::Ordering;
use std::collections::HashMap;
use std::path::PathBuf;

use anyhow::{Context, anyhow, bail};
use clap::{Args, Subcommand};
use repository_state_domain::{LinkDomain, RepositoryKey};
use repository_state_store::{ChunkAnchorId, EmbeddingConfig, RerankConfig, SemanticSearchHit};
use repository_state_store_sqlite::{
    Embedder, HttpEmbedder, HttpReranker, Reranker, SqliteStore, SqliteStoreError, diagnostics,
};

use crate::config;
use crate::output::write_stdout;
use crate::store::{open_existing, resolve_repository_key};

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
    /// Rerank vector candidates with the configured reranker.
    #[arg(long)]
    pub rerank: bool,
    /// Include the full matched chunk text in results.
    #[arg(long)]
    pub include_text: bool,
    /// Include records in terminal states.
    #[arg(long, conflicts_with = "noterminal")]
    pub terminal: bool,
    /// Exclude records in terminal states, overriding the config default.
    #[arg(long, conflicts_with = "terminal")]
    pub noterminal: bool,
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
) -> anyhow::Result<()> {
    run_index_mode(repo, db, all_repos, json, false)
}

/// Runs `reindex`.
pub fn run_reindex(
    repo: Option<PathBuf>,
    db: Option<PathBuf>,
    all_repos: bool,
    json: bool,
) -> anyhow::Result<()> {
    run_index_mode(repo, db, all_repos, json, true)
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
    let reranker_config = if args.rerank {
        Some(
            config
                .reranker_config()
                .map_err(|error| anyhow!("state-reranker-unconfigured: {error}"))?
                .ok_or_else(|| {
                    anyhow!("state-reranker-unconfigured: reranker is not configured")
                })?,
        )
    } else {
        None
    };
    let embedder = build_embedder(&embedding)?;
    let reranker = reranker_config.as_ref().map(build_reranker).transpose()?;
    let include_terminal = if args.noterminal {
        false
    } else {
        args.terminal || config.search.include_terminal
    };
    let (mut store, database_path) = open_existing(db)?;
    let repositories = select_repositories(&store, &database_path, repo, all_repos)?;
    if args.refresh {
        let mut progress = std::io::stderr().lock();
        store
            .index_repositories(
                &repositories,
                &embedding,
                &embedder,
                false,
                all_repos,
                &mut progress,
            )
            .map_err(state_error)?;
    }
    store
        .validate_query_embedding_config(&embedding)
        .map_err(state_error)?;
    let query = embedder.embed(&[args.text()])?;
    let query = query
        .into_iter()
        .next()
        .ok_or_else(|| anyhow!("embedding provider returned no query vector"))?;
    let candidate_limit = reranker_config
        .as_ref()
        .map_or(args.limit, |config| config.candidates.max(args.limit));
    let mut candidates = Vec::new();
    for repository in &repositories {
        for hit in store.search_vectors(
            repository,
            &query,
            candidate_limit,
            domain,
            include_terminal,
        )? {
            let title = first_line(&hit.text);
            let snippet = snippet(&hit.text);
            let matched_text = args.include_text.then(|| hit.text.clone());
            let text = hit.text;
            let search_hit = SemanticSearchHit {
                repository: repository.clone(),
                domain: hit.domain,
                record_id: hit.record_id,
                section_id: hit.section_id.map(ChunkAnchorId::new),
                revision: hit.record_revision,
                distance: hit.distance,
                rerank_score: None,
                title,
                snippet,
                text: matched_text,
                stale: hit.stale,
            };
            candidates.push((search_hit, text));
        }
    }
    if let Some(reranker) = &reranker {
        candidates.sort_by(|(left, _), (right, _)| left.distance.total_cmp(&right.distance));
        candidates.truncate(candidate_limit);
        let documents = candidates
            .iter()
            .map(|(_, text)| text.clone())
            .collect::<Vec<_>>();
        let scores = reranker
            .rerank(&args.query, &documents)
            .map_err(|error| anyhow!("state-reranker-unavailable: {error}"))?;
        let scores = scores
            .into_iter()
            .map(|score| (score.index, score.score))
            .collect::<HashMap<_, _>>();
        for (index, (hit, _)) in candidates.iter_mut().enumerate() {
            hit.rerank_score = scores.get(&index).copied();
        }
    }
    sort_candidates(&mut candidates);
    candidates.truncate(args.limit);
    let hits = candidates
        .into_iter()
        .map(|(hit, _)| hit)
        .collect::<Vec<_>>();
    if json {
        write_stdout(&serde_json::to_string_pretty(&hits)?)
    } else {
        write_stdout(&human_hits(&hits, all_repos))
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
        bail!("--repo and --all-repos cannot be combined");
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
    let summary = store
        .index_repositories(
            &repositories,
            &embedding,
            &embedder,
            rebuild,
            all_repos,
            &mut progress,
        )
        .map_err(state_error)?;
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

fn state_error(error: SqliteStoreError) -> anyhow::Error {
    error.to_state_error().into()
}

fn build_reranker(config: &RerankConfig) -> anyhow::Result<HttpReranker> {
    let api_key = std::env::var("REPOSITORY_STATE_RERANKER_API_KEY").ok();
    HttpReranker::new(config, api_key).map_err(Into::into)
}

fn sort_candidates(candidates: &mut [(SemanticSearchHit, String)]) {
    candidates.sort_by(
        |(left, _), (right, _)| match (left.rerank_score, right.rerank_score) {
            (Some(left_score), Some(right_score)) => right_score
                .total_cmp(&left_score)
                .then_with(|| left.distance.total_cmp(&right.distance)),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => left.distance.total_cmp(&right.distance),
        },
    );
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

fn human_hits(hits: &[SemanticSearchHit], show_repository: bool) -> String {
    if hits.is_empty() {
        return "No matches.\n".to_owned();
    }
    let mut output = String::new();
    for (index, hit) in hits.iter().enumerate() {
        if index > 0 {
            output.push('\n');
        }
        let stale = if hit.stale { " stale" } else { "" };
        let score = hit.rerank_score.map_or_else(
            || format!("{:.4}", hit.distance),
            |score| format!("rerank={score:.4} distance={:.4}", hit.distance),
        );
        let section = hit
            .section_id
            .as_ref()
            .map(|section| format!("/{}", section.as_str()))
            .unwrap_or_default();
        let repository = if show_repository {
            format!("{}  ", hit.repository.as_str())
        } else {
            String::new()
        };
        output.push_str(&format!(
            "{repository}{score}  {}:{}{}  {}{}\n",
            hit.domain.as_str(),
            hit.record_id,
            section,
            hit.title,
            stale
        ));
        if let Some(text) = &hit.text {
            for line in text.lines() {
                output.push_str("    ");
                output.push_str(line);
                output.push('\n');
            }
        }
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
    use repository_state_domain::Revision;

    fn candidate(
        id: &str,
        distance: f32,
        rerank_score: Option<f32>,
    ) -> (SemanticSearchHit, String) {
        (
            SemanticSearchHit {
                repository: RepositoryKey::new("repo"),
                domain: LinkDomain::Todo,
                record_id: id.to_owned(),
                section_id: None,
                revision: Revision::FIRST,
                distance,
                rerank_score,
                title: id.to_owned(),
                snippet: id.to_owned(),
                text: None,
                stale: false,
            },
            id.to_owned(),
        )
    }

    #[test]
    fn rerank_scores_override_distance_and_unscored_candidates_sort_last() {
        let mut candidates = vec![
            candidate("distance-only", 0.1, None),
            candidate("high", 0.8, Some(0.9)),
            candidate("low", 0.2, Some(0.4)),
        ];
        sort_candidates(&mut candidates);
        let order = candidates
            .iter()
            .map(|(hit, _)| hit.record_id.as_str())
            .collect::<Vec<_>>();
        assert_eq!(order, ["high", "low", "distance-only"]);
    }

    #[test]
    fn equal_rerank_scores_fall_back_to_vector_distance() {
        let mut candidates = vec![
            candidate("farther", 0.5, Some(0.7)),
            candidate("closer", 0.2, Some(0.7)),
        ];
        sort_candidates(&mut candidates);
        assert_eq!(candidates[0].0.record_id, "closer");
    }

    #[test]
    fn distance_order_places_best_match_first() {
        let mut candidates = vec![
            candidate("farther", 0.8, None),
            candidate("closer", 0.2, None),
        ];
        sort_candidates(&mut candidates);
        assert_eq!(candidates[0].0.record_id, "closer");
    }

    #[test]
    fn human_output_includes_full_text_when_present() {
        let (mut hit, _) = candidate("match", 0.2, None);
        hit.text = Some("first line\nsecond line".to_owned());
        let output = human_hits(&[hit], false);
        assert!(output.contains("    first line\n    second line\n"));
    }

    #[test]
    fn human_output_separates_results_with_a_blank_line() {
        let output = human_hits(
            &[
                candidate("first", 0.2, None).0,
                candidate("second", 0.3, None).0,
            ],
            false,
        );
        assert!(output.contains("\n\n"));
    }

    #[test]
    fn all_repos_output_includes_the_repository() {
        let output = human_hits(&[candidate("match", 0.2, None).0], true);
        assert!(output.starts_with("repo  "));
    }
}
