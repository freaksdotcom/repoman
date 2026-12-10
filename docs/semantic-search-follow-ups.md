# Semantic Search Follow-Up Work

Last updated: 2026-12-02
Source: semantic search review of `main` at `160d8d3`

The R1 through R8 remediation batch is complete, and the interprocess index lock
has since been implemented. The remaining items were confirmed during the same
review but deliberately left outside that batch.

## 1. Post-KNN candidate underfill

Location: `SqliteStore::search_vectors`

The KNN query fetches a bounded candidate window, then filters terminal and
removed records, deduplicates by record, and truncates to `--limit`. When many
candidate chunks are ineligible or collapse into few records, search can return
fewer than `--limit` results even though eligible records exist.

R8 record-level deduplication can make this more visible because multiple
subsections of one record now occupy candidate slots but produce one result.

Follow-up: expand `k` iteratively until enough eligible records are found or the
index is exhausted, or keep ineligible chunks out of the searchable index.

## 2. Reranker request size limits

Location: `HttpReranker::rerank`,
`crates/store-sqlite/src/reranker.rs`

The request contains up to `reranker.candidates` documents of up to
`max_document_bytes` each. At the current limits of 4096 candidates and 2048
bytes per document, the payload can reach roughly 8 MiB before JSON overhead,
provider limits, and retries.

Follow-up: validate or cap the estimated request size before sending, and return
a structured error when the configured limits exceed the provider contract.

## 3. Per-chunk provider failure handling

Location: `IndexSummary::failed` in `crates/store/src/vector.rs`,
`SqliteStore::index_repositories`

A provider failure aborts the run before the affected repository write. The
`failed` field remains unused because there is no per-chunk retry or failure
accounting.

Follow-up: either implement per-chunk failure accounting and reporting, or
document the field as reserved and remove it from user-facing summaries.

## 4. Stable code for CLI query embedding failures

Location: `cli/src/vector_cli.rs`

Indexing failures pass through `SqliteStoreError` and map to stable state codes.
Plain search embeds the query directly with `embedder.embed` and converts the
error through `anyhow`, so callers see text such as `embedding request failed`
instead of `state-embedding-unavailable`.

Follow-up: map query embedding failures to
`StateErrorCode::StateEmbeddingUnavailable` and test the serialized error
boundary.
