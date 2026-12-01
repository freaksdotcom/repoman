//! SQLite and `vec0` representations for the derived vector index.

use std::num::NonZeroI64;

use serde::{Deserialize, Serialize};

use repository_state_store::vector::EmbeddingChunk;

/// SQLite row ID for one embedding chunk.
///
/// The row ID links `embedding_chunks` to `vec_chunks`; it is not part of the
/// storage-neutral chunk value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct EmbeddingChunkId(NonZeroI64);

impl EmbeddingChunkId {
    /// Wraps a positive SQLite row ID.
    pub fn new(value: i64) -> Option<Self> {
        if value <= 0 {
            return None;
        }
        NonZeroI64::new(value).map(Self)
    }

    /// Returns the row ID as stored.
    pub const fn get(self) -> i64 {
        self.0.get()
    }
}

/// One embedding chunk joined to its SQLite row ID.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredEmbeddingChunk {
    pub id: EmbeddingChunkId,
    pub chunk: EmbeddingChunk,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedding_chunk_ids_must_be_positive() {
        assert!(EmbeddingChunkId::new(0).is_none());
        assert!(EmbeddingChunkId::new(-1).is_none());
        assert_eq!(EmbeddingChunkId::new(7).map(EmbeddingChunkId::get), Some(7));
    }
}
