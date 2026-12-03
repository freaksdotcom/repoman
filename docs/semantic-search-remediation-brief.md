# Semantic Search Remediation Brief

Last updated: 2026-12-02
Reviewed target: `main` at `160d8d3`
Status: R1 through R8 are implemented. Commits are `a03de59` for R1, `347f42e`
for R2, `e8d9c24` for R3, `e2955e0` for R4, and `8ead680` for the configurable
embedding worker pool.

## Purpose

This brief turns the standalone review of the semantic index, embedding, rerank,
and search paths into an implementation batch. The work is limited to the
confirmed findings below. Do not fold in unrelated cleanup.

Review evidence: `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`,
and `cargo test --workspace` pass with 222 tests. The passing suite does not
cover the failure modes listed here.

## Decisions

All three decisions are resolved.

1. **Embedding identity scope.** The vector table and `vector_meta` are global,
   but search does not validate them and a repository-local rebuild can update
   them for only one repository. Recommendation: keep identity global, require
   any model, dimension, normalization, or chunking change to rebuild every
   repository, and fail search with `state-vector-model-mismatch` when the
   configured query settings differ from `vector_meta`. Per-repository identity
   would require metadata and search filtering per repository.
   Resolved: keep identity global. Implemented in `a03de59`.
2. **Result identity.** The design deduplicates per record. The code deduplicates
   by `(domain, record_id, section_id)` in
   `crates/store-sqlite/src/vector_index.rs`. Recommendation: confirm whether a
   section anchor is a distinct result. If not, change the key to record identity
   and update the design text.
   Resolved: deduplicate per record. A subsection match returns the top-level
   record, not the subsection as a separate result.
3. **Reindex failure semantics.** A failed `reindex --all-repos` must leave the
   previous searchable index intact. Recommendation: finish all provider work
   before touching the current vector rows, then swap the new rows in one
   transaction. Staging tables are acceptable if the row volume makes an
   in-memory collection unwise.
   Resolved: build every repository's chunks and vectors in memory, then replace
   the live vector state in one transaction. Accept the memory and write-lock
   cost for the expected local index scale.

## Required Changes

### R1. Enforce one embedding configuration across the index

Priority: high. Files: `crates/store-sqlite/src/index.rs`,
`crates/store-sqlite/src/vector_index.rs`, `cli/src/vector_cli.rs`.

Status: implemented in `a03de59`. The store exposes
`validate_query_embedding_config`, maps configuration drift to
`state-vector-model-mismatch`, and maps missing index state to
`state-vector-unavailable`.

Original behavior: `reindex --repo X` checked only the vector dimension before
rebuilding one repository, then wrote model, normalization, and dimension to
global `vector_meta`. Search embedded the query with the current config without
reading that metadata. After a setting change, search could compare query
vectors from one model against stored vectors from another.

Required behavior:

- For a rebuild with `all_scope == false`, require an all-repository rebuild when
  any of model, dimension, normalization, or chunk size differs from
  `vector_meta`.
- For search, read `vector_meta` and compare model, dimension, and
  normalization with the configured query embedder before embedding the query.
  Return `state-vector-model-mismatch` on mismatch. Missing metadata or a
  missing vector table should return `state-vector-unavailable`, not silently
  search an empty index.
- Keep the existing refusal for incremental indexing when configuration changed,
  and update it to the same full comparison.

Acceptance: a two-repository index built with model A rejects a model B search
with `state-vector-model-mismatch`. A model B `reindex --repo X` is rejected
unless `--all-repos` is supplied.

### R2. Exclude current terminal and removed records regardless of indexed revision

Priority: medium. Files: `crates/store-sqlite/src/vector_index.rs`.

Status: implemented. Current status and revision resolve by repository and
record ID. Terminal and removed records are excluded by default and included
with `--terminal`.

Original behavior: the status subquery matched the indexed `record_revision`.
After a record became terminal or was removed, the chunk's old revision no
longer matched, status resolved to `None`, and the default filter dropped only
`Some("terminal")`. The stale chunk was returned.

Required behavior:

- Resolve current status by repository and record ID, independent of the indexed
  revision.
- Treat a missing current row as removed. Exclude both removed and terminal
  records unless terminal results are requested.
- Set `stale` when the current revision is absent or differs from the indexed
  revision.

Acceptance: index a record, then complete it. Default search excludes it and
`stale` is still reported correctly. Repeat with removal.

### R3. Recheck revisions inside the vector write transaction

Priority: medium. Files: `crates/store-sqlite/src/index.rs`,
`crates/store-sqlite/src/vector_index.rs`.

Status: implemented. The vector writer resolves current revisions in its
transaction, preserves same-space vectors for skipped chunks, and reports
written and skipped counts separately.

Current behavior: candidates are captured before provider calls and written
afterward without rereading current revisions. An edit during embedding is
committed with the old revision. A removal can be followed by a write that
reintroduces the removed content.

Required behavior:

- Before inserting a chunk, verify that the record still exists and its current
  revision equals `candidate.record_revision`. Perform the check in the same
  transaction as the vector write.
- Skip changed or removed candidates and count them in `IndexSummary::stale`.
  A run with skipped candidates is partial, not a complete index.
- Preserve an existing vector for a skipped key when its model, dimension, and
  normalization match the new metadata. Delete it when the vector space differs.
- Count only chunks actually written in `IndexSummary::embedded` and
  `IndexSummary::reused`.

Acceptance: an embedder that mutates a record during `embed` leaves the previous
vector in place, reports it as stale, and does not overwrite it with the changed
revision. An embedder that removes a record during `embed` does not restore a
new chunk for the removed revision.

### R4. Make all-repository reindex atomic on failure

Priority: medium. Files: `crates/store-sqlite/src/index.rs`,
`crates/store-sqlite/src/vector_index.rs`.

Status: implemented. An all-repository rebuild embeds every selected repository
before one transactional replacement.

Original behavior: `recreate_vector_table` dropped the global table before provider
work starts. If embedding fails on a later repository, earlier repositories may
be rebuilt, later repositories have no vectors, and the previous index is gone.

Required behavior: no destructive change to the live vector table or metadata
until every provider call succeeds. Collect all selected repositories' chunks
and vectors in memory first. Then, in one transaction, replace the live rows and
update `vector_meta`. Preserve same-space stale vectors for skipped chunks when
the configuration is unchanged. On a configuration change, clear every existing
vector row, and recreate `vec_chunks` inside the transaction when the dimension
changes. A provider failure leaves the previous index unchanged, and a
transaction failure rolls back to it.

Acceptance: an embedder that fails on the second repository leaves the prior
search results unchanged. A later successful reindex replaces them. A failed
transaction after table recreation restores the prior table and metadata.

### R5. Reject duplicate embedding indexes

Priority: medium. File: `crates/store-sqlite/src/embedder.rs`.

Status: implemented. The response parser requires an index, rejects duplicate
indexes, and rejects any unfilled slot.

Original behavior: response slots started empty, and provider items were
assigned by index without duplicate detection. A response with the expected
item count but a repeated index left an empty vector that was returned as valid.

Required behavior: track seen indexes and reject a duplicate as
`EmbedError::Response`. Require the `index` field. Reject any unfilled slot
before returning the batch.

Acceptance: a provider response with two items at index 0 is rejected, and no
empty vector reaches storage.

### R6. Reject partial reranker score sets

Priority: low. File: `crates/store-sqlite/src/reranker.rs`.

Status: implemented. Validation requires exactly one score per document.

Original behavior: validation checked bounds and duplicates but not coverage.
The request asks for `top_n = documents.len()`, so a partial response was
malformed. Unscored candidates then sorted behind scored ones and changed the
ranking.

Required behavior: require exactly one score per requested document. Return
`RerankError::Response` when coverage is incomplete.

Acceptance: a reranker response missing one document index is rejected instead
of producing a partially reordered result.

### R7. Replace stale `--all` guidance

Priority: low. Files: `crates/store-sqlite/src/index.rs`,
`cli/src/vector_cli.rs`.

Status: implemented. The remaining conflict message uses `--all-repos`.

Original behavior: the `--repo` conflict message in `cli/src/vector_cli.rs`
said `--all`. R1 replaced the index messages.

Required behavior: every remediation message points to
`repository-state --all-repos reindex`, and the `--repo` conflict message uses
`--all-repos`.

Acceptance: `rg` finds no user-facing `reindex --all` or `--all cannot` text.

### R8. Return one result per record

Priority: medium. Files: `crates/store-sqlite/src/vector_index.rs`,
`cli/src/vector_cli.rs`.

Status: implemented. Hits deduplicate by record and expose no section anchor.

Original behavior: hits deduplicated by `(domain, record_id, section_id)`, so a
record and its matching subsections could appear as separate results.

Required behavior:

- Deduplicate by `(domain, record_id)` and keep the lowest-distance chunk for
  each record.
- Return the top-level record. A subsection match must not surface as a separate
  result or expose a section anchor as the hit identity.
- Keep the top-level record title and use the best matching chunk for distance
  and snippet. `--include-text` returns the matching subsection text.

Acceptance: a query matching two subsection chunks of one record returns one hit
with the record title and the lowest matching distance. A query matching only a
subsection returns the record, not the section.

## Validation

Run from the repository root:

```text
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

Add or update regression tests for each defect:

| Test | Production defect it catches |
| --- | --- |
| `incremental_index_rejects_any_configuration_change` | Index-shape change bypassing a full rebuild |
| `local_rebuild_requires_all_repositories_after_config_change` | Mixed-model index after a one-repository rebuild |
| `query_validation_rejects_a_different_vector_space` | Query embeddings from a different model than the stored index |
| `query_validation_requires_an_initialized_index` | Search against an index that has never been built |
| `query_validation_requires_the_vector_table` | Search when vector metadata exists but the vector table does not |
| `terminal_transition_after_index_is_excluded` | Terminal record leaking through the default filter |
| `removed_transition_after_index_is_excluded` | Removed record leaking through the default filter |
| `stale_revision_preserves_the_previous_vector` | Writer overwrites or deletes a same-space vector when the revision changes |
| `index_skips_chunks_changed_during_embedding` | Index loop writes an embedding for a revision changed during provider latency |
| `failed_all_repo_reindex_preserves_previous_index` | Destructive reindex failure leaving no usable index |
| `all_repo_reindex_clears_config_changed_vectors` | Old-model vectors surviving an all-repository rebuild |
| `all_repo_reindex_recreates_table_for_dimension_change` | Dimension change failing to recreate the vector table |
| `failed_atomic_write_rolls_back_table_recreation` | Transaction failure leaving a half-recreated vector table |
| `decode_embeddings_rejects_duplicate_indexes` | Empty vector accepted from a duplicate provider index |
| `decode_embeddings_rejects_missing_vectors` | Missing vector accepted from a short provider response |
| `embedding_response_requires_index` | Provider index silently defaulted to zero |
| `rejects_partial_score_sets` | Ranking change from incomplete reranker output |
| `subsection_matches_return_one_record` | Duplicate hits for one record and subsection-first results |

Each new test must fail against the unfixed code before the fix. Do not add
tests that only assert a success path already covered by the suite.

## Out Of Scope

- An interprocess index lock. Concurrent `index` and `reindex` runs can still
  interleave table replacement and metadata updates. Record it as follow-up work.
- Post-KNN candidate underfill. Terminal chunks consume the candidate window, so
  a request can return fewer than `--limit` eligible results.
- Reranker request size limits. Maximum settings can produce a request near 8
  MiB with no validation.
- Per-chunk provider failure handling. `IndexSummary::failed` remains unused
  because a provider failure aborts the run. Either implement retry accounting as
  a separate change or document the field as reserved.
- The missing `state-embedding-unavailable` mapping for CLI search failures.
  Search calls the embedder directly and surfaces anyhow text instead of the
  documented stable code.

## Sequencing

1. Resolve the three decisions and update the design document if behavior
   changes.
2. Done in `a03de59`: R1 and its mismatch tests define the configuration
   contract the rest of the batch depends on.
3. Done: R2 in `347f42e` and R3 in `e8d9c24`. Both change how current revisions
   drive search and writes.
4. Done: R4 uses the in-memory build and single-transaction replacement, with
   failure and rollback tests.
5. Done: R5 through R7 harden the provider boundaries and CLI wording.
6. Done: R8 deduplicates by record, with the best matching chunk supplying
   `--include-text`.
7. Run the full validation block and reread the complete diff for unrelated
   edits.

## Documentation

Update these design sections if the decisions change behavior:

- `docs/repository-state-greenfield-design.md:502`: embedding error codes.
- `docs/repository-state-greenfield-design.md:521`: revision recheck before
  commit.
- `docs/repository-state-greenfield-design.md:560`: result deduplication.
- `docs/repository-state-greenfield-design.md:569`: default terminal exclusion.

No external systems need updates for this batch.
