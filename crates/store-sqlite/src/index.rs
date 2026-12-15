//! Incremental semantic indexing over current repository snapshots.

use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::thread;

use chrono::Utc;
use repository_state_domain::RepositoryKey;
use repository_state_store::{EmbeddingConfig, IndexSummary};

use crate::chunking::{ChunkCandidate, chunks_for_repository};
use crate::vector_index::{
    PreparedRepositoryVectors, StoredVectorChunk, VectorChunkKey, VectorMetadata, vector_chunk_key,
};
use crate::{Embedder, SqliteStore, SqliteStoreError};

impl SqliteStore {
    /// Indexes current records for the selected repositories.
    ///
    /// Progress messages are written to `progress`. The store validates the
    /// configured index shape, reuses unchanged chunks, embeds changed chunks
    /// through `embedder`, and replaces each repository's vectors only after all
    /// provider calls for that repository succeed.
    #[tracing::instrument(
        skip_all,
        fields(
            repositories = repositories.len(),
            model = %config.model,
            dimension = config.dimension.get(),
            rebuild,
            all_scope
        )
    )]
    pub fn index_repositories(
        &mut self,
        repositories: &[RepositoryKey],
        config: &EmbeddingConfig,
        embedder: &dyn Embedder,
        rebuild: bool,
        all_scope: bool,
        progress: &mut dyn Write,
    ) -> Result<IndexSummary, SqliteStoreError> {
        if !(1..=32).contains(&config.threads) {
            return Err(SqliteStoreError::Invalid(
                "embedding threads must be between 1 and 32".to_owned(),
            ));
        }
        if config.batch_size == 0 {
            return Err(SqliteStoreError::Invalid(
                "embedding batch size must be greater than zero".to_owned(),
            ));
        }
        let action = if rebuild { "reindexing" } else { "indexing" };
        writeln!(
            progress,
            "{action} repositories={} model={} dimension={} normalize={} chunk_max_bytes={} batch_size={} threads={}",
            repositories.len(),
            config.model.as_str(),
            config.dimension.get(),
            config.normalize,
            config.chunk_max_bytes,
            config.batch_size,
            config.threads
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
            if !all_scope {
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
        // An all-repository rebuild finishes every provider call before the
        // live index changes. Other modes commit each repository as it goes.
        let atomic = rebuild && all_scope;
        // A configuration change cannot preserve old rows because they belong
        // to another vector space. A dimension change also rebuilds the vec0
        // table inside the final transaction.
        let clear_all = existing_metadata
            .as_ref()
            .is_none_or(|metadata| !metadata.matches_index_config(config));
        let recreate_table = existing_metadata
            .as_ref()
            .is_none_or(|metadata| metadata.vector_dim != config.dimension);
        let mut prepared_repositories = Vec::new();
        let mut summary = IndexSummary::default();
        let mut first_error = None;
        let mut atomic_removed = 0;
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
            if atomic {
                atomic_removed += removed;
            } else {
                summary.removed += removed;
            }
            writeln!(
                progress,
                "repository {}: chunks={} reused={} embed={} remove={}",
                repository.as_str(),
                desired_keys.len(),
                reused,
                to_embed.len(),
                removed
            )?;
            let embedded = embed_batches(
                &to_embed,
                embedder,
                config.threads,
                config.batch_size,
                repository,
                progress,
            )?;
            if first_error.is_none() {
                first_error = embedded.first_error.clone();
            }
            let mut failed_keys = HashSet::new();
            for (batch, vectors) in to_embed.chunks(config.batch_size).zip(embedded.batches) {
                match vectors {
                    Some(vectors) => {
                        for (candidate, vector) in batch.iter().zip(vectors) {
                            stored.push(stored_chunk(candidate, vector, config));
                        }
                    }
                    None => {
                        summary.failed += batch.len();
                        for candidate in batch {
                            failed_keys.insert(vector_chunk_key(
                                candidate.domain,
                                &candidate.record_id,
                                candidate.section_id.as_deref().unwrap_or(""),
                                candidate.chunk_index,
                            ));
                        }
                    }
                }
            }
            writeln!(
                progress,
                "repository {}: storing chunks={}",
                repository.as_str(),
                stored.len()
            )?;
            if atomic {
                prepared_repositories.push(PreparedRepositoryVectors {
                    repository: repository.clone(),
                    chunks: stored,
                    reused_keys,
                    preserve_keys: failed_keys,
                });
            } else {
                let write = self.replace_vectors_with_reuse(
                    repository,
                    &metadata,
                    &stored,
                    &reused_keys,
                    &failed_keys,
                )?;
                summary.embedded += write.embedded;
                summary.reused += write.reused;
                summary.stale += write.stale;
            }
        }
        if summary.failed > 0 {
            return Err(SqliteStoreError::IndexIncomplete {
                failed: summary.failed,
                summary,
                message: first_error.unwrap_or_else(|| "provider request failed".to_owned()),
            });
        }
        if atomic {
            summary.removed += atomic_removed;
            let write = self.replace_vectors_atomic(
                &metadata,
                &prepared_repositories,
                clear_all,
                recreate_table,
            )?;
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

struct EmbedBatchOutcome {
    batches: Vec<Option<Vec<Vec<f32>>>>,
    first_error: Option<String>,
}

#[tracing::instrument(skip_all, fields(repository = %repository.as_str(), threads, batch_size))]
fn embed_batches(
    candidates: &[ChunkCandidate],
    embedder: &dyn Embedder,
    threads: usize,
    batch_size: usize,
    repository: &RepositoryKey,
    progress: &mut dyn Write,
) -> Result<EmbedBatchOutcome, SqliteStoreError> {
    let batch_count = candidates.len().div_ceil(batch_size);
    if batch_count == 0 {
        return Ok(EmbedBatchOutcome {
            batches: Vec::new(),
            first_error: None,
        });
    }
    let worker_count = threads.max(1).min(batch_count);
    writeln!(
        progress,
        "repository {}: embedding batches={} batch_size={} chunks={} threads={}",
        repository.as_str(),
        batch_count,
        batch_size,
        candidates.len(),
        worker_count
    )?;

    let (sender, receiver) = mpsc::channel();
    let mut senders = Vec::with_capacity(worker_count);
    for _ in 0..worker_count {
        senders.push(sender.clone());
    }
    drop(sender);
    let next = AtomicUsize::new(0);
    let mut vectors_by_batch: Vec<Option<Vec<Vec<f32>>>> = vec![None; batch_count];
    let mut first_error = None;
    let span = tracing::Span::current();
    thread::scope(|scope| {
        for sender in senders {
            let next = &next;
            let span = span.clone();
            scope.spawn(move || {
                let _guard = span.enter();
                loop {
                    let batch_index = next.fetch_add(1, Ordering::Relaxed);
                    if batch_index >= batch_count {
                        break;
                    }
                    let start = batch_index * batch_size;
                    let end = (start + batch_size).min(candidates.len());
                    let texts = candidates[start..end]
                        .iter()
                        .map(|candidate| candidate.text.clone())
                        .collect::<Vec<_>>();
                    let result = embedder.embed(&texts);
                    if sender.send((batch_index, result)).is_err() {
                        return;
                    }
                }
            });
        }

        for (batch_index, result) in receiver {
            match result {
                Ok(vectors) => {
                    let start = batch_index * batch_size;
                    let end = (start + batch_size).min(candidates.len());
                    writeln!(
                        progress,
                        "repository {}: embedded batch={}/{} chunks={}",
                        repository.as_str(),
                        batch_index + 1,
                        batch_count,
                        end - start
                    )?;
                    vectors_by_batch[batch_index] = Some(vectors);
                }
                Err(error) => {
                    writeln!(
                        progress,
                        "repository {}: embedding batch={}/{} failed: {error}",
                        repository.as_str(),
                        batch_index + 1,
                        batch_count
                    )?;
                    if first_error.is_none() {
                        first_error = Some(error.to_string());
                    }
                }
            }
        }
        Ok::<(), SqliteStoreError>(())
    })?;

    Ok(EmbedBatchOutcome {
        batches: vectors_by_batch,
        first_error,
    })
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

    struct FailingOnTextEmbedder;

    impl Embedder for FailingOnTextEmbedder {
        fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, crate::EmbedError> {
            if texts.iter().any(|text| text.contains("Beta")) {
                return Err(crate::EmbedError::Request("provider failed".to_owned()));
            }
            Ok(texts.iter().map(|_| vec![1.0, 0.0]).collect())
        }
    }

    struct ThreeDimensionEmbedder;

    impl Embedder for ThreeDimensionEmbedder {
        fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, crate::EmbedError> {
            Ok(texts.iter().map(|_| vec![1.0, 0.0, 0.0]).collect())
        }
    }

    fn embedding_config() -> EmbeddingConfig {
        EmbeddingConfig {
            endpoint: "https://example.test/v1".to_owned(),
            model: EmbeddingModel::new("model-a"),
            dimension: VectorDimension::new(2).unwrap(),
            normalize: true,
            chunk_max_bytes: 4096,
            batch_size: 32,
            threads: 4,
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
            batch_size: 32,
            threads: 4,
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
    fn index_uses_configured_batch_size_and_threads() {
        let mut store = SqliteStore::open_in_memory().unwrap();
        let repository = RepositoryKey::new("repo1");
        for index in 0..10 {
            store
                .save_todo(
                    &repository,
                    Todo::new(TodoId::new(format!("t{index}")), "Title", Utc::now()),
                    None,
                )
                .unwrap();
        }
        let mut config = embedding_config();
        config.batch_size = 3;
        config.threads = 2;

        let mut progress = Vec::new();
        let summary = store
            .index_repositories(
                std::slice::from_ref(&repository),
                &config,
                &FakeEmbedder,
                false,
                false,
                &mut progress,
            )
            .unwrap();
        assert_eq!(summary.embedded, 10);
        assert_eq!(summary.reused, 0);
        let progress = String::from_utf8(progress).unwrap();
        assert!(progress.contains("embedding batches=4 batch_size=3 chunks=10 threads=2"));
        assert_eq!(store.vector_chunks(&repository).unwrap().len(), 10);
    }

    #[test]
    fn index_with_threads_accounts_for_embedding_failure() {
        let mut store = SqliteStore::open_in_memory().unwrap();
        let repository = RepositoryKey::new("repo1");
        for (id, title) in [("t1", "Alpha"), ("t2", "Beta")] {
            store
                .save_todo(
                    &repository,
                    Todo::new(TodoId::new(id), title, Utc::now()),
                    None,
                )
                .unwrap();
        }
        let mut config = embedding_config();
        config.batch_size = 1;
        config.threads = 2;

        let mut progress = Vec::new();
        let error = store
            .index_repositories(
                std::slice::from_ref(&repository),
                &config,
                &FailingOnTextEmbedder,
                false,
                false,
                &mut progress,
            )
            .unwrap_err();
        let SqliteStoreError::IndexIncomplete {
            failed, summary, ..
        } = error
        else {
            panic!("expected incomplete index");
        };
        assert_eq!(failed, 1);
        assert_eq!(summary.failed, 1);
        assert_eq!(summary.embedded, 1);
        assert_eq!(summary.reused, 0);
        let hits = store
            .search_vectors(&repository, &[1.0, 0.0], 5, None, false)
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].record_id, "t1");
    }

    #[test]
    fn failed_chunks_preserve_previous_vectors() {
        let mut store = SqliteStore::open_in_memory().unwrap();
        let repository = RepositoryKey::new("repo1");
        for (id, title) in [("t1", "Alpha"), ("t2", "Beta")] {
            store
                .save_todo(
                    &repository,
                    Todo::new(TodoId::new(id), title, Utc::now()),
                    None,
                )
                .unwrap();
        }
        let mut config = embedding_config();
        config.batch_size = 1;
        config.threads = 2;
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

        let mut changed = store
            .todo(&repository, &TodoId::new("t2"))
            .unwrap()
            .unwrap();
        changed.set_title("Changed Beta");
        changed.touch(Utc::now());
        store
            .save_todo(&repository, changed, Some(Revision::FIRST))
            .unwrap();

        let error = store
            .index_repositories(
                std::slice::from_ref(&repository),
                &config,
                &FailingOnTextEmbedder,
                false,
                false,
                &mut progress,
            )
            .unwrap_err();
        let SqliteStoreError::IndexIncomplete {
            failed, summary, ..
        } = error
        else {
            panic!("expected incomplete index");
        };
        assert_eq!(failed, 1);
        assert_eq!(summary.reused, 1);
        assert_eq!(summary.failed, 1);
        let hits = store
            .search_vectors(&repository, &[1.0, 0.0], 5, None, false)
            .unwrap();
        let beta = hits
            .iter()
            .find(|hit| hit.record_id == "t2")
            .expect("previous beta vector retained");
        assert!(beta.stale);
        assert_eq!(beta.text, "Beta");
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

    #[test]
    fn failed_all_repo_reindex_preserves_previous_index() {
        let mut store = SqliteStore::open_in_memory().unwrap();
        let repo1 = RepositoryKey::new("repo1");
        let repo2 = RepositoryKey::new("repo2");
        for (repository, title) in [(&repo1, "Alpha"), (&repo2, "Beta")] {
            store
                .save_todo(
                    repository,
                    Todo::new(TodoId::new("t1"), title, Utc::now()),
                    None,
                )
                .unwrap();
        }

        let config = embedding_config();
        let mut progress = Vec::new();
        store
            .index_repositories(
                &[repo1.clone(), repo2.clone()],
                &config,
                &FakeEmbedder,
                false,
                false,
                &mut progress,
            )
            .unwrap();
        let metadata_before = store.vector_metadata().unwrap().unwrap();

        let error = store
            .index_repositories(
                &[repo1.clone(), repo2.clone()],
                &config,
                &FailingOnTextEmbedder,
                true,
                true,
                &mut progress,
            )
            .unwrap_err();
        let SqliteStoreError::IndexIncomplete {
            failed, summary, ..
        } = error
        else {
            panic!("expected incomplete index");
        };
        assert_eq!(failed, 1);
        assert_eq!(summary.embedded, 0);
        assert_eq!(summary.removed, 0);
        assert_eq!(
            store.vector_metadata().unwrap().unwrap(),
            metadata_before,
            "failed reindex changed vector metadata"
        );

        for repository in [&repo1, &repo2] {
            let hits = store
                .search_vectors(repository, &[1.0, 0.0], 5, None, false)
                .unwrap();
            assert_eq!(hits.len(), 1);
            assert!(!hits[0].stale);
        }
    }

    #[test]
    fn all_repo_reindex_clears_config_changed_vectors() {
        let mut store = SqliteStore::open_in_memory().unwrap();
        let repo1 = RepositoryKey::new("repo1");
        let repo2 = RepositoryKey::new("repo2");
        for (repository, title) in [(&repo1, "Alpha"), (&repo2, "Beta")] {
            store
                .save_todo(
                    repository,
                    Todo::new(TodoId::new("t1"), title, Utc::now()),
                    None,
                )
                .unwrap();
        }

        let config = embedding_config();
        let mut progress = Vec::new();
        store
            .index_repositories(
                &[repo1.clone(), repo2.clone()],
                &config,
                &FakeEmbedder,
                false,
                false,
                &mut progress,
            )
            .unwrap();

        let mut changed = config;
        changed.model = EmbeddingModel::new("model-b");
        let summary = store
            .index_repositories(
                &[repo1.clone(), repo2.clone()],
                &changed,
                &FakeEmbedder,
                true,
                true,
                &mut progress,
            )
            .unwrap();
        assert_eq!(summary.embedded, 2);
        assert_eq!(summary.reused, 0);
        assert_eq!(summary.stale, 0);
        assert_eq!(
            store.vector_metadata().unwrap().unwrap().embedding_model,
            EmbeddingModel::new("model-b")
        );
        for repository in [&repo1, &repo2] {
            let chunks = store.vector_chunks(repository).unwrap();
            assert_eq!(chunks.len(), 1);
            assert_eq!(chunks[0].embedding_model, EmbeddingModel::new("model-b"));
        }
    }

    #[test]
    fn all_repo_reindex_recreates_table_for_dimension_change() {
        let mut store = SqliteStore::open_in_memory().unwrap();
        let repository = RepositoryKey::new("repo1");
        store
            .save_todo(
                &repository,
                Todo::new(TodoId::new("t1"), "Alpha", Utc::now()),
                None,
            )
            .unwrap();

        let config = embedding_config();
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

        let mut changed = config;
        changed.dimension = VectorDimension::new(3).unwrap();
        let summary = store
            .index_repositories(
                std::slice::from_ref(&repository),
                &changed,
                &ThreeDimensionEmbedder,
                true,
                true,
                &mut progress,
            )
            .unwrap();
        assert_eq!(summary.embedded, 1);
        assert_eq!(
            store.vector_metadata().unwrap().unwrap().vector_dim,
            VectorDimension::new(3).unwrap()
        );
        let hits = store
            .search_vectors(&repository, &[1.0, 0.0, 0.0], 5, None, false)
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert!(!hits[0].stale);
    }
}
