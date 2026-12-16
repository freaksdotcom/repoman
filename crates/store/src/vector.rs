//! Storage-neutral vocabulary for the derived vector index and semantic search.
//!
//! SQLite-specific row identifiers and `vec0` encoding belong in the
//! `repository-state-store-sqlite` crate. These types describe index
//! configuration, chunk content, maintenance results, and search responses.

use std::fmt;
use std::num::NonZeroUsize;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use repository_state_domain::{LinkDomain, RepositoryKey, Revision, SectionId, StepId};

/// Identifier for the context section or plan step that produced a chunk.
///
/// The index stores one text column for both identifiers. The chunk domain
/// tells readers which kind the value belongs to.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ChunkAnchorId(String);

impl ChunkAnchorId {
    /// Wraps a stored section or step identifier.
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// Returns the identifier as stored.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<SectionId> for ChunkAnchorId {
    fn from(value: SectionId) -> Self {
        Self(value.as_str().to_owned())
    }
}

impl From<StepId> for ChunkAnchorId {
    fn from(value: StepId) -> Self {
        Self(value.as_str().to_owned())
    }
}

/// Embedding model identifier recorded with each vector.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct EmbeddingModel(String);

impl EmbeddingModel {
    /// Wraps a provider model identifier.
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// Returns the model identifier.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for EmbeddingModel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Number of dimensions produced by the configured embedding model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct VectorDimension(NonZeroUsize);

impl VectorDimension {
    /// Creates a dimension, or `None` when `value` is zero.
    pub fn new(value: usize) -> Option<Self> {
        NonZeroUsize::new(value).map(Self)
    }

    /// Returns the dimension as an integer.
    pub const fn get(self) -> usize {
        self.0.get()
    }
}

/// Provider and indexing settings needed to build and query the vector index.
///
/// The API key is intentionally absent. It stays in the provider environment
/// and is never stored in the database or serialized with index status.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmbeddingConfig {
    /// OpenAI-compatible embedding endpoint.
    pub endpoint: String,
    /// Provider model identifier.
    pub model: EmbeddingModel,
    /// Vector dimension configured for the model.
    pub dimension: VectorDimension,
    /// Whether vectors are L2-normalized before storage.
    pub normalize: bool,
    /// Maximum UTF-8 bytes in one chunk before splitting.
    pub chunk_max_bytes: usize,
    /// Maximum texts sent in one embedding provider request.
    pub batch_size: usize,
    /// Maximum concurrent provider requests during indexing.
    ///
    /// This is execution policy, not part of the vector-space identity, so it
    /// does not affect index compatibility checks.
    pub threads: usize,
}

/// Reranker model identifier recorded in search configuration.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RerankModel(String);

impl RerankModel {
    /// Wraps a provider model identifier.
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// Returns the model identifier.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for RerankModel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Provider settings for second-stage semantic-search reranking.
///
/// The API key is intentionally absent. It stays in the provider environment
/// and is never stored in the database.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RerankConfig {
    /// OpenAI-compatible rerank endpoint.
    pub endpoint: String,
    /// Provider reranker model identifier.
    pub model: RerankModel,
    /// Number of vector candidates fetched before reranking.
    pub candidates: usize,
    /// Maximum UTF-8 bytes of each document sent to the reranker.
    pub max_document_bytes: usize,
}

/// One text chunk and the vector metadata derived from it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmbeddingChunk {
    pub domain: LinkDomain,
    pub record_id: String,
    /// Context section or plan step identifier. `None` for record-level chunks.
    pub section_id: Option<ChunkAnchorId>,
    /// Zero-based split index within one section or record.
    pub chunk_index: usize,
    /// Record revision that produced this chunk.
    pub record_revision: Revision,
    /// SHA-256 of `text`, used to avoid re-embedding unchanged content.
    pub content_sha256: String,
    pub embedding_model: EmbeddingModel,
    pub text: String,
    pub embedded_at: DateTime<Utc>,
}

/// Current state of the derived vector index.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VectorStatus {
    /// Whether a provider endpoint and dimension are configured.
    pub configured: bool,
    pub embedding_model: Option<EmbeddingModel>,
    pub vector_dim: Option<VectorDimension>,
    pub normalize: Option<bool>,
    /// Configured chunk-size ceiling in UTF-8 bytes.
    pub chunk_max_bytes: Option<usize>,
    /// Generation bumped by a full rebuild.
    pub index_generation: u64,
    /// Total stored chunks.
    pub chunks: usize,
    /// Chunks whose record revision is no longer current.
    pub stale_chunks: usize,
    /// Chunks with a vector mapping but no vector row.
    pub missing_vectors: usize,
}

/// Whether an index run updates incrementally or rebuilds from scratch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IndexMode {
    Incremental,
    Rebuild,
}

/// Repository scope for one index run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IndexScope {
    CurrentRepository,
    AllRepositories,
}

/// Request to update the derived vector index.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexRequest {
    pub scope: IndexScope,
    pub mode: IndexMode,
}

/// Counts produced by one index run.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexSummary {
    /// Chunks embedded in this run.
    pub embedded: usize,
    /// Chunks whose text hash matched and were not re-embedded.
    pub reused: usize,
    /// Chunk and vector rows removed because the source changed or vanished.
    pub removed: usize,
    /// Candidate chunks skipped because the record revision changed.
    pub stale: usize,
    /// Chunks that failed after provider retries.
    pub failed: usize,
}

/// Request for semantic search.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SemanticSearchQuery {
    pub text: String,
    /// Restrict results to one record kind.
    pub domain: Option<LinkDomain>,
    /// Maximum results after deduplication.
    pub limit: usize,
    /// Run an incremental update before querying.
    pub refresh: bool,
}

/// One semantic-search result.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SemanticSearchHit {
    /// Stable numeric repository ID.
    pub repository_id: i64,
    /// Repository key at the time of the search.
    pub repository: RepositoryKey,
    /// Canonical `kind:repository_key:id` reference when requested.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub record_ref: Option<String>,
    pub domain: LinkDomain,
    pub record_id: String,
    /// Section anchor for chunk-level results. Record-deduplicated search
    /// results omit it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub section_id: Option<ChunkAnchorId>,
    pub revision: Revision,
    /// L2 vector distance. Lower is closer.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub distance: Option<f32>,
    /// Reciprocal-rank-fusion score. Higher is better.
    pub rrf_score: f32,
    /// Second-stage reranker score. Higher scores are more relevant.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rerank_score: Option<f32>,
    pub title: String,
    pub snippet: String,
    /// Full text of the matched chunk when requested by the caller.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// True when the chunk predates the current record revision.
    pub stale: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vector_dimensions_reject_zero() {
        assert!(VectorDimension::new(0).is_none());
        assert_eq!(
            VectorDimension::new(384).map(VectorDimension::get),
            Some(384)
        );
    }
}
