//! Vector index persistence and sqlite-vec KNN search.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};
use repository_state_domain::{LinkDomain, RepositoryKey, Revision};
use repository_state_store::{EmbeddingConfig, EmbeddingModel, VectorDimension, VectorStatus};
use rusqlite::{TransactionBehavior, params};

use crate::{SqliteStore, SqliteStoreError, format_time, parse_time};

const META_MODEL: &str = "embedding_model";
const META_DIMENSION: &str = "vector_dim";
const META_NORMALIZE: &str = "normalize";
const META_CHUNK_MAX_BYTES: &str = "chunk_max_bytes";
const META_GENERATION: &str = "index_generation";

/// Vector index configuration recorded in `vector_meta`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VectorMetadata {
    pub embedding_model: EmbeddingModel,
    pub vector_dim: VectorDimension,
    pub normalize: bool,
    pub chunk_max_bytes: usize,
    pub index_generation: u64,
}

impl VectorMetadata {
    /// Returns true when `config` describes the same index shape.
    pub(crate) fn matches_index_config(&self, config: &EmbeddingConfig) -> bool {
        self.embedding_model == config.model
            && self.vector_dim == config.dimension
            && self.normalize == config.normalize
            && self.chunk_max_bytes == config.chunk_max_bytes
    }

    /// Returns true when `config` queries the same vector space as this index.
    fn matches_query_config(&self, config: &EmbeddingConfig) -> bool {
        self.embedding_model == config.model
            && self.vector_dim == config.dimension
            && self.normalize == config.normalize
    }
}

/// Key identifying one chunk row inside a repository's derived index.
pub(crate) type VectorChunkKey = (String, String, String, usize);

/// Builds the stored key for one vector chunk.
pub(crate) fn vector_chunk_key(
    domain: LinkDomain,
    record_id: &str,
    section_id: &str,
    chunk_index: usize,
) -> VectorChunkKey {
    (
        domain.as_str().to_owned(),
        record_id.to_owned(),
        section_id.to_owned(),
        chunk_index,
    )
}

/// Counts from one checked vector write.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct VectorWriteSummary {
    /// Chunks embedded in this run and written.
    pub embedded: usize,
    /// Chunks reused from the prior index and written.
    pub reused: usize,
    /// Chunks skipped because their record revision changed.
    pub stale: usize,
}

struct ExistingVectorChunk {
    rowid: i64,
    key: VectorChunkKey,
    embedding_model: EmbeddingModel,
    vector_dim: i64,
    normalize: bool,
}

/// Chunks prepared for one repository in an atomic all-repository write.
pub(crate) struct PreparedRepositoryVectors {
    pub repository: RepositoryKey,
    pub chunks: Vec<StoredVectorChunk>,
    pub reused_keys: HashSet<VectorChunkKey>,
    pub preserve_keys: HashSet<VectorChunkKey>,
}

/// One stored vector chunk.
#[derive(Debug, Clone, PartialEq)]
pub struct StoredVectorChunk {
    pub domain: LinkDomain,
    pub record_id: String,
    pub section_id: String,
    pub chunk_index: usize,
    pub record_revision: Revision,
    pub content_sha256: String,
    pub embedding_model: EmbeddingModel,
    pub vector: Vec<f32>,
    pub text: String,
    pub embedded_at: DateTime<Utc>,
}

/// One semantic-search candidate before result formatting.
#[derive(Debug, Clone, PartialEq)]
pub struct RawVectorHit {
    pub domain: LinkDomain,
    pub record_id: String,
    pub section_id: Option<String>,
    pub record_revision: Revision,
    pub distance: f32,
    pub text: String,
    pub stale: bool,
}

impl SqliteStore {
    /// Returns the recorded vector metadata, if the index has been initialized.
    pub fn vector_metadata(&self) -> Result<Option<VectorMetadata>, SqliteStoreError> {
        let mut statement = self
            .connection
            .prepare("SELECT key, value FROM vector_meta")?;
        let rows = statement
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        if rows.is_empty() {
            return Ok(None);
        }
        let values = rows.into_iter().collect::<HashMap<_, _>>();
        let get = |key: &str| {
            values
                .get(key)
                .ok_or_else(|| SqliteStoreError::Invalid(format!("vector_meta missing {key}")))
        };
        let model = EmbeddingModel::new(get(META_MODEL)?.clone());
        let dimension = get(META_DIMENSION)?
            .parse::<usize>()
            .ok()
            .and_then(VectorDimension::new)
            .ok_or_else(|| SqliteStoreError::Invalid("invalid vector_dim".to_owned()))?;
        let normalize = get(META_NORMALIZE)? == "true";
        let chunk_max_bytes = get(META_CHUNK_MAX_BYTES)?
            .parse()
            .map_err(|_| SqliteStoreError::Invalid("invalid chunk_max_bytes".to_owned()))?;
        let index_generation = get(META_GENERATION)?
            .parse()
            .map_err(|_| SqliteStoreError::Invalid("invalid index_generation".to_owned()))?;
        Ok(Some(VectorMetadata {
            embedding_model: model,
            vector_dim: dimension,
            normalize,
            chunk_max_bytes,
            index_generation,
        }))
    }

    /// Checks that the configured query embedder matches the stored index.
    ///
    /// Model, dimension, and normalization select the vector space used by
    /// search. Chunk size changes indexed content but not query vectors, so it
    /// is enforced by [`SqliteStore::index_repositories`] instead. Returns
    /// [`SqliteStoreError::VectorUnavailable`] before the first index run and
    /// [`SqliteStoreError::VectorModelMismatch`] when the query would use a
    /// different vector space.
    pub fn validate_query_embedding_config(
        &self,
        config: &EmbeddingConfig,
    ) -> Result<(), SqliteStoreError> {
        let Some(metadata) = self.vector_metadata()? else {
            return Err(SqliteStoreError::VectorUnavailable(
                "vector index is not initialized; run `repository-state update`".to_owned(),
            ));
        };
        if !self.vec_table_exists()? {
            return Err(SqliteStoreError::VectorUnavailable(
                "vector index table is missing; run `repository-state update`".to_owned(),
            ));
        }
        if !metadata.matches_query_config(config) {
            return Err(SqliteStoreError::VectorModelMismatch(format!(
                "configured model {} dimension {} normalize {} does not match indexed model {} dimension {} normalize {}; run `repository-state --all-repos reindex`",
                config.model.as_str(),
                config.dimension.get(),
                config.normalize,
                metadata.embedding_model.as_str(),
                metadata.vector_dim.get(),
                metadata.normalize
            )));
        }
        Ok(())
    }

    /// Returns index counts and metadata for diagnostics.
    pub fn vector_status(&self) -> Result<VectorStatus, SqliteStoreError> {
        let metadata = self.vector_metadata()?;
        let chunks = count(&self.connection, "SELECT COUNT(*) FROM embedding_chunks")?;
        let missing_vectors = if self.vec_table_exists()? {
            count(
                &self.connection,
                "SELECT COUNT(*) FROM embedding_chunks e WHERE NOT EXISTS (SELECT 1 FROM vec_chunks v WHERE v.rowid = e.rowid)",
            )?
        } else {
            chunks
        };
        let stale_chunks = count(
            &self.connection,
            r#"
SELECT COUNT(*) FROM embedding_chunks e
WHERE
  (e.domain = 'todo' AND NOT EXISTS (
      SELECT 1 FROM current_todos t
      WHERE t.repository_id = e.repository_id AND t.todo_id = e.record_id
        AND t.revision = e.record_revision))
  OR (e.domain = 'context' AND NOT EXISTS (
      SELECT 1 FROM current_context_topics t
      WHERE t.repository_id = e.repository_id AND t.topic_id = e.record_id
        AND t.revision = e.record_revision))
  OR (e.domain = 'plan' AND NOT EXISTS (
      SELECT 1 FROM current_plans t
      WHERE t.repository_id = e.repository_id AND t.plan_id = e.record_id
        AND t.revision = e.record_revision))
"#,
        )?;
        Ok(VectorStatus {
            configured: metadata.is_some(),
            embedding_model: metadata.as_ref().map(|meta| meta.embedding_model.clone()),
            vector_dim: metadata.as_ref().map(|meta| meta.vector_dim),
            normalize: metadata.as_ref().map(|meta| meta.normalize),
            chunk_max_bytes: metadata.as_ref().map(|meta| meta.chunk_max_bytes),
            index_generation: metadata.as_ref().map_or(0, |meta| meta.index_generation),
            chunks,
            stale_chunks,
            missing_vectors,
        })
    }

    /// Creates the `vec0` table when it does not exist.
    pub fn ensure_vector_table(&self, dimension: usize) -> Result<(), SqliteStoreError> {
        ensure_vector_table_on(&self.connection, dimension)
    }

    /// Drops and recreates the `vec0` table with a new dimension.
    pub fn recreate_vector_table(&self, dimension: usize) -> Result<(), SqliteStoreError> {
        recreate_vector_table_on(&self.connection, dimension)
    }

    fn vec_table_exists(&self) -> Result<bool, SqliteStoreError> {
        vec_table_exists_on(&self.connection)
    }

    /// Returns all vector chunks for one repository.
    pub fn vector_chunks(
        &self,
        repository: &RepositoryKey,
    ) -> Result<Vec<StoredVectorChunk>, SqliteStoreError> {
        let Some(repository_id) = self.repository_id(repository)? else {
            return Ok(Vec::new());
        };
        let mut statement = self.connection.prepare(
            "SELECT domain, record_id, section_id, chunk_index, record_revision, content_sha256, embedding_model, text, vector_blob, embedded_at FROM embedding_chunks WHERE repository_id = ?1",
        )?;
        let rows = statement
            .query_map(params![repository_id], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, i64>(4)?,
                    row.get::<_, String>(5)?,
                    row.get::<_, String>(6)?,
                    row.get::<_, String>(7)?,
                    row.get::<_, Vec<u8>>(8)?,
                    row.get::<_, String>(9)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        rows.into_iter()
            .map(
                |(
                    domain,
                    record_id,
                    section_id,
                    chunk_index,
                    revision,
                    content_sha256,
                    embedding_model,
                    text,
                    vector_blob,
                    embedded_at,
                )| {
                    let domain = LinkDomain::from_text(&domain).ok_or_else(|| {
                        SqliteStoreError::Invalid(format!("invalid vector domain {domain:?}"))
                    })?;
                    let record_revision = Revision::new(u32::try_from(revision).map_err(|_| {
                        SqliteStoreError::Invalid("invalid vector revision".to_owned())
                    })?)
                    .ok_or_else(|| {
                        SqliteStoreError::Invalid("invalid vector revision".to_owned())
                    })?;
                    Ok(StoredVectorChunk {
                        domain,
                        record_id,
                        section_id,
                        chunk_index: usize::try_from(chunk_index).map_err(|_| {
                            SqliteStoreError::Invalid("invalid chunk index".to_owned())
                        })?,
                        record_revision,
                        content_sha256,
                        embedding_model: EmbeddingModel::new(embedding_model),
                        vector: decode_vector(&vector_blob)?,
                        text,
                        embedded_at: parse_time(&embedded_at)?,
                    })
                },
            )
            .collect()
    }

    /// Replaces one repository's vectors and records the active vector metadata.
    ///
    /// Each chunk is checked against the current snapshot revision in the write
    /// transaction. A chunk whose revision changed is skipped. An existing row
    /// for that key is retained when it belongs to the same vector space, so
    /// search can report the old content as stale until the next index run.
    pub fn replace_vectors(
        &mut self,
        repository: &RepositoryKey,
        metadata: &VectorMetadata,
        chunks: &[StoredVectorChunk],
    ) -> Result<(), SqliteStoreError> {
        self.replace_vectors_with_reuse(
            repository,
            metadata,
            chunks,
            &HashSet::new(),
            &HashSet::new(),
        )?;
        Ok(())
    }

    /// Writes checked vectors and reports how many chunks were actually stored.
    ///
    /// `reused_keys` identifies chunks that came from the prior index without a
    /// provider call. It only affects the returned counts.
    pub(crate) fn replace_vectors_with_reuse(
        &mut self,
        repository: &RepositoryKey,
        metadata: &VectorMetadata,
        chunks: &[StoredVectorChunk],
        reused_keys: &HashSet<VectorChunkKey>,
        preserve_keys: &HashSet<VectorChunkKey>,
    ) -> Result<VectorWriteSummary, SqliteStoreError> {
        self.ensure_vector_table(metadata.vector_dim.get())?;
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let repository_id = Self::ensure_repository(&transaction, repository)?;
        let summary = write_repository_vectors(
            &transaction,
            repository_id,
            metadata,
            chunks,
            reused_keys,
            preserve_keys,
        )?;
        write_vector_metadata(&transaction, metadata)?;
        transaction.commit()?;
        Ok(summary)
    }

    /// Replaces every selected repository's vectors in one transaction.
    ///
    /// `clear_all` removes every existing vector row before inserting the new
    /// set. Use it when the vector space changed and old rows cannot be
    /// preserved. `recreate_table` rebuilds the `vec0` table when its dimension
    /// changed. Both operations run in the same transaction as the inserts.
    #[tracing::instrument(
        skip_all,
        fields(repositories = repositories.len(), clear_all, recreate_table)
    )]
    pub(crate) fn replace_vectors_atomic(
        &mut self,
        metadata: &VectorMetadata,
        repositories: &[PreparedRepositoryVectors],
        clear_all: bool,
        recreate_table: bool,
    ) -> Result<VectorWriteSummary, SqliteStoreError> {
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if recreate_table {
            recreate_vector_table_on(&transaction, metadata.vector_dim.get())?;
        } else {
            ensure_vector_table_on(&transaction, metadata.vector_dim.get())?;
        }
        if clear_all {
            transaction.execute("DELETE FROM vec_chunks", [])?;
            transaction.execute("DELETE FROM embedding_chunks", [])?;
        }

        let mut summary = VectorWriteSummary::default();
        for prepared in repositories {
            let repository_id = Self::ensure_repository(&transaction, &prepared.repository)?;
            let write = write_repository_vectors(
                &transaction,
                repository_id,
                metadata,
                &prepared.chunks,
                &prepared.reused_keys,
                &prepared.preserve_keys,
            )?;
            summary.embedded += write.embedded;
            summary.reused += write.reused;
            summary.stale += write.stale;
        }
        write_vector_metadata(&transaction, metadata)?;
        transaction.commit()?;
        Ok(summary)
    }

    /// Searches stored vectors with sqlite-vec L2 distance and deduplicates by
    /// chunk anchor.
    #[tracing::instrument(
        skip_all,
        fields(repository = %repository.as_str(), limit, include_terminal)
    )]
    pub fn search_vectors(
        &self,
        repository: &RepositoryKey,
        query: &[f32],
        limit: usize,
        domain: Option<LinkDomain>,
        include_terminal: bool,
    ) -> Result<Vec<RawVectorHit>, SqliteStoreError> {
        if limit == 0 || query.is_empty() {
            return Ok(Vec::new());
        }
        let Some(repository_id) = self.repository_id(repository)? else {
            return Ok(Vec::new());
        };
        if !self.vec_table_exists()? {
            return Ok(Vec::new());
        }
        let overfetch = if include_terminal { 4 } else { 8 };
        let k = limit.saturating_mul(overfetch).clamp(64, 4096);
        let mut sql = String::from(
            "SELECT e.domain, e.record_id, e.section_id, e.record_revision, e.text, v.distance,
                CASE
                  WHEN e.domain = 'todo' THEN (
                    SELECT t.status FROM current_todos t WHERE t.repository_id = e.repository_id
                      AND t.todo_id = e.record_id)
                  WHEN e.domain = 'context' THEN (
                    SELECT t.status FROM current_context_topics t WHERE t.repository_id = e.repository_id
                      AND t.topic_id = e.record_id)
                  WHEN e.domain = 'plan' THEN (
                    SELECT t.status FROM current_plans t WHERE t.repository_id = e.repository_id
                      AND t.plan_id = e.record_id)
                END,
                CASE
                  WHEN e.domain = 'todo' THEN (
                    SELECT t.revision FROM current_todos t WHERE t.repository_id = e.repository_id
                      AND t.todo_id = e.record_id)
                  WHEN e.domain = 'context' THEN (
                    SELECT t.revision FROM current_context_topics t WHERE t.repository_id = e.repository_id
                      AND t.topic_id = e.record_id)
                  WHEN e.domain = 'plan' THEN (
                    SELECT t.revision FROM current_plans t WHERE t.repository_id = e.repository_id
                      AND t.plan_id = e.record_id)
                END
             FROM (
                 SELECT rowid, distance FROM vec_chunks
                 WHERE embedding MATCH ?1 AND k = ?2 AND repository_id = ?3",
        );
        if domain.is_some() {
            sql.push_str(" AND domain = ?4");
        }
        sql.push_str(") v JOIN embedding_chunks e ON e.rowid = v.rowid ORDER BY v.distance");
        let mut statement = self.connection.prepare(&sql)?;
        let map_row = |row: &rusqlite::Row<'_>| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, f64>(5)?,
                row.get::<_, Option<String>>(6)?,
                row.get::<_, Option<i64>>(7)?,
            ))
        };
        let query_json = serde_json::to_string(query)?;
        let rows = if let Some(domain) = domain {
            statement
                .query_map(
                    params![query_json, k as i64, repository_id, domain.as_str()],
                    map_row,
                )?
                .collect::<rusqlite::Result<Vec<_>>>()?
        } else {
            statement
                .query_map(params![query_json, k as i64, repository_id], map_row)?
                .collect::<rusqlite::Result<Vec<_>>>()?
        };
        let mut best: HashMap<(String, String), RawVectorHit> = HashMap::new();
        for (domain, record_id, _section_id, revision, text, distance, status, current_revision) in
            rows
        {
            if !include_terminal && (status.is_none() || status.as_deref() == Some("terminal")) {
                continue;
            }
            let domain = LinkDomain::from_text(&domain).ok_or_else(|| {
                SqliteStoreError::Invalid(format!("invalid vector domain {domain:?}"))
            })?;
            let record_revision =
                Revision::new(u32::try_from(revision).map_err(|_| {
                    SqliteStoreError::Invalid("invalid vector revision".to_owned())
                })?)
                .ok_or_else(|| SqliteStoreError::Invalid("invalid vector revision".to_owned()))?;
            let distance = distance as f32;
            let key = (domain.as_str().to_owned(), record_id.clone());
            let hit = RawVectorHit {
                domain,
                record_id,
                section_id: None,
                record_revision,
                distance,
                text,
                stale: current_revision != Some(revision),
            };
            match best.get(&key) {
                Some(existing) if existing.distance <= hit.distance => {}
                _ => {
                    best.insert(key, hit);
                }
            }
        }
        let mut hits = best.into_values().collect::<Vec<_>>();
        hits.sort_by(|left, right| left.distance.total_cmp(&right.distance));
        hits.truncate(limit);
        Ok(hits)
    }
}

fn vec_table_exists_on(connection: &rusqlite::Connection) -> Result<bool, SqliteStoreError> {
    let count: i64 = connection.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'vec_chunks'",
        [],
        |row| row.get(0),
    )?;
    Ok(count > 0)
}

fn create_vector_table_on(
    connection: &rusqlite::Connection,
    dimension: usize,
) -> Result<(), SqliteStoreError> {
    if dimension == 0 {
        return Err(SqliteStoreError::Invalid(
            "vector dimension must be greater than zero".to_owned(),
        ));
    }
    let sql = format!(
        "CREATE VIRTUAL TABLE IF NOT EXISTS vec_chunks USING vec0(
            embedding float[{dimension}],
            repository_id INTEGER partition key,
            domain TEXT,
            record_id TEXT
         )"
    );
    connection.execute_batch(&sql)?;
    Ok(())
}

fn ensure_vector_table_on(
    connection: &rusqlite::Connection,
    dimension: usize,
) -> Result<(), SqliteStoreError> {
    if !vec_table_exists_on(connection)? {
        create_vector_table_on(connection, dimension)?;
    }
    Ok(())
}

fn recreate_vector_table_on(
    connection: &rusqlite::Connection,
    dimension: usize,
) -> Result<(), SqliteStoreError> {
    connection.execute("DROP TABLE IF EXISTS vec_chunks", [])?;
    create_vector_table_on(connection, dimension)
}

fn write_repository_vectors(
    transaction: &rusqlite::Transaction<'_>,
    repository_id: i64,
    metadata: &VectorMetadata,
    chunks: &[StoredVectorChunk],
    reused_keys: &HashSet<VectorChunkKey>,
    preserve_keys: &HashSet<VectorChunkKey>,
) -> Result<VectorWriteSummary, SqliteStoreError> {
    let current_revisions = current_revisions(transaction, repository_id)?;
    let existing = existing_chunk_rows(transaction, repository_id)?;

    let mut desired_keys = HashSet::with_capacity(chunks.len());
    let mut valid = Vec::with_capacity(chunks.len());
    let mut skipped_keys = HashSet::new();
    for chunk in chunks {
        let key = vector_chunk_key(
            chunk.domain,
            &chunk.record_id,
            &chunk.section_id,
            chunk.chunk_index,
        );
        if !desired_keys.insert(key.clone()) {
            return Err(SqliteStoreError::Invalid(format!(
                "duplicate vector chunk key: {key:?}"
            )));
        }
        let current = current_revisions
            .get(&(chunk.domain.as_str().to_owned(), chunk.record_id.clone()))
            .copied();
        if current == Some(chunk.record_revision.get() as i64) {
            valid.push((chunk, key));
        } else {
            skipped_keys.insert(key);
        }
    }

    {
        let mut delete_embedding =
            transaction.prepare("DELETE FROM embedding_chunks WHERE rowid = ?1")?;
        let mut delete_vector = transaction.prepare("DELETE FROM vec_chunks WHERE rowid = ?1")?;
        for row in &existing {
            let preserve = (skipped_keys.contains(&row.key) || preserve_keys.contains(&row.key))
                && row.embedding_model == metadata.embedding_model
                && row.vector_dim == metadata.vector_dim.get() as i64
                && row.normalize == metadata.normalize;
            if !preserve {
                delete_embedding.execute([row.rowid])?;
                delete_vector.execute([row.rowid])?;
            }
        }
    }

    let mut summary = VectorWriteSummary::default();
    {
        let mut embedding_statement = transaction.prepare(
            "INSERT INTO embedding_chunks (
                repository_id, domain, record_id, section_id, chunk_index,
                record_revision, content_sha256, embedding_model, vector_dim,
                normalize, text, vector_blob, embedded_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
        )?;
        let mut vector_statement = transaction.prepare(
            "INSERT INTO vec_chunks (rowid, embedding, repository_id, domain, record_id)
             VALUES (?1, ?2, ?3, ?4, ?5)",
        )?;
        for (chunk, key) in valid {
            embedding_statement.execute(params![
                repository_id,
                chunk.domain.as_str(),
                chunk.record_id,
                chunk.section_id,
                chunk.chunk_index as i64,
                chunk.record_revision.get() as i64,
                chunk.content_sha256,
                chunk.embedding_model.as_str(),
                metadata.vector_dim.get() as i64,
                metadata.normalize,
                chunk.text,
                encode_vector(&chunk.vector),
                format_time(chunk.embedded_at),
            ])?;
            vector_statement.execute(params![
                transaction.last_insert_rowid(),
                serde_json::to_string(&chunk.vector)?,
                repository_id,
                chunk.domain.as_str(),
                chunk.record_id,
            ])?;
            if reused_keys.contains(&key) {
                summary.reused += 1;
            } else {
                summary.embedded += 1;
            }
        }
    }
    summary.stale = skipped_keys.len();
    Ok(summary)
}

fn current_revisions(
    transaction: &rusqlite::Transaction<'_>,
    repository_id: i64,
) -> Result<HashMap<(String, String), i64>, SqliteStoreError> {
    let mut statement = transaction.prepare(
        "SELECT 'todo', todo_id, revision FROM current_todos WHERE repository_id = ?1
         UNION ALL
         SELECT 'context', topic_id, revision FROM current_context_topics WHERE repository_id = ?1
         UNION ALL
         SELECT 'plan', plan_id, revision FROM current_plans WHERE repository_id = ?1",
    )?;
    let rows = statement.query_map([repository_id], |row| {
        Ok((
            (row.get::<_, String>(0)?, row.get::<_, String>(1)?),
            row.get::<_, i64>(2)?,
        ))
    })?;
    let mut revisions = HashMap::new();
    for row in rows {
        let (key, revision) = row?;
        revisions.insert(key, revision);
    }
    Ok(revisions)
}

fn existing_chunk_rows(
    transaction: &rusqlite::Transaction<'_>,
    repository_id: i64,
) -> Result<Vec<ExistingVectorChunk>, SqliteStoreError> {
    let mut statement = transaction.prepare(
        "SELECT rowid, domain, record_id, section_id, chunk_index,
                embedding_model, vector_dim, normalize
         FROM embedding_chunks WHERE repository_id = ?1",
    )?;
    let rows = statement.query_map([repository_id], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, i64>(4)?,
            row.get::<_, String>(5)?,
            row.get::<_, i64>(6)?,
            row.get::<_, i64>(7)?,
        ))
    })?;
    let mut existing = Vec::new();
    for row in rows {
        let (rowid, domain, record_id, section_id, chunk_index, model, vector_dim, normalize) =
            row?;
        let chunk_index = usize::try_from(chunk_index)
            .map_err(|_| SqliteStoreError::Invalid("invalid vector chunk_index".to_owned()))?;
        existing.push(ExistingVectorChunk {
            rowid,
            key: (domain, record_id, section_id, chunk_index),
            embedding_model: EmbeddingModel::new(model),
            vector_dim,
            normalize: normalize != 0,
        });
    }
    Ok(existing)
}

fn write_vector_metadata(
    transaction: &rusqlite::Transaction<'_>,
    metadata: &VectorMetadata,
) -> Result<(), SqliteStoreError> {
    transaction.execute(
        "INSERT INTO vector_meta (key, value) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![META_MODEL, metadata.embedding_model.as_str()],
    )?;
    transaction.execute(
        "INSERT INTO vector_meta (key, value) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![META_DIMENSION, metadata.vector_dim.get().to_string()],
    )?;
    transaction.execute(
        "INSERT INTO vector_meta (key, value) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![
            META_NORMALIZE,
            if metadata.normalize { "true" } else { "false" }
        ],
    )?;
    transaction.execute(
        "INSERT INTO vector_meta (key, value) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![META_CHUNK_MAX_BYTES, metadata.chunk_max_bytes.to_string()],
    )?;
    transaction.execute(
        "INSERT INTO vector_meta (key, value) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![META_GENERATION, metadata.index_generation.to_string()],
    )?;
    Ok(())
}

fn count(connection: &rusqlite::Connection, sql: &str) -> Result<usize, SqliteStoreError> {
    let value: i64 = connection.query_row(sql, [], |row| row.get(0))?;
    Ok(usize::try_from(value).unwrap_or(0))
}

fn encode_vector(vector: &[f32]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(vector.len() * 4);
    for value in vector {
        bytes.extend_from_slice(&value.to_le_bytes());
    }
    bytes
}

fn decode_vector(bytes: &[u8]) -> Result<Vec<f32>, SqliteStoreError> {
    if !bytes.len().is_multiple_of(4) {
        return Err(SqliteStoreError::Invalid(
            "vector blob length is not a multiple of 4".to_owned(),
        ));
    }
    Ok(bytes
        .chunks_exact(4)
        .map(|chunk| f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use repository_state_domain::{
        RepositoryKey, StateErrorCode, Status, TerminalReason, Todo, TodoId,
    };
    use repository_state_store::{RecordStore, VectorDimension};

    fn query_config() -> EmbeddingConfig {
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

    fn vector_metadata() -> VectorMetadata {
        VectorMetadata {
            embedding_model: EmbeddingModel::new("model-a"),
            vector_dim: VectorDimension::new(2).unwrap(),
            normalize: true,
            chunk_max_bytes: 4096,
            index_generation: 1,
        }
    }

    fn stored_chunk(record_id: &str) -> StoredVectorChunk {
        StoredVectorChunk {
            domain: LinkDomain::Todo,
            record_id: record_id.to_owned(),
            section_id: String::new(),
            chunk_index: 0,
            record_revision: Revision::FIRST,
            content_sha256: "hash".to_owned(),
            embedding_model: EmbeddingModel::new("model-a"),
            vector: vec![1.0, 0.0],
            text: "Title".to_owned(),
            embedded_at: Utc::now(),
        }
    }

    fn save_indexed_todo(store: &mut SqliteStore, repository: &RepositoryKey, record_id: &str) {
        store
            .save_todo(
                repository,
                Todo::new(TodoId::new(record_id), "Title", Utc::now()),
                None,
            )
            .unwrap();
        store
            .replace_vectors(repository, &vector_metadata(), &[stored_chunk(record_id)])
            .unwrap();
    }

    #[test]
    fn vectors_round_trip_as_little_endian() {
        let values = vec![1.0_f32, -2.5, 3.25];
        assert_eq!(decode_vector(&encode_vector(&values)).unwrap(), values);
    }

    #[test]
    fn vector_chunks_round_trip_and_report_stale_records() {
        let mut store = SqliteStore::open_in_memory().unwrap();
        let repository = RepositoryKey::new("repo1");
        let todo = Todo::new(TodoId::new("t1"), "Title", Utc::now());
        store.save_todo(&repository, todo, None).unwrap();
        let metadata = VectorMetadata {
            embedding_model: EmbeddingModel::new("test"),
            vector_dim: VectorDimension::new(2).unwrap(),
            normalize: true,
            chunk_max_bytes: 4096,
            index_generation: 1,
        };
        let chunk = StoredVectorChunk {
            domain: LinkDomain::Todo,
            record_id: "t1".to_owned(),
            section_id: String::new(),
            chunk_index: 0,
            record_revision: Revision::FIRST,
            content_sha256: "hash".to_owned(),
            embedding_model: EmbeddingModel::new("test"),
            vector: vec![1.0, 0.0],
            text: "Title".to_owned(),
            embedded_at: Utc::now(),
        };
        store
            .replace_vectors(&repository, &metadata, &[chunk])
            .unwrap();
        let status = store.vector_status().unwrap();
        assert!(status.configured);
        assert_eq!(status.chunks, 1);
        assert_eq!(status.stale_chunks, 0);
        assert_eq!(status.missing_vectors, 0);
        assert_eq!(store.vector_chunks(&repository).unwrap().len(), 1);
        let hits = store
            .search_vectors(&repository, &[1.0, 0.0], 5, None, false)
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert!(!hits[0].stale);
        assert!(hits[0].distance < 1e-6);

        let mut todo = store
            .todo(&repository, &TodoId::new("t1"))
            .unwrap()
            .unwrap();
        todo.set_title("Updated");
        todo.touch(Utc::now());
        store
            .save_todo(&repository, todo, Some(Revision::FIRST))
            .unwrap();
        assert_eq!(store.vector_status().unwrap().stale_chunks, 1);
        assert!(
            store
                .search_vectors(&repository, &[1.0, 0.0], 5, None, false)
                .unwrap()[0]
                .stale
        );
    }

    #[test]
    fn terminal_records_are_optional_in_search_results() {
        let mut store = SqliteStore::open_in_memory().unwrap();
        let repository = RepositoryKey::new("repo1");
        let mut todo = Todo::new(TodoId::new("t1"), "Finished", Utc::now());
        todo.set_status(Status::terminal(Utc::now(), TerminalReason::Completed));
        todo.set_verification(Some("done".to_owned()));
        store.save_todo(&repository, todo, None).unwrap();
        let metadata = VectorMetadata {
            embedding_model: EmbeddingModel::new("test"),
            vector_dim: VectorDimension::new(2).unwrap(),
            normalize: true,
            chunk_max_bytes: 4096,
            index_generation: 1,
        };
        let chunk = StoredVectorChunk {
            domain: LinkDomain::Todo,
            record_id: "t1".to_owned(),
            section_id: String::new(),
            chunk_index: 0,
            record_revision: Revision::FIRST,
            content_sha256: "hash".to_owned(),
            embedding_model: EmbeddingModel::new("test"),
            vector: vec![1.0, 0.0],
            text: "Finished".to_owned(),
            embedded_at: Utc::now(),
        };
        store
            .replace_vectors(&repository, &metadata, &[chunk])
            .unwrap();

        assert!(
            store
                .search_vectors(&repository, &[1.0, 0.0], 5, None, false)
                .unwrap()
                .is_empty()
        );
        let hits = store
            .search_vectors(&repository, &[1.0, 0.0], 5, None, true)
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert!(!hits[0].stale);
    }

    #[test]
    fn terminal_transition_after_index_is_excluded() {
        let mut store = SqliteStore::open_in_memory().unwrap();
        let repository = RepositoryKey::new("repo1");
        save_indexed_todo(&mut store, &repository, "t1");

        let mut todo = store
            .todo(&repository, &TodoId::new("t1"))
            .unwrap()
            .unwrap();
        todo.set_status(Status::Active);
        todo.touch(Utc::now());
        store
            .save_todo(&repository, todo, Some(Revision::FIRST))
            .unwrap();

        let mut todo = store
            .todo(&repository, &TodoId::new("t1"))
            .unwrap()
            .unwrap();
        todo.set_status(Status::terminal(Utc::now(), TerminalReason::Completed));
        todo.set_verification(Some("done".to_owned()));
        todo.touch(Utc::now());
        store
            .save_todo(
                &repository,
                todo,
                Some(Revision::FIRST.checked_next().unwrap()),
            )
            .unwrap();

        assert!(
            store
                .search_vectors(&repository, &[1.0, 0.0], 5, None, false)
                .unwrap()
                .is_empty()
        );
        let hits = store
            .search_vectors(&repository, &[1.0, 0.0], 5, None, true)
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert!(hits[0].stale);
    }

    #[test]
    fn removed_transition_after_index_is_excluded() {
        let mut store = SqliteStore::open_in_memory().unwrap();
        let repository = RepositoryKey::new("repo1");
        save_indexed_todo(&mut store, &repository, "t1");

        let mut todo = store
            .todo(&repository, &TodoId::new("t1"))
            .unwrap()
            .unwrap();
        todo.set_status(Status::terminal(Utc::now(), TerminalReason::Removed));
        todo.touch(Utc::now());
        store
            .save_todo(&repository, todo, Some(Revision::FIRST))
            .unwrap();

        assert!(
            store
                .search_vectors(&repository, &[1.0, 0.0], 5, None, false)
                .unwrap()
                .is_empty()
        );
        let hits = store
            .search_vectors(&repository, &[1.0, 0.0], 5, None, true)
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert!(hits[0].stale);
    }

    #[test]
    fn stale_revision_preserves_the_previous_vector() {
        let mut store = SqliteStore::open_in_memory().unwrap();
        let repository = RepositoryKey::new("repo1");
        save_indexed_todo(&mut store, &repository, "t1");

        let mut todo = store
            .todo(&repository, &TodoId::new("t1"))
            .unwrap()
            .unwrap();
        todo.set_title("Updated");
        todo.touch(Utc::now());
        store
            .save_todo(&repository, todo, Some(Revision::FIRST))
            .unwrap();

        let mut stale = stored_chunk("t1");
        stale.text = "Updated".to_owned();
        stale.content_sha256 = "updated".to_owned();
        stale.vector = vec![0.0, 1.0];
        let summary = store
            .replace_vectors_with_reuse(
                &repository,
                &vector_metadata(),
                &[stale],
                &std::collections::HashSet::new(),
                &std::collections::HashSet::new(),
            )
            .unwrap();
        assert_eq!(summary.embedded, 0);
        assert_eq!(summary.reused, 0);
        assert_eq!(summary.stale, 1);

        let chunks = store.vector_chunks(&repository).unwrap();
        assert_eq!(chunks.len(), 1);
        assert_eq!(chunks[0].text, "Title");
        let hits = store
            .search_vectors(&repository, &[1.0, 0.0], 5, None, false)
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert!(hits[0].stale);
        assert!(hits[0].distance < 1e-6);
    }

    #[test]
    fn subsection_matches_return_one_record() {
        let mut store = SqliteStore::open_in_memory().unwrap();
        let repository = RepositoryKey::new("repo1");
        store
            .save_todo(
                &repository,
                Todo::new(TodoId::new("t1"), "Title", Utc::now()),
                None,
            )
            .unwrap();

        let mut section_one = stored_chunk("t1");
        section_one.section_id = "s1".to_owned();
        section_one.text = "Title\nSection One\nbody one".to_owned();
        section_one.content_sha256 = "s1".to_owned();
        section_one.vector = vec![1.0, 0.0];
        let mut section_two = stored_chunk("t1");
        section_two.section_id = "s2".to_owned();
        section_two.text = "Title\nSection Two\nbody two".to_owned();
        section_two.content_sha256 = "s2".to_owned();
        section_two.vector = vec![0.0, 1.0];
        store
            .replace_vectors(&repository, &vector_metadata(), &[section_one, section_two])
            .unwrap();

        let hits = store
            .search_vectors(&repository, &[1.0, 0.0], 5, None, false)
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert!(hits[0].section_id.is_none());
        assert!(hits[0].text.contains("Section One"));
        assert!(hits[0].distance < 1e-6);
    }

    #[test]
    fn failed_atomic_write_rolls_back_table_recreation() {
        let mut store = SqliteStore::open_in_memory().unwrap();
        let repository = RepositoryKey::new("repo1");
        save_indexed_todo(&mut store, &repository, "t1");

        let mut metadata = vector_metadata();
        metadata.vector_dim = VectorDimension::new(3).unwrap();
        metadata.index_generation = 2;
        let prepared = PreparedRepositoryVectors {
            repository: repository.clone(),
            chunks: vec![stored_chunk("t1"), stored_chunk("t1")],
            reused_keys: std::collections::HashSet::new(),
            preserve_keys: std::collections::HashSet::new(),
        };

        let error = store
            .replace_vectors_atomic(&metadata, &[prepared], false, true)
            .unwrap_err();
        assert!(matches!(error, SqliteStoreError::Invalid(_)));
        assert_eq!(
            store.vector_metadata().unwrap().unwrap().vector_dim,
            VectorDimension::new(2).unwrap()
        );
        let hits = store
            .search_vectors(&repository, &[1.0, 0.0], 5, None, false)
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert!(!hits[0].stale);
    }

    #[test]
    fn query_validation_requires_an_initialized_index() {
        let store = SqliteStore::open_in_memory().unwrap();
        let error = store
            .validate_query_embedding_config(&query_config())
            .unwrap_err();
        assert!(matches!(error, SqliteStoreError::VectorUnavailable(_)));
        assert_eq!(error.state_code(), StateErrorCode::StateVectorUnavailable);
        assert!(
            error
                .to_state_error()
                .to_string()
                .starts_with("state-vector-unavailable:")
        );
    }

    #[test]
    fn query_validation_rejects_a_different_vector_space() {
        let mut store = SqliteStore::open_in_memory().unwrap();
        let repository = RepositoryKey::new("repo1");
        store
            .save_todo(
                &repository,
                Todo::new(TodoId::new("t1"), "Title", Utc::now()),
                None,
            )
            .unwrap();
        store
            .replace_vectors(&repository, &vector_metadata(), &[stored_chunk("t1")])
            .unwrap();

        store
            .validate_query_embedding_config(&query_config())
            .unwrap();

        let mut chunk_only = query_config();
        chunk_only.chunk_max_bytes = 2048;
        store.validate_query_embedding_config(&chunk_only).unwrap();

        let mut variants = Vec::new();
        let mut changed = query_config();
        changed.model = EmbeddingModel::new("model-b");
        variants.push(("model", changed));

        let mut changed = query_config();
        changed.dimension = VectorDimension::new(3).unwrap();
        variants.push(("dimension", changed));

        let mut changed = query_config();
        changed.normalize = false;
        variants.push(("normalization", changed));

        for (name, variant) in variants {
            let error = store.validate_query_embedding_config(&variant).unwrap_err();
            assert!(
                matches!(error, SqliteStoreError::VectorModelMismatch(_)),
                "{name} change was not rejected: {error:?}"
            );
            assert_eq!(error.state_code(), StateErrorCode::StateVectorModelMismatch);
            assert!(
                error
                    .to_state_error()
                    .to_string()
                    .starts_with("state-vector-model-mismatch:")
            );
        }
    }

    #[test]
    fn query_validation_requires_the_vector_table() {
        let mut store = SqliteStore::open_in_memory().unwrap();
        let repository = RepositoryKey::new("repo1");
        store
            .save_todo(
                &repository,
                Todo::new(TodoId::new("t1"), "Title", Utc::now()),
                None,
            )
            .unwrap();
        store
            .replace_vectors(&repository, &vector_metadata(), &[stored_chunk("t1")])
            .unwrap();
        store
            .connection
            .execute("DROP TABLE vec_chunks", [])
            .unwrap();

        let error = store
            .validate_query_embedding_config(&query_config())
            .unwrap_err();
        assert!(matches!(error, SqliteStoreError::VectorUnavailable(_)));
    }
}
