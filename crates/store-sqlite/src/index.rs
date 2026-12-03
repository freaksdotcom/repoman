//! Incremental semantic indexing over current repository snapshots.

use std::collections::{HashMap, HashSet};
use std::io::Write;

use chrono::Utc;
use repository_state_domain::RepositoryKey;
use repository_state_store::{EmbeddingConfig, IndexSummary};

use crate::chunking::{ChunkCandidate, chunks_for_repository};
use crate::vector_index::{StoredVectorChunk, VectorChunkKey, VectorMetadata, vector_chunk_key};
use crate::{Embedder, SqliteStore, SqliteStoreError};

const EMBED_BATCH_SIZE: usize = 32;

impl SqliteStore {
    /// Indexes current records for the selected repositories.
    ///
    /// Progress messages are written to `progress`. The store validates the
    /// configured index shape, reuses unchanged chunks, embeds changed chunks
    /// through `embedder`, and replaces each repository's vectors only after all
    /// provider calls for that repository succeed.
    pub fn index_repositories(
        &mut self,
        repositories: &[RepositoryKey],
        config: &EmbeddingConfig,
        embedder: &dyn Embedder,
        rebuild: bool,
        all_scope: bool,
        progress: &mut dyn Write,
    ) -> Result<IndexSummary, SqliteStoreError> {
        let action = if rebuild { "reindexing" } else { "indexing" };
        writeln!(
            progress,
            "{action} repositories={} model={} dimension={} normalize={} chunk_max_bytes={}",
            repositories.len(),
            config.model.as_str(),
            config.dimension.get(),
            config.normalize,
            config.chunk_max_bytes
        )?;
        let existing_metadata = self.vector_metadata()?;
        if rebuild {
            if !all_scope
                && let Some(metadata) = &existing_metadata
                && !metadata.matches_index_config(config)
            {
                return Err(SqliteStoreError::VectorModelMismatch(
                    "embedding configuration change requires `repository-state --all-repos reindex`"
                        .to_owned(),
                ));
            }
            if all_scope {
                self.recreate_vector_table(config.dimension.get())?;
            } else {
                self.ensure_vector_table(config.dimension.get())?;
            }
        } else {
            if let Some(metadata) = &existing_metadata
                && !metadata.matches_index_config(config)
            {
                return Err(SqliteStoreError::VectorModelMismatch(
                    "vector index configuration changed; run `repository-state --all-repos reindex`"
                        .to_owned(),
                ));
            }
            self.ensure_vector_table(config.dimension.get())?;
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
            writeln!(
                progress,
                "repository {}: collecting chunks",
                repository.as_str()
            )?;
            let candidates = chunks_for_repository(self, repository, config.chunk_max_bytes)?;
            let existing = self.vector_chunks(repository)?;
            let existing_by_key = existing
                .into_iter()
                .map(|chunk| {
                    (
                        vector_chunk_key(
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
            let mut reused_keys: HashSet<VectorChunkKey> = HashSet::new();
            let mut to_embed = Vec::new();
            let mut reused = 0;
            for candidate in candidates {
                let key = vector_chunk_key(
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
                    reused_keys.insert(key);
                    reused += 1;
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
            writeln!(
                progress,
                "repository {}: chunks={} reused={} embed={} remove={}",
                repository.as_str(),
                desired_keys.len(),
                reused,
                to_embed.len(),
                removed
            )?;
            for (batch_index, batch) in to_embed.chunks(EMBED_BATCH_SIZE).enumerate() {
                writeln!(
                    progress,
                    "repository {}: embedding batch={}/{} chunks={}",
                    repository.as_str(),
                    batch_index + 1,
                    batch_count,
                    batch.len()
                )?;
                let texts = batch
                    .iter()
                    .map(|candidate| candidate.text.clone())
                    .collect::<Vec<_>>();
                let vectors = embedder.embed(&texts)?;
                for (candidate, vector) in batch.iter().zip(vectors) {
                    stored.push(stored_chunk(candidate, vector, config));
                }
            }
            writeln!(
                progress,
                "repository {}: storing chunks={}",
                repository.as_str(),
                stored.len()
            )?;
            let write =
                self.replace_vectors_with_reuse(repository, &metadata, &stored, &reused_keys)?;
            summary.embedded += write.embedded;
            summary.reused += write.reused;
            summary.stale += write.stale;
        }
        Ok(summary)
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use repository_state_domain::{Revision, StateErrorCode, Todo, TodoId};
    use repository_state_store::{EmbeddingModel, RecordStore, VectorDimension};

    struct FakeEmbedder;

    impl Embedder for FakeEmbedder {
        fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, crate::EmbedError> {
            Ok(texts.iter().map(|_| vec![1.0, 0.0]).collect())
        }
    }

    fn embedding_config() -> EmbeddingConfig {
        EmbeddingConfig {
            endpoint: "https://example.test/v1".to_owned(),
            model: EmbeddingModel::new("model-a"),
            dimension: VectorDimension::new(2).unwrap(),
            normalize: true,
            chunk_max_bytes: 4096,
        }
    }

    struct MutatingEmbedder {
        database_path: std::path::PathBuf,
        repository: RepositoryKey,
    }

    impl Embedder for MutatingEmbedder {
        fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, crate::EmbedError> {
            let mut store = SqliteStore::open(&self.database_path).unwrap();
            let mut todo = store
                .todo(&self.repository, &TodoId::new("t1"))
                .unwrap()
                .unwrap();
            todo.set_title("Changed during embed");
            todo.touch(Utc::now());
            store.save_todo(&self.repository, todo, None).unwrap();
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
        let mut progress = Vec::new();
        let first = store
            .index_repositories(
                std::slice::from_ref(&repository),
                &config,
                &FakeEmbedder,
                false,
                false,
                &mut progress,
            )
            .unwrap();
        assert!(first.embedded > 0);
        let second = store
            .index_repositories(
                std::slice::from_ref(&repository),
                &config,
                &FakeEmbedder,
                false,
                false,
                &mut progress,
            )
            .unwrap();
        assert_eq!(second.embedded, 0);
        assert_eq!(second.reused, first.embedded);
        let hits = store
            .search_vectors(&repository, &[1.0, 0.0], 5, None, false)
            .unwrap();
        assert!(!hits.is_empty());
    }

    #[test]
    fn incremental_index_rejects_any_configuration_change() {
        let base = embedding_config();
        let mut variants = Vec::new();

        let mut changed = base.clone();
        changed.model = EmbeddingModel::new("model-b");
        variants.push(("model", changed));

        let mut changed = base.clone();
        changed.dimension = VectorDimension::new(3).unwrap();
        variants.push(("dimension", changed));

        let mut changed = base.clone();
        changed.normalize = false;
        variants.push(("normalization", changed));

        let mut changed = base.clone();
        changed.chunk_max_bytes = 2048;
        variants.push(("chunk size", changed));

        for (name, variant) in variants {
            let mut store = SqliteStore::open_in_memory().unwrap();
            let repository = RepositoryKey::new("repo1");
            store
                .save_todo(
                    &repository,
                    Todo::new(TodoId::new("t1"), "Title", Utc::now()),
                    None,
                )
                .unwrap();
            let mut progress = Vec::new();
            store
                .index_repositories(
                    std::slice::from_ref(&repository),
                    &base,
                    &FakeEmbedder,
                    false,
                    false,
                    &mut progress,
                )
                .unwrap();

            let error = store
                .index_repositories(
                    std::slice::from_ref(&repository),
                    &variant,
                    &FakeEmbedder,
                    false,
                    false,
                    &mut progress,
                )
                .unwrap_err();
            assert!(
                matches!(error, SqliteStoreError::VectorModelMismatch(_)),
                "{name} change was not rejected: {error:?}"
            );
            assert_eq!(error.state_code(), StateErrorCode::StateVectorModelMismatch);
        }
    }

    #[test]
    fn local_rebuild_requires_all_repositories_after_config_change() {
        let mut store = SqliteStore::open_in_memory().unwrap();
        let repo1 = RepositoryKey::new("repo1");
        let repo2 = RepositoryKey::new("repo2");
        for (repository, id) in [(&repo1, "t1"), (&repo2, "t2")] {
            store
                .save_todo(
                    repository,
                    Todo::new(TodoId::new(id), "Title", Utc::now()),
                    None,
                )
                .unwrap();
        }

        let base = embedding_config();
        let mut progress = Vec::new();
        store
            .index_repositories(
                std::slice::from_ref(&repo1),
                &base,
                &FakeEmbedder,
                false,
                false,
                &mut progress,
            )
            .unwrap();

        let mut changed = base.clone();
        changed.model = EmbeddingModel::new("model-b");
        let error = store
            .index_repositories(
                std::slice::from_ref(&repo2),
                &changed,
                &FakeEmbedder,
                true,
                false,
                &mut progress,
            )
            .unwrap_err();
        assert!(matches!(error, SqliteStoreError::VectorModelMismatch(_)));

        store
            .index_repositories(
                &[repo1, repo2],
                &changed,
                &FakeEmbedder,
                true,
                true,
                &mut progress,
            )
            .unwrap();
        assert_eq!(
            store.vector_metadata().unwrap().unwrap().embedding_model,
            EmbeddingModel::new("model-b")
        );
    }

    #[test]
    fn index_skips_chunks_changed_during_embedding() {
        let path = std::env::temp_dir().join(format!(
            "repository-state-index-race-{}-{}.sqlite3",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let cleanup = || {
            let _ = std::fs::remove_file(&path);
            let _ = std::fs::remove_file(format!("{}-wal", path.display()));
            let _ = std::fs::remove_file(format!("{}-shm", path.display()));
        };
        cleanup();

        let repository = RepositoryKey::new("repo1");
        let config = embedding_config();
        {
            let mut store = SqliteStore::open(&path).unwrap();
            store
                .save_todo(
                    &repository,
                    Todo::new(TodoId::new("t1"), "Original", Utc::now()),
                    None,
                )
                .unwrap();
            let mut progress = Vec::new();
            store
                .index_repositories(
                    std::slice::from_ref(&repository),
                    &config,
                    &FakeEmbedder,
                    false,
                    false,
                    &mut progress,
                )
                .unwrap();

            let mut todo = store
                .todo(&repository, &TodoId::new("t1"))
                .unwrap()
                .unwrap();
            todo.set_title("Changed before index");
            todo.touch(Utc::now());
            store
                .save_todo(&repository, todo, Some(Revision::FIRST))
                .unwrap();

            let embedder = MutatingEmbedder {
                database_path: path.clone(),
                repository: repository.clone(),
            };
            let summary = store
                .index_repositories(
                    std::slice::from_ref(&repository),
                    &config,
                    &embedder,
                    false,
                    false,
                    &mut progress,
                )
                .unwrap();
            assert_eq!(summary.embedded, 0);
            assert_eq!(summary.reused, 0);
            assert_eq!(summary.stale, 1);

            let chunks = store.vector_chunks(&repository).unwrap();
            assert_eq!(chunks.len(), 1);
            assert_eq!(chunks[0].text, "Original");
            let hits = store
                .search_vectors(&repository, &[1.0, 0.0], 5, None, false)
                .unwrap();
            assert_eq!(hits.len(), 1);
            assert!(hits[0].stale);
        }
        cleanup();
    }
}
