//! Storage implementations for repository state.

pub mod import;
mod interface;
pub mod sqlite;
pub mod vector;

pub use import::{ImportChange, ImportSnapshot, ImportSummary};
pub use interface::{RecordFilter, RecordStore, SearchHit};
pub use sqlite::{SqliteStore, SqliteStoreError};
pub use vector::{
    ChunkAnchorId, EmbeddingChunk, EmbeddingConfig, EmbeddingModel, IndexMode, IndexRequest,
    IndexScope, IndexSummary, SemanticSearchHit, SemanticSearchQuery, VectorDimension,
    VectorStatus,
};
