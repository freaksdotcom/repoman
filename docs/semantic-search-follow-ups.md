# Semantic Search Follow-Up Work

Last updated: 2026-12-02
Source: semantic search review of `main` at `160d8d3`

The R1 through R8 remediation batch is complete. The items below were confirmed
during the same review but deliberately left outside that batch.

## 1. Interprocess index lock

Location: `crates/store-sqlite/src/index.rs`,
`crates/store-sqlite/src/vector_index.rs`

Concurrent `index` and `reindex` commands have no interprocess lock. Provider
work happens outside the write transaction, so two processes can build and then
serialize their writes. The last writer wins, and the earlier process wastes its
provider work. Incremental per-repository writes can also interleave.

The all-repository transaction introduced for R4 makes each final swap atomic,
but it does not prevent concurrent runs from starting.

Follow-up: acquire an exclusive index lock for the full provider and write
phase, or fail fast when another index run is active. Add a concurrent-process
regression test.

## 2. Post-KNN candidate underfill

Location: `SqliteStore::search_vectors`

The KNN query fetches a bounded candidate window, then filters terminal and
removed records, deduplicates by record, and truncates to `--limit`. When many
candidate chunks are ineligible or collapse into few records, search can return
fewer than `--limit` results even though eligible records exist.

R8 record-level deduplication can make this more visible because multiple
subsections of one record now occupy candidate slots but produce one result.

Follow-up: expand `k` iteratively until enough eligible records are found or the
index is exhausted, or keep ineligible chunks out of the searchable index.

## 3. Reranker request size limits

Location: `HttpReranker::rerank`,
`crates/store-sqlite/src/reranker.rs`

The request contains up to `reranker.candidates` documents of up to
`max_document_bytes` each. At the current limits of 4096 candidates and 2048
bytes per document, the payload can reach roughly 8 MiB before JSON overhead,
provider limits, and retries.

Follow-up: validate or cap the estimated request size before sending, and return
a structured error when the configured limits exceed the provider contract.

## 4. Per-chunk provider failure handling

Location: `IndexSummary::failed` in `crates/store/src/vector.rs`,
`SqliteStore::index_repositories`

A provider failure aborts the run before the affected repository write. The
`failed` field remains unused because there is no per-chunk retry or failure
accounting.

Follow-up: either implement per-chunk failure accounting and reporting, or
document the field as reserved and remove it from user-facing summaries.

## 5. Stable code for CLI query embedding failures

Location: `cli/src/vector_cli.rs`

Indexing failures pass through `SqliteStoreError` and map to stable state codes.
Plain search embeds the query directly with `embedder.embed` and converts the
error through `anyhow`, so callers see text such as `embedding request failed`
instead of `state-embedding-unavailable`.

Follow-up: map query embedding failures to
`StateErrorCode::StateEmbeddingUnavailable` and test the serialized error
boundary.
