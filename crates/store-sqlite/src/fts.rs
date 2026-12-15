//! Full-text search over indexed chunks.

use std::collections::HashMap;

use repository_state_domain::{LinkDomain, RepositoryKey, Revision};
use rusqlite::{Connection, params};

use crate::{SqliteStore, SqliteStoreError};

/// One BM25 hit before result formatting.
#[derive(Debug, Clone, PartialEq)]
pub struct RawTextHit {
    pub domain: LinkDomain,
    pub record_id: String,
    pub record_revision: Revision,
    pub text: String,
    pub stale: bool,
    /// FTS5 BM25 score. Lower is better.
    pub rank: f64,
}

pub(crate) fn ensure_fts_backfilled(connection: &Connection) -> Result<(), SqliteStoreError> {
    let embeddings: i64 =
        connection.query_row("SELECT COUNT(*) FROM embedding_chunks", [], |row| {
            row.get(0)
        })?;
    let indexed: i64 =
        connection.query_row("SELECT COUNT(*) FROM chunk_fts", [], |row| row.get(0))?;
    if embeddings == indexed {
        return Ok(());
    }
    let transaction = connection.unchecked_transaction()?;
    transaction.execute("DELETE FROM chunk_fts", [])?;
    transaction.execute(
        "INSERT INTO chunk_fts (rowid, text) SELECT rowid, text FROM embedding_chunks",
        [],
    )?;
    transaction.commit()?;
    Ok(())
}

impl SqliteStore {
    /// Searches indexed chunk text with FTS5 BM25 ranking.
    ///
    /// Terminal and removed records are filtered using the current snapshots.
    /// Results deduplicate by record and return the lowest BM25 rank per record.
    #[tracing::instrument(
        skip_all,
        fields(repository = %repository.as_str(), limit, include_terminal)
    )]
    pub fn search_text(
        &self,
        repository: &RepositoryKey,
        query: &str,
        limit: usize,
        domain: Option<LinkDomain>,
        include_terminal: bool,
    ) -> Result<Vec<RawTextHit>, SqliteStoreError> {
        let Some(query) = fts_query(query) else {
            return Ok(Vec::new());
        };
        if limit == 0 {
            return Ok(Vec::new());
        }
        let Some(repository_id) = self.repository_id(repository)? else {
            return Ok(Vec::new());
        };
        let overfetch = if include_terminal { 4 } else { 8 };
        let k = limit.saturating_mul(overfetch).clamp(64, 4096);
        let mut sql = String::from(
            "SELECT e.domain, e.record_id, e.record_revision, e.text,
                    bm25(chunk_fts) AS rank,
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
             FROM chunk_fts
             JOIN embedding_chunks e ON e.rowid = chunk_fts.rowid
             WHERE chunk_fts MATCH ?1 AND e.repository_id = ?2",
        );
        if domain.is_some() {
            sql.push_str(" AND e.domain = ?4");
        }
        sql.push_str(" ORDER BY rank LIMIT ?3");
        let mut statement = self.connection.prepare(&sql)?;
        let map_row = |row: &rusqlite::Row<'_>| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, f64>(4)?,
                row.get::<_, Option<String>>(5)?,
                row.get::<_, Option<i64>>(6)?,
            ))
        };
        let rows = if let Some(domain) = domain {
            statement
                .query_map(
                    params![query, repository_id, k as i64, domain.as_str()],
                    map_row,
                )?
                .collect::<rusqlite::Result<Vec<_>>>()?
        } else {
            statement
                .query_map(params![query, repository_id, k as i64], map_row)?
                .collect::<rusqlite::Result<Vec<_>>>()?
        };

        let mut best: HashMap<(String, String), RawTextHit> = HashMap::new();
        for (domain, record_id, revision, text, rank, status, current_revision) in rows {
            if !include_terminal && (status.is_none() || status.as_deref() == Some("terminal")) {
                continue;
            }
            let domain = LinkDomain::from_text(&domain).ok_or_else(|| {
                SqliteStoreError::Invalid(format!("invalid text domain {domain:?}"))
            })?;
            let record_revision = Revision::new(
                u32::try_from(revision)
                    .map_err(|_| SqliteStoreError::Invalid("invalid text revision".to_owned()))?,
            )
            .ok_or_else(|| SqliteStoreError::Invalid("invalid text revision".to_owned()))?;
            let key = (domain.as_str().to_owned(), record_id.clone());
            let hit = RawTextHit {
                domain,
                record_id,
                record_revision,
                text,
                stale: current_revision != Some(revision),
                rank,
            };
            match best.get(&key) {
                Some(existing) if existing.rank <= hit.rank => {}
                _ => {
                    best.insert(key, hit);
                }
            }
        }
        let mut hits = best.into_values().collect::<Vec<_>>();
        hits.sort_by(|left, right| left.rank.total_cmp(&right.rank));
        hits.truncate(limit);
        Ok(hits)
    }
}

fn fts_query(query: &str) -> Option<String> {
    let terms = query
        .split_whitespace()
        .filter(|term| !term.is_empty())
        .map(|term| format!("\"{}\"", term.replace('"', "\"\"")))
        .collect::<Vec<_>>();
    (!terms.is_empty()).then(|| terms.join(" OR "))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{DateTime, Utc};
    use repository_state_domain::{Todo, TodoId};
    use repository_state_store::{EmbeddingModel, RecordStore, VectorDimension};

    use crate::vector_index::{StoredVectorChunk, VectorMetadata};

    fn at(seconds: i64) -> DateTime<Utc> {
        DateTime::from_timestamp(seconds, 0).expect("valid timestamp")
    }

    fn metadata() -> VectorMetadata {
        VectorMetadata {
            embedding_model: EmbeddingModel::new("test"),
            vector_dim: VectorDimension::new(2).unwrap(),
            normalize: true,
            chunk_max_bytes: 4096,
            index_generation: 1,
        }
    }

    fn chunk(text: &str) -> StoredVectorChunk {
        StoredVectorChunk {
            domain: LinkDomain::Todo,
            record_id: "t1".to_owned(),
            section_id: String::new(),
            chunk_index: 0,
            record_revision: Revision::FIRST,
            content_sha256: "hash".to_owned(),
            embedding_model: EmbeddingModel::new("test"),
            vector: vec![1.0, 0.0],
            text: text.to_owned(),
            embedded_at: at(0),
        }
    }

    #[test]
    fn bm25_search_finds_indexed_chunks() {
        let mut store = SqliteStore::open_in_memory().unwrap();
        let repository = RepositoryKey::new("repo1");
        store
            .save_todo(
                &repository,
                Todo::new(TodoId::new("t1"), "Retry budget", at(0)),
                None,
            )
            .unwrap();
        store
            .replace_vectors(&repository, &metadata(), &[chunk("Retry budget notes")])
            .unwrap();

        let hits = store
            .search_text(&repository, "retry", 5, None, false)
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].record_id, "t1");
        assert!(hits[0].text.contains("Retry budget"));

        store
            .replace_vectors(&repository, &metadata(), &[])
            .unwrap();
        assert!(
            store
                .search_text(&repository, "retry", 5, None, false)
                .unwrap()
                .is_empty()
        );
    }
}
