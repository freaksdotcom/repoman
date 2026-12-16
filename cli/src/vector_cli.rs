//! Embedding index, vector status, and semantic search commands.

use std::cmp::Ordering;
use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::path::PathBuf;

use anyhow::{Context, anyhow, bail};
use clap::{Args, Subcommand};
use repository_state_domain::{LinkDomain, RepositoryKey};
use repository_state_store::{EmbeddingConfig, RerankConfig, SemanticSearchHit};
use repository_state_store_sqlite::{
    Embedder, HttpEmbedder, HttpReranker, RawTextHit, RawVectorHit, Reranker, SqliteStore,
    SqliteStoreError, diagnostics,
};

use crate::config;
use crate::index_lock::IndexLock;
use crate::output::write_stdout;
use crate::store::{open_existing, resolve_repository_key};

const RRF_K: f32 = 60.0;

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
    /// Run an incremental update before searching. Requires embedding configuration.
    #[arg(long)]
    pub refresh: bool,
    /// Rerank fused candidates with the configured reranker.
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

/// Runs `update`.
pub fn run_update(
    repo: Option<PathBuf>,
    db: Option<PathBuf>,
    all_repos: bool,
    json: bool,
) -> anyhow::Result<()> {
    run_update_mode(repo, db, all_repos, json, false)
}

/// Runs `reindex`.
pub fn run_reindex(
    repo: Option<PathBuf>,
    db: Option<PathBuf>,
    all_repos: bool,
    json: bool,
) -> anyhow::Result<()> {
    run_update_mode(repo, db, all_repos, json, true)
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
        .map_err(|error| anyhow!("state-embedding-unconfigured: {error}"))?;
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
    let reranker = reranker_config.as_ref().map(build_reranker).transpose()?;
    let include_terminal = if args.noterminal {
        false
    } else {
        args.terminal || config.search.include_terminal
    };
    let (mut store, database_path) = open_existing(db)?;
    let repositories = select_repositories(&store, &database_path, repo, all_repos)?;
    if args.refresh {
        let embedding = embedding
            .as_ref()
            .ok_or_else(|| anyhow!("--refresh requires embedding configuration"))?;
        let embedder = build_embedder(embedding)?;
        let _lock = IndexLock::acquire(&database_path)?;
        let mut progress = std::io::stderr().lock();
        store
            .index_repositories(
                &repositories,
                embedding,
                &embedder,
                false,
                all_repos,
                &mut progress,
            )
            .map_err(state_error)?;
    }
    let embedder = embedding.as_ref().map(build_embedder).transpose()?;
    let vector_available = if let Some(embedding) = &embedding {
        match store.validate_query_embedding_config(embedding) {
            Ok(()) => true,
            Err(SqliteStoreError::VectorUnavailable(_)) => false,
            Err(error) => return Err(state_error(error)),
        }
    } else {
        false
    };
    let query_vector = if vector_available {
        let vector = embedder
            .as_ref()
            .ok_or_else(|| anyhow!("embedding provider is not configured"))?
            .embed(&[args.text()])?;
        Some(
            vector
                .into_iter()
                .next()
                .ok_or_else(|| anyhow!("embedding provider returned no query vector"))?,
        )
    } else {
        None
    };
    let query_text = args.text();
    let candidate_limit = reranker_config
        .as_ref()
        .map_or(args.limit.saturating_mul(4).max(20), |config| {
            config.candidates.max(args.limit)
        });
    let mut candidates = Vec::new();
    for repository in &repositories {
        let Some(repository_id) = store.repository_id(repository)? else {
            continue;
        };
        let text_hits = store.search_text(
            repository,
            &query_text,
            candidate_limit,
            domain,
            include_terminal,
        )?;
        let vector_hits = if let Some(query) = &query_vector {
            store.search_vectors(repository, query, candidate_limit, domain, include_terminal)?
        } else {
            Vec::new()
        };
        candidates.extend(fuse_hits(
            repository_id,
            repository,
            text_hits,
            vector_hits,
            args.include_text,
            all_repos,
        ));
    }
    if let Some(reranker) = &reranker {
        sort_candidates(&mut candidates);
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

struct FusedCandidate {
    hit: SemanticSearchHit,
    text: String,
    rrf_score: f32,
    best_rank: (usize, u8),
}

struct FusedHitInput<'a> {
    repository_id: i64,
    repository: &'a RepositoryKey,
    domain: LinkDomain,
    record_id: String,
    revision: repository_state_domain::Revision,
    text: String,
    stale: bool,
    distance: Option<f32>,
    rank: usize,
    source_priority: u8,
    include_text: bool,
    all_repos: bool,
}

fn fuse_hits(
    repository_id: i64,
    repository: &RepositoryKey,
    text_hits: Vec<RawTextHit>,
    vector_hits: Vec<RawVectorHit>,
    include_text: bool,
    all_repos: bool,
) -> Vec<(SemanticSearchHit, String)> {
    let mut fused: HashMap<(String, String), FusedCandidate> = HashMap::new();
    for (index, hit) in text_hits.into_iter().enumerate() {
        let RawTextHit {
            domain,
            record_id,
            record_revision,
            text,
            stale,
            ..
        } = hit;
        add_fused(
            &mut fused,
            FusedHitInput {
                repository_id,
                repository,
                domain,
                record_id,
                revision: record_revision,
                text,
                stale,
                distance: None,
                rank: index + 1,
                source_priority: 1,
                include_text,
                all_repos,
            },
        );
    }
    for (index, hit) in vector_hits.into_iter().enumerate() {
        let RawVectorHit {
            domain,
            record_id,
            record_revision,
            distance,
            text,
            stale,
            ..
        } = hit;
        add_fused(
            &mut fused,
            FusedHitInput {
                repository_id,
                repository,
                domain,
                record_id,
                revision: record_revision,
                text,
                stale,
                distance: Some(distance),
                rank: index + 1,
                source_priority: 0,
                include_text,
                all_repos,
            },
        );
    }
    fused
        .into_values()
        .map(|candidate| {
            let mut hit = candidate.hit;
            hit.rrf_score = candidate.rrf_score;
            (hit, candidate.text)
        })
        .collect()
}

fn add_fused(map: &mut HashMap<(String, String), FusedCandidate>, input: FusedHitInput<'_>) {
    let key = (input.domain.as_str().to_owned(), input.record_id.clone());
    let contribution = 1.0 / (RRF_K + input.rank as f32);
    match map.entry(key) {
        Entry::Vacant(entry) => {
            let title = first_line(&input.text);
            let snippet = snippet(&input.text);
            entry.insert(FusedCandidate {
                hit: SemanticSearchHit {
                    repository_id: input.repository_id,
                    repository: input.repository.clone(),
                    record_ref: input.all_repos.then(|| {
                        format!(
                            "{}:{}:{}",
                            input.domain.as_str(),
                            input.repository.as_str(),
                            input.record_id
                        )
                    }),
                    domain: input.domain,
                    record_id: input.record_id,
                    section_id: None,
                    revision: input.revision,
                    distance: input.distance,
                    rrf_score: contribution,
                    rerank_score: None,
                    title,
                    snippet,
                    text: input.include_text.then(|| input.text.clone()),
                    stale: input.stale,
                },
                text: input.text,
                rrf_score: contribution,
                best_rank: (input.rank, input.source_priority),
            });
        }
        Entry::Occupied(mut entry) => {
            let candidate = entry.get_mut();
            candidate.rrf_score += contribution;
            let rank = (input.rank, input.source_priority);
            if rank < candidate.best_rank {
                candidate.best_rank = rank;
                candidate.text = input.text.clone();
                candidate.hit.distance = input.distance;
                candidate.hit.revision = input.revision;
                candidate.hit.stale = input.stale;
                candidate.hit.title = first_line(&input.text);
                candidate.hit.snippet = snippet(&input.text);
                candidate.hit.text = input.include_text.then_some(input.text);
            }
        }
    }
}

fn run_update_mode(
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
    let _lock = IndexLock::acquire(&database_path)?;
    let mut progress = std::io::stderr().lock();
    let result = store.index_repositories(
        &repositories,
        &embedding,
        &embedder,
        rebuild,
        all_repos,
        &mut progress,
    );
    let summary = match result {
        Ok(summary) => summary,
        Err(SqliteStoreError::IndexIncomplete {
            summary, message, ..
        }) => {
            write_index_summary(&summary, json)?;
            return Err(anyhow!("state-embedding-unavailable: {message}"));
        }
        Err(error) => return Err(state_error(error)),
    };
    write_index_summary(&summary, json)
}

fn write_index_summary(
    summary: &repository_state_store::IndexSummary,
    json: bool,
) -> anyhow::Result<()> {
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
                .then_with(|| right.rrf_score.total_cmp(&left.rrf_score))
                .then_with(|| distance_order(left, right))
                .then_with(|| tie_order(left, right)),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => right
                .rrf_score
                .total_cmp(&left.rrf_score)
                .then_with(|| distance_order(left, right))
                .then_with(|| tie_order(left, right)),
        },
    );
}

fn tie_order(left: &SemanticSearchHit, right: &SemanticSearchHit) -> Ordering {
    left.repository
        .as_str()
        .cmp(right.repository.as_str())
        .then_with(|| left.domain.as_str().cmp(right.domain.as_str()))
        .then_with(|| left.record_id.cmp(&right.record_id))
}

fn distance_order(left: &SemanticSearchHit, right: &SemanticSearchHit) -> Ordering {
    match (left.distance, right.distance) {
        (Some(left), Some(right)) => left.total_cmp(&right),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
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
        let score = match (hit.rerank_score, hit.distance) {
            (Some(rerank), Some(distance)) => format!(
                "rerank={rerank:.4} rrf={:.4} distance={distance:.4}",
                hit.rrf_score
            ),
            (Some(rerank), None) => {
                format!("rerank={rerank:.4} rrf={:.4}", hit.rrf_score)
            }
            (None, Some(distance)) => {
                format!("rrf={:.4} distance={distance:.4}", hit.rrf_score)
            }
            (None, None) => format!("rrf={:.4}", hit.rrf_score),
        };
        let section = hit
            .section_id
            .as_ref()
            .map(|section| format!("/{}", section.as_str()))
            .unwrap_or_default();
        let (repository, record_id) = if show_repository {
            (
                format!("id={}  ", hit.repository_id),
                hit.record_ref
                    .clone()
                    .unwrap_or_else(|| format!("{}:{}", hit.domain.as_str(), hit.record_id)),
            )
        } else {
            (
                String::new(),
                format!("{}:{}", hit.domain.as_str(), hit.record_id),
            )
        };
        output.push_str(&format!(
            "{repository}{score}  {record_id}{}  {}{}\n",
            section, hit.title, stale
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
                repository_id: 1,
                repository: RepositoryKey::new("repo"),
                record_ref: Some(format!("todo:repo:{id}")),
                domain: LinkDomain::Todo,
                record_id: id.to_owned(),
                section_id: None,
                revision: Revision::FIRST,
                distance: Some(distance),
                rrf_score: 0.0,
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
    fn rrf_fuses_text_and_vector_ranks() {
        let repository = RepositoryKey::new("repo");
        let text_hits = vec![
            RawTextHit {
                domain: LinkDomain::Todo,
                record_id: "a".to_owned(),
                record_revision: Revision::FIRST,
                text: "A text".to_owned(),
                stale: false,
                rank: -1.0,
            },
            RawTextHit {
                domain: LinkDomain::Todo,
                record_id: "b".to_owned(),
                record_revision: Revision::FIRST,
                text: "B text".to_owned(),
                stale: false,
                rank: -2.0,
            },
        ];
        let vector_hits = vec![
            RawVectorHit {
                domain: LinkDomain::Todo,
                record_id: "a".to_owned(),
                section_id: None,
                record_revision: Revision::FIRST,
                distance: 0.1,
                text: "A vector".to_owned(),
                stale: false,
            },
            RawVectorHit {
                domain: LinkDomain::Todo,
                record_id: "c".to_owned(),
                section_id: None,
                record_revision: Revision::FIRST,
                distance: 0.2,
                text: "C vector".to_owned(),
                stale: false,
            },
        ];

        let mut fused = fuse_hits(1, &repository, text_hits, vector_hits, false, false);
        sort_candidates(&mut fused);
        assert_eq!(fused[0].0.record_id, "a");
        assert_eq!(fused[0].0.distance, Some(0.1));
        assert!(fused[0].0.rrf_score > fused[1].0.rrf_score);
        assert_eq!(fused[1].0.rrf_score, fused[2].0.rrf_score);
        assert_eq!(fused[1].0.record_id, "c");
        assert_eq!(fused[2].0.record_id, "b");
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
        assert!(output.starts_with("id=1  "));
        assert!(output.contains("todo:repo:match"));
    }
}
