# Greenfield Repository State Design

Last updated: 2026-11-23

## Summary

Build repository state as a local SQLite application for todos, context topics,
plans, links, bootstrap snapshots, validation, and semantic search. Every record
is stored as a sequence of full snapshots. Each edit appends a snapshot with the
next per-record revision, and current reads select the highest revision.
Deletions append tombstone snapshots. A global change index provides ordering and
change feeds. FTS5 BM25 and sqlite-vec indexes provide hybrid discovery over
indexed text.

The implementation is a single Rust binary. It owns its SQLite schema,
validation, and CLI. It does not use MemPalace or an external event
log. State stays local. Semantic indexing may call a configured embedding
endpoint, but no repository-state server or remote database is required.

## Language Choice

Rust is the implementation language. This is a primary implementation, not
automation glue, and the repository requires Rust for primary implementations. A
single binary with bundled SQLite removes Python runtime and virtualenv drift,
makes status and ID types explicit, and gives predictable startup and concurrency
behavior for a CLI invoked many times per session.

Python was considered for faster iteration and existing tooling, but rejected.
The persistence layer is a long-lived state boundary with concurrent writers,
and the Python runtime and dependency surface are a recurring source of
environment drift. The data model and JSON contract remain language-neutral if
this decision is revisited.

## Goals

- Durable repository-scoped state across sessions and agents on one host.
- A full snapshot for every record revision, so every edit is recoverable.
- Current reads that select the highest revision per record.
- Tombstones that preserve content for deletion and restore.
- Atomic updates across related records.
- Stable IDs and per-record revisions for handoffs.
- Idempotent retries for mutations through caller-supplied request IDs.
- Exact reads, filtered lists, and bounded bootstrap responses.
- Semantic search over current records through sqlite-vec.
- Safe concurrent access from multiple local processes.

## Non-Goals

- Multi-host state sharing or replication.
- Replay of a global event stream.
- Cross-host vector index synchronization.
- General-purpose application data storage. The free-form record is a bounded
  escape hatch for repository state, not a general application store.
- Secrets, credentials, logs, or transient progress notes.
- Replacing source files, documentation, issues, or pull requests.
- Modifying repositories or external systems.
- Windows support in v1.
- Application-level database encryption in v1.

## Architecture

- One SQLite database at
  `${XDG_STATE_HOME:-$HOME/.local/state}/repository-state/state.sqlite3`.
- One Rust binary named `repository-state`.
- WAL journal mode, foreign keys enabled, and a five-second busy timeout.
- One transaction per command. Writes use `BEGIN IMMEDIATE`; reads use a
  deferred transaction or a query-only connection.
- Snapshot tables are append-only. The only exception is explicit history
  pruning, which removes old revisions under a retention policy.
- Current-state views select the highest revision per record.
- A global `changes` table orders mutations across records and supplies the
  `--changed-since` feed.
- `sqlite-vec` supplies the vector table and KNN search. Embeddings are generated
  outside state write transactions and stored alongside a chunk mapping table.
- FTS5 supplies BM25 text ranking over the same chunk rows.
- The semantic index is derived data. Current snapshots remain the source of
  truth. Stale embeddings are returned with `stale: true` until the next index
  run replaces or removes them.
- Repository identity uses an integer `repository_id`. A repository can change
  its text key when an origin appears without rewriting child rows.

## Repository Identity

- A repository with an origin uses a 24-character hexadecimal digest of the
  canonical origin URL.
- Canonicalization lowercases the host, removes credentials, removes default
  ports, strips a trailing `.git`, and maps SSH and HTTPS remotes to the same
  host and path form.
- A repository without an origin uses a digest of its resolved absolute root
  path.
- `repository_roots` records every root or worktree seen for a repository.
- When a local-path repository gains an origin, adoption updates
  `repositories.repository_key` and `origin_url` in one transaction.
- Adoption fails with `repository-adoption-conflict` only when both keys have a
  live snapshot for the same `(domain, record_id)`. Tombstone-only overlap is
  not a conflict.
- When the origin key already exists and the path key has no live records,
  adoption sets `repositories.superseded_by` on the path key, copies its
  `repository_roots` to the origin, and leaves the historical tombstones in
  place. Reads resolve a superseded key to the origin.
- Child rows keep the same `repository_id`, so adoption never rewrites domain
  tables.

## Size Limits

- Titles are limited to 200 characters.
- Todo descriptions are limited to 16 KiB.
- A context topic is limited to 100 total sections across the tree and 1 MiB of
  total section description text, with each section description limited to
  256 KiB.
- A plan description is limited to 4 KiB, with at most 100 steps. A step
  description is limited to 16 KiB.
- A record may carry at most 32 tags.
- A record may carry at most 256 links.
- A single embedding chunk is limited to 4 KiB of UTF-8 text. Longer sections
  are split at paragraph boundaries.
- Limits apply to the complete record being written, not to the delta.
- A write that exceeds a limit fails with `state-limit-exceeded` and names the
  field and limit in structured details.

## Data Model

```sql
PRAGMA journal_mode = WAL;
PRAGMA foreign_keys = ON;
PRAGMA busy_timeout = 5000;

CREATE TABLE repositories (
    repository_id INTEGER PRIMARY KEY,
    repository_key TEXT NOT NULL UNIQUE,
    origin_url TEXT,
    superseded_by INTEGER REFERENCES repositories(repository_id),
    created_at TEXT NOT NULL
);

CREATE UNIQUE INDEX repositories_origin_idx
    ON repositories(origin_url)
    WHERE origin_url IS NOT NULL;

CREATE TABLE repository_roots (
    repository_id INTEGER NOT NULL REFERENCES repositories(repository_id) ON DELETE CASCADE,
    root_path TEXT NOT NULL,
    last_seen_at TEXT NOT NULL,
    PRIMARY KEY (repository_id, root_path)
);

CREATE TABLE changes (
    change_id INTEGER PRIMARY KEY AUTOINCREMENT,
    repository_id INTEGER NOT NULL REFERENCES repositories(repository_id),
    domain TEXT NOT NULL CHECK (domain IN ('todo', 'context', 'plan', 'link')),
    record_id TEXT NOT NULL,
    record_revision INTEGER NOT NULL,
    action TEXT NOT NULL,
    occurred_at TEXT NOT NULL
);

Change actions use the `ChangeAction` domain enum. Known actions serialize as
their snake_case names; imported actions that do not map keep their original
text in `Legacy`.

CREATE TABLE requests (
    repository_id INTEGER NOT NULL REFERENCES repositories(repository_id),
    request_id TEXT NOT NULL,
    request_sha256 TEXT NOT NULL,
    change_id INTEGER NOT NULL REFERENCES changes(change_id),
    result_json TEXT NOT NULL,
    created_at TEXT NOT NULL,
    PRIMARY KEY (repository_id, request_id)
);

CREATE TABLE todo_snapshots (
    repository_id INTEGER NOT NULL REFERENCES repositories(repository_id),
    todo_id TEXT NOT NULL,
    revision INTEGER NOT NULL,
    title TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL CHECK (status IN ('draft', 'open', 'active', 'blocked', 'terminal')),
    owner TEXT,
    sort_order INTEGER NOT NULL DEFAULT 0,
    verification TEXT,
    blocking_reason TEXT,
    review_after TEXT,
    blocked_by_domain TEXT,
    blocked_by_id TEXT,
    tags_json TEXT NOT NULL DEFAULT '[]',
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    started_at TEXT,
    terminal_at TEXT,
    terminal_reason TEXT,
    PRIMARY KEY (repository_id, todo_id, revision),
    CHECK (revision > 0),
    CHECK ((status = 'terminal') = (terminal_at IS NOT NULL)),
    CHECK ((status = 'terminal') = (terminal_reason IS NOT NULL)),
    CHECK (terminal_reason IS NULL OR terminal_reason IN (
        'completed', 'cancelled', 'removed', 'skipped'
    )),
    CHECK ((blocked_by_domain IS NULL) = (blocked_by_id IS NULL)),
    CHECK (blocking_reason IS NULL OR status = 'blocked'),
    CHECK (review_after IS NULL OR status = 'blocked'),
    CHECK (blocked_by_domain IS NULL OR status = 'blocked'),
    CHECK (status <> 'terminal' OR terminal_reason <> 'completed' OR verification IS NOT NULL)
);

CREATE TABLE context_topic_snapshots (
    repository_id INTEGER NOT NULL REFERENCES repositories(repository_id),
    topic_id TEXT NOT NULL,
    revision INTEGER NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('draft', 'open', 'active', 'blocked', 'terminal')),
    title TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    last_verified_at TEXT,
    sections_json TEXT NOT NULL DEFAULT '[]',
    tags_json TEXT NOT NULL DEFAULT '[]',
    blocking_reason TEXT,
    review_after TEXT,
    blocked_by_domain TEXT,
    blocked_by_id TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    started_at TEXT,
    terminal_at TEXT,
    terminal_reason TEXT,
    PRIMARY KEY (repository_id, topic_id, revision),
    CHECK (revision > 0),
    CHECK ((status = 'terminal') = (terminal_at IS NOT NULL)),
    CHECK ((status = 'terminal') = (terminal_reason IS NOT NULL)),
    CHECK (terminal_reason IS NULL OR terminal_reason IN (
        'completed', 'cancelled', 'removed', 'skipped'
    )),
    CHECK ((blocked_by_domain IS NULL) = (blocked_by_id IS NULL)),
    CHECK (blocking_reason IS NULL OR status = 'blocked'),
    CHECK (review_after IS NULL OR status = 'blocked'),
    CHECK (blocked_by_domain IS NULL OR status = 'blocked')
);

CREATE TABLE plan_snapshots (
    repository_id INTEGER NOT NULL REFERENCES repositories(repository_id),
    plan_id TEXT NOT NULL,
    revision INTEGER NOT NULL,
    title TEXT NOT NULL,
    description TEXT NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('draft', 'open', 'active', 'blocked', 'terminal')),
    mode TEXT NOT NULL DEFAULT 'explicit' CHECK (mode IN ('explicit', 'dynamic')),
    owner TEXT,
    steps_json TEXT NOT NULL DEFAULT '[]',
    tags_json TEXT NOT NULL DEFAULT '[]',
    blocking_reason TEXT,
    review_after TEXT,
    blocked_by_domain TEXT,
    blocked_by_id TEXT,
    cancellation_reason TEXT,
    verification TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    started_at TEXT,
    terminal_at TEXT,
    terminal_reason TEXT,
    PRIMARY KEY (repository_id, plan_id, revision),
    CHECK (revision > 0),
    CHECK (status <> 'active' OR started_at IS NOT NULL),
    CHECK ((status = 'terminal') = (terminal_at IS NOT NULL)),
    CHECK ((status = 'terminal') = (terminal_reason IS NOT NULL)),
    CHECK (terminal_reason IS NULL OR terminal_reason IN (
        'completed', 'cancelled', 'removed', 'skipped'
    )),
    CHECK ((blocked_by_domain IS NULL) = (blocked_by_id IS NULL)),
    CHECK (blocking_reason IS NULL OR status = 'blocked'),
    CHECK (review_after IS NULL OR status = 'blocked'),
    CHECK (blocked_by_domain IS NULL OR status = 'blocked')
);

CREATE TABLE link_snapshots (
    repository_id INTEGER NOT NULL REFERENCES repositories(repository_id),
    link_id TEXT NOT NULL,
    revision INTEGER NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('draft', 'open', 'active', 'blocked', 'terminal')),
    blocking_reason TEXT,
    review_after TEXT,
    blocked_by_domain TEXT,
    blocked_by_id TEXT,
    source_domain TEXT NOT NULL CHECK (source_domain IN ('todo', 'context', 'plan')),
    source_id TEXT NOT NULL,
    target_domain TEXT NOT NULL CHECK (target_domain IN ('todo', 'context', 'plan')),
    target_id TEXT NOT NULL,
    link_type TEXT NOT NULL CHECK (link_type IN (
        'tracks', 'informed_by', 'references', 'supersedes'
    )),
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    started_at TEXT,
    terminal_at TEXT,
    terminal_reason TEXT,
    PRIMARY KEY (repository_id, link_id, revision),
    CHECK (revision > 0),
    CHECK ((status = 'terminal') = (terminal_at IS NOT NULL)),
    CHECK ((status = 'terminal') = (terminal_reason IS NOT NULL)),
    CHECK (terminal_reason IS NULL OR terminal_reason IN (
        'completed', 'cancelled', 'removed', 'skipped'
    )),
    CHECK ((blocked_by_domain IS NULL) = (blocked_by_id IS NULL)),
    CHECK (blocking_reason IS NULL OR status = 'blocked'),
    CHECK (review_after IS NULL OR status = 'blocked'),
    CHECK (blocked_by_domain IS NULL OR status = 'blocked')
);

CREATE TABLE vector_meta (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

CREATE TABLE embedding_chunks (
    rowid INTEGER PRIMARY KEY AUTOINCREMENT,
    repository_id INTEGER NOT NULL REFERENCES repositories(repository_id),
    domain TEXT NOT NULL CHECK (domain IN ('todo', 'context', 'plan')),
    record_id TEXT NOT NULL,
    section_id TEXT NOT NULL DEFAULT '',
    chunk_index INTEGER NOT NULL,
    record_revision INTEGER NOT NULL,
    content_sha256 TEXT NOT NULL,
    embedding_model TEXT NOT NULL,
    text TEXT NOT NULL,
    embedded_at TEXT NOT NULL,
    UNIQUE (repository_id, domain, record_id, section_id, chunk_index)
);

CREATE VIRTUAL TABLE vec_chunks USING vec0(
    embedding float[384],
    repository_id INTEGER partition key,
    domain TEXT,
    record_id TEXT
);

CREATE INDEX changes_repository_idx
    ON changes(repository_id, change_id);
CREATE UNIQUE INDEX changes_record_revision_uq
    ON changes(repository_id, domain, record_id, record_revision);
CREATE INDEX todo_snapshots_current_idx
    ON todo_snapshots(repository_id, todo_id, revision DESC);
CREATE INDEX todo_snapshots_status_idx
    ON todo_snapshots(repository_id, status, revision DESC);
CREATE INDEX context_topic_snapshots_current_idx
    ON context_topic_snapshots(repository_id, topic_id, revision DESC);
CREATE INDEX plan_snapshots_current_idx
    ON plan_snapshots(repository_id, plan_id, revision DESC);
CREATE INDEX plan_snapshots_status_idx
    ON plan_snapshots(repository_id, status, revision DESC);
CREATE INDEX link_snapshots_current_idx
    ON link_snapshots(repository_id, link_id, revision DESC);
CREATE INDEX link_snapshots_source_idx
    ON link_snapshots(repository_id, source_domain, source_id, revision DESC);
CREATE INDEX link_snapshots_target_idx
    ON link_snapshots(repository_id, target_domain, target_id, revision DESC);
CREATE INDEX embedding_chunks_record_idx
    ON embedding_chunks(repository_id, domain, record_id, record_revision);
```

The vector dimension is configured, not fixed at 384. The schema sketch uses 384
as an example. `vector_meta` records `embedding_model`, `vector_dim`,
`normalize`, `chunk_max_bytes`, and `index_generation`. The first `index` or
`reindex` creates `vec_chunks` when an embedding provider and dimension are
configured. Both commands fail with `state-embedding-unconfigured` when those
settings are absent.

`embedding_chunks.rowid` is the rowid used in `vec_chunks`. sqlite-vec does not
support `INSERT OR REPLACE`, so replacing an embedding deletes the old vector
row and inserts a new one. Vectors are little-endian `f32` blobs. They are
L2-normalized before storage when `normalize` is enabled. KNN uses L2 distance,
which is equivalent to cosine similarity for unit vectors.

Nested collections are stored as JSON in the owning snapshot:

- `todo_snapshots.tags_json` is an array of tag strings.
- `context_topic_snapshots.sections_json` is an array of objects with `id`,
  `heading`, `description`, and nested `children`.
- `plan_snapshots.steps_json` is an array of objects with `id`, `title`,
  `description`, `status`, `verification`, `created_at`, `updated_at`,
  and `started_at`. A terminal `status` contains `{ at, reason }`.
- `plan_snapshots.tags_json` is an array of tag strings.

`sections_json` is the canonical ordered section tree for a context topic.
Section descriptions are rich text and are not parsed to recover the structure.

Plan steps are a distinct Rust type, not untyped JSON. `PlanStep` and the shared
`Status` type define the fields, allowed values, ordering, and transition rules.
The typed value is serialized into `steps_json` inside the plan snapshot. Steps
are not a separate table or independently versioned entity in v1.

Keeping steps inside the plan snapshot makes the plan and its steps one
aggregate. A step command rewrites the complete plan snapshot in one
transaction, so plan history, restore, and concurrency control stay simple.
Separate step storage is deferred until steps need independent concurrency,
their own history or links, or cross-plan queries.

Exact section and step reads deserialize the owning snapshot. If tag filtering or
reverse link queries become slow, add derived index tables rebuilt from current
snapshots. The snapshots remain the source of truth.

## Snapshot and Tombstone Semantics

- Every record starts at revision 1.
- An edit reads the current highest revision, appends a new snapshot at
  `revision + 1`, and appends one `changes` row.
- No command updates a snapshot row in place.
- Current views select the highest revision for each record.
- A deletion appends a snapshot with the full content retained. Every record
  type enters `Status::Terminal` with reason `removed` and stores the deletion
  time in the terminal state.
- A restore reads the most recent live snapshot, reapplies the prior live
  status, and removes the terminal state. It appends the result at the next
  revision.
- Removed IDs are never reused. Restore the existing record instead.
- Queries exclude tombstones by default. `--include-deleted` includes them.
- `--expected-revision` on an edit fails with `state-stale-revision` when the
  supplied revision is not current.

Current views use a correlated `MAX(revision)` subquery. The index on
`(repository_id, record_id, revision DESC)` keeps the lookup bounded.

```sql
CREATE VIEW current_todos AS
SELECT s.*
FROM todo_snapshots s
WHERE s.revision = (
    SELECT MAX(s2.revision)
    FROM todo_snapshots s2
    WHERE s2.repository_id = s.repository_id
      AND s2.todo_id = s.todo_id
);
```

The same pattern defines `current_context_topics`, `current_plans`, and
`current_links`. A query that wants live records filters `status <> 'terminal'`
for every record type.

## Semantic Search

The semantic index is derived data. It never changes current state and never
replaces exact reads.

Indexed text:

- Todos: one chunk per todo containing the title and description.
- Context: one chunk per section, traversing nested children, containing the
  topic title, heading, and description.
  Sections longer than 4 KiB are split at paragraph boundaries.
- Plans: one chunk for the title and description, plus one chunk per step
  containing the plan title and step title.

`section_id` is the context section ID or plan step ID. It is empty for
record-level chunks. `chunk_index` orders split pieces of one section.

### Embedding provider

- The SQLite store crate defines an `Embedder` boundary with an
  OpenAI-compatible HTTP implementation for v1 and a deterministic fake
  implementation for tests.
- Global settings come from `$XDG_CONFIG_HOME/repository-state/config.toml` or
  `$HOME/.config/repository-state/config.toml`. `REPOSITORY_STATE_CONFIG`
  overrides the path.
- Configuration uses this shape:

```toml
[search]
include_terminal = false

[embedding]
endpoint = "https://embeddings.example/v1"
model = "text-embedding-3-small"
dimension = 1536
normalize = true
chunk_max_bytes = 4096
batch_size = 32
threads = 4

[reranker]
endpoint = "https://reranker.example/v1/rerank"
model = "qwen3-rerank"
candidates = 50
max_document_bytes = 2048
```

- `dimension` is sent to the provider as the OpenAI-compatible `dimensions`
  request field and is also used as the `vec0` table width. The provider must
  return at least that width. A wider vector, such as a Qwen MRL model ignoring
  `dimensions`, is truncated to the configured prefix and re-normalized with a
  warning. A narrower vector is an error.
- `batch_size` sets the maximum texts in one embedding request. `threads`
  bounds concurrent embedding requests during indexing. Both default to 32 and
  4. `batch_size` must be greater than zero and `threads` must be between 1 and
  32. Both are execution policy rather than vector-space identity, so changing
  them does not require a reindex.
- `REPOSITORY_STATE_EMBEDDING_API_KEY` supplies the API key and is never stored
  in the config file or database.
- `REPOSITORY_STATE_RERANKER_API_KEY` supplies the optional reranker API key.
  The `[reranker]` section is optional. When present, search fetches
  `candidates` vector results when `--rerank` is passed, reranks their full
  chunk text, and then applies the requested result limit.
- The reranker endpoint is used as configured when it ends in `/rerank` or
  `/reranks`; otherwise `/rerank` is appended.
- `max_document_bytes` caps each document before it is sent to the reranker.
  Reducing this value and `candidates` lowers reranking latency when full
  chunks are larger than the reranker needs.
- `[search].include_terminal` sets the default terminal-state search behavior.
  `search --terminal` enables it for one run, and `search --noterminal`
  disables it when the config enables it.
- `diag` reports the config path, whether it exists, load errors, and the
  resolved embedding settings with the API key omitted.
- There is no default endpoint, model, or dimension. All three must be
  configured before vector commands run.
- With no provider or dimension configured, `index` and `reindex` fail with
  `state-embedding-unconfigured`; `search` falls back to BM25. State writes
  still work.
- Embedding provider failures return `state-embedding-unavailable` and never
  roll back a state mutation, because indexing is separate from state writes.
- An embedding response must contain exactly one vector for each input with a
  unique index. Duplicate, missing, or out-of-range indexes are rejected before
  storage.
- Reranker failures return `state-reranker-unavailable`. They do not alter the
  vector index.
- The provider receives record text. Do not configure a provider that cannot
  receive the repository's context. API keys stay in the environment and are
  never stored in the database.

### Index lifecycle

- `SqliteStore::index_repositories` owns chunk generation, hash reuse, provider
  batching, and vector replacement. The CLI resolves repository scope and
  supplies the progress writer.
- A state mutation never calls the embedding provider.
- `index` compares current snapshots and derived chunks with
  `embedding_chunks`, then embeds missing or stale chunks.
- One embedding model, dimension, normalization, and chunk size apply to every
  repository. A per-repository `reindex` is rejected with
  `state-vector-model-mismatch` when any of those settings differs from
  `vector_meta`; only `reindex --all-repos` may change them. `search` returns
  the same code before embedding the query when model, dimension, or
  normalization differs, and `state-vector-unavailable` when the index is not
  initialized.
- If a record revision changes but a chunk's text hash is unchanged, update its
  `record_revision` without re-embedding. Removed chunks and tombstones delete
  their mapping rows and vector rows on the next index run.
- Embedding calls run outside database write transactions. After embedding, the
  writer re-reads the record revision in the write transaction. If the revision
  changed, the new embedding is discarded and the chunk remains pending for the
  next run. An existing vector for that chunk is retained when it uses the same
  model, dimension, and normalization, so search reports it as stale until the
  next index run.
- Transient provider failures retry with bounded backoff. A failed batch leaves
  its chunks unindexed, preserves any prior vectors for those chunks, and the
  run continues with other batches and repositories. The command exits
  `state-embedding-unavailable` with the failed chunk count after accounting for
  every batch. An all-repository reindex aborts before any live change if any
  batch fails.
- `reindex` embeds every current chunk. A repository-scoped reindex writes
  successful chunks and preserves previous vectors for failed or stale chunks.
- `reindex --all-repos` builds every selected repository's chunks and vectors in
  memory, then replaces the live vector state in one transaction. A
  configuration-changing reindex clears every existing vector row, and a
  dimension change recreates the `vec0` table inside the same transaction.
  Provider or transaction failure leaves the previous index intact.
- The final swap holds the write lock. SQLite readers continue on the previous
  snapshot until the transaction commits.
- `search --refresh` runs an incremental `index` before querying. Plain `search`
  uses the existing index and marks stale hits in its results. `vector status`
  reports the number of stale chunks.
- Search joins `embedding_chunks` to the current views by repository and record
  ID. A chunk is stale when its record has no current snapshot or the current
  revision differs from `record_revision`. Terminal and removed records are
  excluded by default and included with `--terminal`.

### Full-text index

- `chunk_fts` is an FTS5 table over `embedding_chunks.text`, keyed by the same
  rowid as the embedding chunk and vector row.
- Triggers on `embedding_chunks` insert and delete keep the FTS rows synchronized
  with the vector chunk set.
- Opening the store backfills `chunk_fts` from `embedding_chunks` when their row
  counts differ, covering databases created before FTS5 was added.
- `index` and `reindex` therefore maintain both derived indexes through the same
  chunk rows. State writes do not touch either index.
- BM25 searches apply the same current-status, terminal, revision, and per-record
  deduplication rules as vector searches.

### Search behavior

`search QUERY [--domain todo|context|plan] [--repo PATH|--all-repos] [--limit N]
[--refresh] [--rerank] [--include-text] [--terminal|--noterminal] [--json]`
runs two retrievals over the indexed chunks.

FTS5 BM25 runs over `chunk_fts` with the query represented as quoted terms joined
by `OR`. The query over-fetches up to `min(4096, max(N * 8, 64))` chunks, or
`min(4096, max(N * 4, 64))` when terminal results are included, then applies
current-status filtering and per-record deduplication.

When embedding configuration is present and the vector index is compatible, the
query is also embedded and sqlite-vec runs:

```sql
-- Generated with only the requested filters present. The pinned sqlite-vec
-- version determines whether KNN uses k = ? or ORDER BY distance LIMIT ?.
SELECT rowid, distance
FROM vec_chunks
WHERE embedding MATCH ?
  AND k = ?
  AND repository_id = ?
  AND domain = ?
ORDER BY distance;
```

The KNN scan pre-filters by repository and domain. Freshness and terminal
eligibility are checked after the scan by joining to the current views, because
`record_revision` metadata is not updated on state edits. The query over-fetches
`min(4096, max(N * 8, 64))` candidates, or `min(4096, max(N * 4, 64))` when
terminal results are included. It deduplicates by record keeping the best
distance.

Both ranked lists are merged with reciprocal rank fusion:

```text
rrf(record) = sum(1 / (60 + rank) for each source listing the record)
```

Source weights are equal. The fused list is ordered by `rrf` descending, then by
vector distance when present, then by record identity. The best-ranked source
for a record supplies its title, snippet, revision, and `--include-text` content.
If embedding configuration or the vector index is absent, search returns the
BM25 list alone. A model/index mismatch still fails with
`state-vector-model-mismatch`; a missing vector index falls back to BM25.

Results return the repository ID and key, domain, record ID, revision, `rrf`
score, optional vector distance, title, a text snippet, a `stale` flag, and the
full matched chunk text when `--include-text` is passed. The best matching
subsection supplies the snippet and full text, but the result identity is the
record and no section anchor is exposed. Stale chunks are returned flagged
rather than silently omitted, so an edited record still appears until `index` or
`search --refresh` runs. `N` is capped at sqlite-vec's 4096 KNN limit.
Records in terminal states are excluded by default. `--terminal` also
returns completed, cancelled, and removed records that remain indexed.
Human-readable results prefix the repository ID when `--all-repos` is used and
display the canonical `KIND:REPOSITORY_KEY:ID` reference. JSON results include
`record_ref`.

Search results are a discovery aid. A caller reads the exact record and revision
through the normal domain commands before acting on it.

When `--rerank` is passed, `[reranker]` must be configured. The fused list is
truncated to `candidates` records, the reranker scores each record's chosen
chunk text against the query, and results are ordered by `relevance_score`
descending before the `--limit` truncation. Without `--rerank`, results remain
ordered by `rrf`. The reranker must return exactly one score per submitted
document; partial score sets are rejected.

### sqlite-vec integration

- The binary registers `sqlite3_vec_init` once through
  `sqlite3_auto_extension` before opening store connections.
- `vec_chunks` is a `vec0` table created with the configured dimension and
  `repository_id` as a partition key. It stores `domain` and `record_id` as
  auxiliary columns.
- `embedding_chunks.rowid` is the rowid used in `vec_chunks`. The raw vector is
  also retained in `embedding_chunks.vector_blob` for reuse when the text hash
  is unchanged.
- `vector_meta` records `embedding_model`, `vector_dim`, `normalize`,
  `chunk_max_bytes`, and `index_generation`.
- A model or dimension change requires `reindex`. A dimension change requires
  `reindex --all-repos` because the `vec0` table shape is global.
- `vector_meta` and `vec_chunks` are global across repositories.
  `embedding_chunks` is partitioned by `repository_id`.

## Common Metadata

Todos, context topics, plans, plan steps, links, and free-form records share one
metadata value:

- `id`, mapped to the domain-specific key column in storage
- `revision`, the snapshot revision; plan steps carry their plan's revision
- `title`
- `status`, which is either a live status or `Terminal { at, reason }`
- `created_at`, `updated_at`, and `started_at`

`RecordInfo` exposes `id`, `title`, and `status`; `RecordTimestamps` exposes the
three timestamp fields plus `terminal_at()`. `title()` returns `Cow<'_, str>`.

`RecordLifecycle` is implemented for every `RecordInfo` type and exposes
`is_live`, `is_terminal`, `is_removed`, `is_completed`, and `is_cancelled`.

`RecordRevision` exposes the snapshot revision for versioned records.
`RecordMeta` implements it, and plan steps carry their plan's revision in
metadata but do not implement the trait.

`RecordMeta` fields are private, and record types keep their `meta` fields
private. Reads use the accessor traits and `meta()`. Lifecycle changes use
record mutators such as `set_revision`, `set_status`, `touch`, `set_started_at`,
and `mark_completed`. Title mutation is crate-private, so a derived title cannot
be overwritten through `RecordMeta`. `Link` endpoint setters are the only way to
change the derived link title. Store hydration rebuilds stored metadata through
`RecordMeta::from_parts`.

`RecordTags` exposes tags for todos, context topics, plans, and free-form
records as a `Tags` newtype over `BTreeSet<String>`, so tags are unique and
ordered. Records expose `add_tag` and `remove_tag`, and `set_tags` replaces the
whole set. `Tags::add` normalizes tags to lowercase, replaces whitespace and
underscores with hyphens, and rejects invalid values. `TryFrom<Vec<String>>` and
`TryFrom<BTreeSet<String>>` apply the same normalization. Plan steps and links
do not carry tags and do not implement it.

`RecordOwner` exposes the assigned owner for todos, plans, and free-form records.
Plan steps, links, and context topics do not carry an owner and do not implement
it.

`Status::Blocked` carries `BlockedState`, which combines an optional
`BlockReason` with an optional review time. `BlockReason` is either free-form
text or a `RecordRef` with an optional note. This lets any metadata-backed
record reference the work that blocks it without adding a separate link record.

Link constructors and endpoint setters maintain a stored title derived from the
link type and endpoints, so links use the shared metadata fields. Repositories are
identity rows without a lifecycle status and keep their own shape.

`FreeformRecord` stores an arbitrary JSON body for state that the typed records
cannot express. It carries shared metadata, tags, and an optional owner, and
implements the same info, timestamp, revision, lifecycle, tag, and owner
accessors. The domain layer does not parse or validate the body. Callers own its
schema and versioning.

## Store Interface

The store module defines a `RecordStore` trait for reading, listing, searching,
linking, and saving records. Reads return current snapshots. List filters can
include tombstones, filter by status, tags, and owner, and cap the result count.
Link queries return current live links. Search returns text matches with a
snippet.

The native `SqliteStore` implements the full trait against the runtime database.
Each save appends the next snapshot revision, enforces the expected revision and
the shared transition matrix, and writes one `changes` row in the same
transaction.

`SqliteStore::import` is the batch path for legacy data. It preserves supplied
record revisions, bypasses command-layer transition checks, and inserts supplied
change rows in one transaction. Repeating a batch skips existing snapshot and
change rows.

The legacy importer implements the read, list, search, and link methods for its
in-memory eventlog archive. Those save methods return a read-only error. When a
database path is supplied, the importer persists through `SqliteStore::import`.

## Domain Rules

### Todos

- Uses the shared live statuses and terminal state. Terminal reasons are
  completed, cancelled, removed, and skipped.
- A completed todo requires verification evidence and terminal reason
  `completed`.
- A removed todo uses terminal reason `removed` and retains the full content.
- Waiting and deferred work is stored as `blocked`. `BlockedState` carries an
  optional text or record reason and an optional `review_after` time. Scheduled
  records stay hidden from the default list until that time arrives.
- Entering active sets `started_at` when it is unset.
- Claiming sets status to active and records the owner.
- The default list excludes removed todos and scheduled records whose review
  time has not arrived.
- Allowed transitions are validated before the new snapshot is written. A
  reopened completed todo returns to open and removes the terminal state. A
  restored todo returns to its status before removal and removes the terminal
  state.

### Context

- Each topic snapshot carries its complete ordered section tree.
- The section tree is the canonical structure. Sections nest through `children`,
  and vector order is document order. Section descriptions are rich text and
  are not parsed to recover structure.
- Section IDs are stable within a topic and supplied by the writer. Missing
  sections are deleted from the next snapshot; new sections require new IDs.
- Section and topic fields are private. IDs are immutable, and the section tree
  changes only through the section and topic mutators.
- `context add` and `context edit` accept a JSON document containing `title`,
  `description`, optional `last_verified_at`, `tags`, and the ordered
  `sections` tree. Add sets creation metadata and active status; edit preserves
  status and revision history while replacing content fields.
- Duplicate headings are allowed when section IDs differ.
- `last_verified_at` records the most recent explicit verification date. It is
  optional and independent of `updated_at`, which changes on every edit.
- Updating a topic appends one full topic snapshot, not per-section rows.
- Context topics use the shared live statuses and terminal state. A removed
  topic uses terminal reason `removed` and is excluded from default reads.

### Plans

- Uses the shared live statuses and terminal state.
- Each plan snapshot carries its complete ordered step list.
- Steps are validated through the distinct `PlanStep` type and the shared
  `Status` enum before serialization. Unknown fields are rejected.
- Step IDs are stable within a plan. Step order is the order of the step list.
- Each step carries a short title and a description with the detailed
  instructions.
- Reordering rewrites the plan snapshot in one transaction.
- An active plan requires `started_at`; completed, cancelled, and removed plans
  require a terminal state.
- Completing a plan requires every non-removed step to be completed.

### Links

- A link ID is a deterministic digest of `repository_key`, source domain and
  ID, target domain and ID, and link type. The same link created twice is
  idempotent, and the ID survives a fresh import or merge.
- Creating a link that is already live returns the current link without
  appending a revision. Creating a link whose current revision is a tombstone
  appends a live snapshot at the next revision.
- `tracks` points from a plan to a todo.
- `informed_by` points from a todo or plan to a context topic.
- `references` permits any direction.
- `supersedes` requires matching source and target domains.
- The target must exist and not be removed when the link is created.
- A live link uses status `active`. Removing a link enters terminal state with
  reason `removed`.
- A `LinkIndex` built from a set of links answers `links_from` and `links_to`
  for a `RecordRef`. The importer builds one index per repository.

## Status Transitions

The command layer validates transitions before appending a snapshot. An
unlisted transition fails with `state-invalid-transition`.

Todos, plans, context topics, plan steps, and links share one state machine:

- draft to open, active, or terminal cancelled, removed, or skipped
- open to active, blocked, or terminal cancelled, removed, or skipped
- active to open, blocked, or terminal completed, cancelled, removed, or skipped
- blocked to open, active, another blocked state, or terminal completed,
  cancelled, removed, or skipped
- terminal completed or cancelled to open or active
- terminal removed or skipped to any live status

Restore reads the most recent live snapshot, reapplies its live status, and
removes the terminal state. A removed record can be restored only to its status
before removal.

## Command Surface

All commands accept `--json`. `--repo` selects a repository and defaults to the
current directory. `--db` selects the database path and defaults to the
configured state path. `--all-repos` is a global flag honored by read commands;
writes reject it. Mutations accept `--expected-revision` and `--request-id`.

Commands that address one existing record accept either `ID` or
`KIND:REPOSITORY_KEY:ID`. A bare ID uses `--repo` or the current directory. A
qualified reference selects its repository and is rejected when it conflicts
with an explicitly supplied `--repo`. Creation commands remain repository
scoped. Commands that accept multiple IDs require those IDs to resolve to one
repository.

When `--all-repos` is used, record-returning output includes the canonical
`KIND:REPOSITORY_KEY:ID` reference. Human-readable lists display that reference
in place of the bare record ID. JSON records add an optional `record_ref` field.

```text
repository-state diag [--repo PATH] [--db PATH] [--json]
repository-state repository list [--json]
repository-state init
repository-state bootstrap --owner OWNER [--changed-since CHANGE_ID]
repository-state validate
repository-state import-legacy --source PATH [--source PATH ...] [--dry-run]
                               [--allow-merge] [--on-conflict skip|fail] [--json]
repository-state backup --to PATH
repository-state restore --from PATH
repository-state export --format json|markdown --to PATH
repository-state search QUERY [--domain DOMAIN] [--limit N] [--refresh]
repository-state [--all-repos] index [--json]
repository-state [--all-repos] reindex [--json]
repository-state vector status [--json]

repository-state todo [list|read|show] [TASK_ID] [--status STATUS]...
                       [--include-archived] [--tag TAG] [--owner OWNER]
                       [--due-by TIMESTAMP] [--limit N] [--cursor CURSOR]
                       [--fields FIELDS] [--json]
repository-state todo add|edit|claim|block|resume|complete|reopen|remove|restore
repository-state todo history TASK_ID [--json]
repository-state context add|edit|read|list|sections|inspect|remove|restore|history
repository-state plans add|edit|start|block|step|complete|cancel|remove|restore|
                       read|list|history
repository-state links list [--record REF] [--direction from|to|both] [--include-removed]
repository-state history show|prune
```

`diag` reports the executable, current directory, environment, VCS discovery
paths, origin URL, whether the repository key came from the origin or the local
path, the exact locator that was hashed, and the database path and file status.
When the database exists, it also reports known repositories, current and stored
record counts by type, current status counts, and the change-feed size. It does
not create or modify the database.

`index` and `reindex` report repository selection, chunk reuse and embedding
counts, embedding batches, and storage writes on stderr. The final summary stays
on stdout, so `--json` output remains valid while progress is visible.

Diagnostic logging uses `tracing`. The CLI initializes a stderr formatter from
`RUST_LOG`, defaulting to `info`. Library crates emit spans and warnings without
owning a subscriber, so an OTLP layer can be added in the CLI later. Command
results and JSON remain on stdout.

`todo` without an action acts like `list`. `list` emits summaries, while `read`
and `show` emit full records. Default listing includes non-terminal todos,
excludes scheduled blocked records until their review time, and sorts by
`sort_order` then ID. `--status` may be repeated to select multiple statuses.
`--due-by` includes scheduled records due by that RFC 3339 timestamp or English
date/time expression supported by `interim`, such as `tomorrow`, `7 days`, or
`next friday`, and defaults to now. `todo add TITLE` accepts `--id`,
`--description`, `--owner`, `--tag`, and `--order`. The remaining non-listing
subcommands are parsed but return `not implemented yet`.

`init` is the only command that creates a missing database. Every other command
fails with `state-store-uninitialized` when the database is absent.

## Transactions and Concurrency

- Every mutation runs in one `BEGIN IMMEDIATE` transaction.
- The transaction first looks up `(repository_id, request_id)` when a request ID
  is present. A matching request hash returns the stored result without writing.
  A reused request ID with a different hash fails with `state-request-conflict`.
- A new mutation reads the current snapshot, validates `--expected-revision`,
  appends the next snapshot, and appends one `changes` row.
- The transaction stores the request ID, request hash, resulting change ID, and
  canonical JSON result before commit. Every state mutation emits exactly one
  change row, so one request maps to one change.
- The primary key `(repository_id, record_id, revision)` prevents duplicate
  revisions.
- Reads run in a read transaction and observe one consistent snapshot.
- State mutations never call the embedding provider. `index` and `reindex` read
  current snapshots, call the provider outside a write transaction, then write
  embeddings in a separate `BEGIN IMMEDIATE` transaction after rechecking the
  record revision.
- SQLite serializes state writers. Provider-backed index runs use an exclusive
  `<database>.index.lock` file for the full provider and write phase. A second
  index run fails fast with `state-store-busy`.
- `busy_timeout` handles short contention. A busy timeout returns a retryable
  `state-store-busy` error.
- Transactions stay short; no command waits for user input while holding one.

## Revisions and Bootstrap

- `revision` is per record. It detects stale edits to that record.
- `change_id` is global and orders every mutation in the database.
- A handoff carries record IDs, their revisions, and the bootstrap
  `change_id`.
- `bootstrap` runs in one read transaction and returns a JSON document with
  schema `repository-state.bootstrap.v1`.
- The payload contains the current `change_id`, actionable todos for the named
  owner, backlog counts by status, a bounded context topic index, and active
  plan headers.
- `--changed-since CHANGE_ID` reads `changes` above that cursor and returns the
  current snapshot for each changed record.
- Bootstrap and list commands use SQL `LIMIT` and field selection. A response
  that would exceed the configured byte ceiling fails with
  `state-response-too-large` instead of returning truncated JSON.

## History, Retention, and Recovery

- Snapshot history is the edit history. No separate audit table is required.
- Every revision is retained indefinitely by default. The tool never prunes
  history automatically.
- `history show RECORD` lists revisions, timestamps, and actions. References
  use `KIND:ID` or `KIND:REPOSITORY_KEY:ID` for todo, context, plan, or link.
- `history prune --keep N --yes` keeps the latest N revisions per record. It
  never removes the current revision and requires the `--yes` confirmation.
- `history prune` creates a timestamped backup next to the database before
  deleting snapshots. The backup uses the SQLite backup API and includes WAL
  state.
- Pruning is irreversible. `legacy_imports` rows survive pruning, so re-running
  the importer will not restore a pruned revision.
- Snapshot pruning does not remove `changes` rows. The change feed remains
  available unless a separate change-log prune is added later.
- The vector index is derived and rebuildable with `reindex`. A backup may
  include it, but a restore only needs the snapshot and change tables.
- `requests` rows are retained indefinitely. Idempotency never expires, so a
  retry with the same request ID and request hash always returns the original
  result.
- Pruning old revisions makes those revisions unavailable for restore. The
  tradeoff is explicit and configurable.
- `repository-state backup` uses the SQLite backup API and includes WAL state.
- `repository-state restore` replaces the database after verifying its schema
  and integrity.
- A backup is taken before history pruning.

## Schema Initialization

- The binary creates the current schema directly with idempotent SQL.
- Schema compatibility is not preserved during development. An incompatible
  local database must be deleted and recreated.
- The first `index` or `reindex` ensures `vec_chunks` exists with the configured
  dimension. A dimension or model change requires `reindex`; a dimension change
  requires `reindex --all-repos`.

## Validation and Failure Behavior

`repository-state validate` checks:

- SQLite `integrity_check` and `foreign_key_check`.
- Exactly one highest revision per record.
- Positive, unique revisions per record.
- Tombstones: every record type has status `terminal`, a terminal reason, and a
  terminal timestamp.
- Required fields and status invariants.
- Valid JSON shapes for sections, steps, and tags.
- Dangling links and invalid link targets.
- Duplicate section IDs or step IDs.
- Removed records that still appear as active link targets.
- `embedding_chunks` rows whose dimensions do not match `vector_meta`.
- `embedding_chunks` rows without a matching `vec_chunks` row, or the reverse.
- Embedding rows that reference a revision newer than the record's current
  revision.
- Chunk text larger than the configured 4 KiB ceiling.
- More than 100 sections, total section description text over 1 MiB, or a
  section description over 256 KiB.
- Duplicate `changes` rows for one `(repository_id, domain, record_id,
  record_revision)`.

Structured errors use a stable code and exit status 2. Examples include
`state-store-uninitialized`, `state-store-busy`,
`state-invalid-record`, `state-stale-revision`, `state-request-conflict`, `state-dangling-link`,
`state-invalid-transition`, `state-limit-exceeded`,
`state-store-io`, `state-import-source-invalid`,
`state-import-unsupported-schema`, `state-import-conflict`,
`state-embedding-unconfigured`, `state-embedding-unavailable`,
`state-reranker-unconfigured`, `state-reranker-unavailable`,
`state-vector-model-mismatch`, `state-vector-unavailable`, and
`state-response-too-large`.

## Platforms

- v1 supports Linux and macOS (Darwin) on local filesystems.
- The binary bundles SQLite so the database engine version is fixed.
- sqlite-vec is statically linked through its Rust crate and registered as an
  auto-extension before any connection opens.
- Windows is out of scope for v1.
- Network filesystems are refused because SQLite WAL is unsafe there.
- CI runs the full suite on Linux. A macOS smoke test covers open, write,
  bootstrap, backup, and restore before a release.
- v1 ships as a single release binary built from source with
  `cargo build --release`. Package-manager integration and prebuilt distribution
  are out of scope.

## Security and Operations

- The database directory is mode 0700 and the database file is mode 0600.
- The database is not encrypted by the tool. Confidentiality depends on OS
  full-disk encryption and the file permissions above.
- Repository state can contain sensitive project knowledge. Do not store
  credentials, tokens, private keys, or raw logs.
- Semantic indexing sends record text to the configured embedding provider.
  Document that boundary and keep embedding API keys in the environment.
- All SQL uses parameter binding.
- No network listener, remote database, or cross-host sync exists.
- WAL and SHM files live beside the database and are included in backups.
- The tool refuses to open a database on a network filesystem where SQLite WAL
  is unsafe.
- Disk-full and read-only filesystem errors map to `state-store-io`.
- WAL checkpoints and `VACUUM` run after pruning or on explicit maintenance.

## Testing

- Unit tests for every command and invariant.
- Snapshot tests proving each edit appends a new revision and the current view
  returns only the highest revision.
- Tombstone and restore tests for todos, context topics, plans, and links.
- History pruning tests, including attempts to restore a pruned revision.
- A default-retention test proving snapshots survive repeated edits and
  restarts without pruning.
- Concurrent writer tests proving revisions are monotonic and stale revisions
  fail with `state-stale-revision`.
- Idempotency tests proving a retry returns the original result without a new
  snapshot, and a reused request ID with different input fails with
  `state-request-conflict`.
- Boundary tests for every size limit, including one byte or one item over.
- Transition tests for every allowed edge and representative rejected edges in
  each domain.
- Bootstrap tests for owner filtering, scheduling, bounds, and
  `--changed-since`.
- Link and tag integrity tests, including dangling targets.
- Repository adoption tests when an origin appears after local state exists.
- Backup and restore tests, including WAL state.
- Vector tests with a deterministic fake embedder: chunking, index idempotency,
  stale-revision marking, tombstone marking, dimension mismatch, model change
  reindex, orphan vector detection, and KNN result deduplication.
- An extension-registration test proving sqlite-vec loads from the bundled
  binary on Linux and macOS.
- Provider failure tests proving search and indexing fail without changing
  state.
- CLI JSON contract tests with fixtures.
- A full-suite test that runs `validate` against a database produced by each
  command path.

## Tradeoffs

- Full snapshots grow with every edit, especially for large context topics.
  Retention pruning is available but loses old revisions.
- Current views add query cost compared with a single current-state row. The
  index on record and revision keeps the cost bounded at this data volume.
- Nested sections and steps are stored as JSON. Exact reads parse the owning
  snapshot; filtering by nested fields is not indexed by default. Plan steps
  have a distinct Rust type but share the plan's revision history.
- Semantic search adds an embedding provider, chunk storage, and a derived vector
  index. Search can lag state edits until `index` or `search --refresh` runs.
- `reindex` temporarily removes vector search while it rebuilds the index.
- Model or dimension changes require a full `reindex` because vectors from
  different models are not comparable.
- SQLite allows one writer at a time. That is sufficient for local agents and
  avoids a server dependency.
- Database confidentiality depends on OS encryption. SQLCipher or field-level
  encryption would be a separate change if the threat model changes.
- Multi-host sync is out of scope. If it becomes required, add an operation log
  or outbox rather than converting every table to event sourcing.
