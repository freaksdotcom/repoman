//! Storage contracts for repository state.

pub mod import;
mod interface;
pub mod vector;

pub use import::{ImportChange, ImportSnapshot, ImportSummary};
pub use interface::{RecordFilter, RecordStore, SearchHit};
pub use vector::{
    ChunkAnchorId, EmbeddingChunk, EmbeddingConfig, EmbeddingModel, IndexMode, IndexRequest,
    IndexScope, IndexSummary, RerankConfig, RerankModel, SemanticSearchHit, SemanticSearchQuery,
    VectorDimension, VectorStatus,
};
