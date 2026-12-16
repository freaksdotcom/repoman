# Repository State Greenfield Implementation Plan

Last updated: 2026-11-23

Design: `docs/repository-state-greenfield-design.md`

Legacy sources:

- Active palace: `~/.mempalace/palace`
- Rebuild archive: `~/.mempalace/palace.pre-rebuild-20261105-144627`

## Summary

Implement the greenfield repository-state design as a Rust binary and migrate the
prior MemPalace-backed state without losing history, content, or identifiers. The
new store keeps full snapshots, per-record revisions, tombstones, request
idempotency, and a global change feed. The legacy event bodies become snapshot
revisions in the new database.

The implementation proceeds in phases so each layer has tests before the next
layer depends on it. The separate `legacy-importer` binary handles legacy import
and is tested against a fixture database and the real archive.

## Success Criteria

- From `~/src/repo_state_tools/`, `cargo fmt --check`,
  `cargo clippy --workspace --all-targets -- -D warnings`, and
  `cargo test --workspace` pass.
- `repository-state db init` creates the designed schema and current views.
- The separate `legacy-importer` binary imports the archive and active palace
  with idempotent re-runs.
- The archive's 710 record events become 710 snapshot rows: 435 todo, 208
  plan, and 67 context.
- Those rows form 171 todo, 19 plan, and 27 context
  `(repository_id, record_id)` keys across 9 repositories.
- Of those keys, 171 todo, 18 plan, and 23 context have a live current snapshot.
  The other 1 plan and 4 context keys are tombstone-only duplicates of live
  records under another repository key.
- The import reconstructs 62 distinct link tuples. The current archive has zero
  missing link targets.
- Every latest snapshot matches the latest legacy event for its record after
  applying the documented mapping.
- `repository-state db validate` passes after import.
- `repository-state --all-repos update` embeds current imported snapshots and
  `repository-state search` returns expected records through sqlite-vec.
- `bootstrap`, `--all-repos`, history, `db backup`, and `db restore` work
  against the imported database.
- The legacy palace and archive remain unchanged.

## Design Adjustments for Legacy Fidelity

These fields are in the design document. The current schema must include them
before the importer is implemented.

- `context_topic_snapshots.sections_json` is the canonical ordered section
  tree. The legacy importer parses `content` once into nested sections.
- `context_topic_snapshots` gains `status` using the shared `Status` set.
- `sections_json` objects nest `children` and carry `id`, `heading`, and
  `description`.
- `plan_snapshots` adds `mode`, `owner`, `cancellation_reason`, and
  `verification`. Block reasons and review times live in `Status::Blocked`.
- All snapshot record types use `created_at`, `updated_at`, and `started_at`.
  Terminal events carry one terminal timestamp and a terminal reason in
  `Status::Terminal`. `cancelled_at` and `deleted_at` are removed.
- `steps_json` objects carry `id`, `title`, `description`, `status`,
  `verification`, `created_at`, `updated_at`, and `started_at`. A terminal
  status carries `at` and `reason`.
- Add `legacy_imports` to map source events and detect import conflicts.
- Add `vector_meta`, `embedding_chunks`, and `vec_chunks` for the sqlite-vec
  index.
- Add the embedding provider configuration and the `sqlite-vec` auto-extension.

```sql
CREATE TABLE legacy_imports (
    legacy_event_id TEXT PRIMARY KEY,
    repository_id INTEGER NOT NULL REFERENCES repositories(repository_id),
    domain TEXT NOT NULL,
    record_id TEXT NOT NULL,
    record_revision INTEGER NOT NULL,
    source_path TEXT NOT NULL,
    imported_at TEXT NOT NULL
);
```

`legacy_imports` maps each legacy event to the snapshot it produced. A repeated
import skips an identical mapping and fails with `state-import-conflict` if the
same event ID maps to different data. Snapshot primary keys and the unique
changes index are the second idempotency guard, including for derived link
snapshots that have no legacy event.

## Implementation Phases

| Phase | Deliverable | Verification |
| --- | --- | --- |
| 0 | Design adjustments and Rust crate at `~/src/repo_state_tools/` | `cargo check` on the crate |
| 1 | SQLite open, `db init`, `db validate` | Schema and integrity tests |
| 2 | Repository identity, canonical keys, adoption | Git and Jujutsu fixture tests |
| 3 | Snapshot engine, current views, revisions, tombstones, requests | Snapshot, stale-revision, and idempotency tests |
| 4 | Todo domain and CLI | Todo lifecycle and transition tests |
| 5 | Context domain with structured sections | Section and round-trip tests |
| 6 | Plan domain and step model | Plan and step lifecycle tests |
| 7 | Link snapshots, reverse queries, dangling-link validation | Link history and direction tests |
| 8 | Bootstrap and `--changed-since` | Bounded payload and cursor tests |
| 9 | History, prune, `db backup`, `db restore` | Recovery and retention tests |
| 10 | sqlite-vec index, embedding provider, and semantic search | Update, reindex, and KNN tests |
| 11 | Legacy importer and verification tooling | Fixture import and real-archive dry run |
| 12 | CLI docs, skills, and agent instructions | Command examples and JSON contract tests |
| 13 | Cutover, post-import indexing, and rollback rehearsal | Full archive import, update, search, and validation |

### Phase 0: Crate and design alignment

- Use the workspace at `~/src/repo_state_tools/`. Keep record types in
  `crates/domain`, store contracts in `crates/store`, the SQLite implementation
  in `crates/store-sqlite`, the `repository-state` binary in `cli`, and the
  legacy importer in `importers/legacy`.
- Keep domain dependencies out of the SQLite crate and keep `rusqlite` out of
  the domain and store-contract crates.
- Use `clap`, `rusqlite` with bundled SQLite, `serde`, `serde_json`, `sha2`,
  `hex`, `chrono`, `thiserror`, `sqlite-vec`, and `reqwest`.
- Add the design fields listed above.
- Add a `README.md` with build and test commands.
- Run `cargo test --workspace` from `~/src/repo_state_tools/`.

### Phase 1: Database foundation

- Implement configuration resolution, database open, permissions, WAL,
  `foreign_keys`, and `busy_timeout`.
- Implement `db init` and `db validate`.
- Implement the native `SqliteStore` behind `RecordStore` for exact reads,
  filtered lists, link queries, text search, and revisioned saves. Saves append a
  snapshot and a `changes` row in one transaction.
- Reject a missing database with `state-store-uninitialized`.
- Test schema creation and integrity checks.

### Phase 2: Repository identity

- Port repository discovery from the legacy implementation for Git-only,
  colocated Git and Jujutsu, Git-backed Jujutsu, and native Jujutsu.
- Port `normalized_remote` and `repository_key` exactly so imported keys still
  match.
- Record every resolved root in `repository_roots`.
- Resolve the current origin key and the legacy path key. If only the path-key
  repository exists, adopt it to the origin key. Fail with
  `repository-adoption-conflict` if both keys exist independently.
- Test SSH and HTTPS forms, `.git` suffixes, default ports, worktrees, and path
  fallback adoption.

### Phase 3: Snapshot engine

- Implement one append function that reads the current revision, checks
  `--expected-revision`, validates size limits and transitions, inserts the next
  snapshot, inserts a `changes` row, and records the request result.
- Model shared record fields, including the snapshot revision, with
  `RecordMeta<Id>`, and expose `id`, `title`, and `status` through `RecordInfo`,
  timestamps through `RecordTimestamps`, snapshot revision through
  `RecordRevision`, tags through `RecordTags`, owner through `RecordOwner`, and
  lifecycle predicates through `RecordLifecycle`.
- Implement current views for todos, context topics, plans, and links.
- Implement tombstones, restore, `history show`, and `history prune`.
- Implement request lookup before revision validation. A matching request hash
  returns the stored result; a mismatched hash fails with
  `state-request-conflict`.
- Test concurrent writers, duplicate revisions, idempotent retries, and tombstone
  restore.

### Phase 4: Todo domain

- Implement add, edit, claim, block, resume, complete, reopen, remove, restore,
  read, list, and history.
- `block` sets status `blocked` with an optional reason and review time;
  `complete` enters terminal state with reason `completed`.
- Map `sort_order`, `tags_json`, `review_after`, and tombstones.
- Enforce the shared status transition matrix and size limits.
- Verify owner filtering and scheduled-work visibility.

### Phase 5: Context domain

- Implement add, edit, read, list, sections, inspect, remove, restore, and history.
- Store the ordered section tree directly; the runtime type never parses a
  Markdown field to recover structure.
- Map legacy `current` to `active` and legacy `removed` to terminal reason
  `removed`.
- The legacy importer parses Markdown once; the context domain only validates
  section IDs, nesting, and sizes.
- Derive the topic title from the first H1 or the topic ID. Derive the
  description from the first non-heading paragraph, capped at 500 characters.
- Test exact content round trips, code fences containing `#`, duplicate
  headings, and section reads.

### Phase 6: Plan domain

- Implement plan and step lifecycle commands.
- Preserve `mode`, `owner`, blocking and cancellation reasons, and verification.
  Map legacy `cancelled_at` to the terminal timestamp with reason `cancelled`.
- Preserve step descriptions and derive step titles from them.
- Map legacy step status `pending` to `draft`, `in_progress` to `active`,
  `completed` to terminal reason `completed`, and `skipped` to terminal reason
  `skipped`.
- Enforce the shared status transition matrix, unique step IDs, and completion
  rules.

### Phase 7: Links

- Implement deterministic link IDs, live snapshots, tombstones, list, and reverse
  queries.
- Implement `RecordInfo` and `RecordTimestamps` for links, deriving the title
  from the link type and endpoints.
- Build a per-repository link index for source and target lookups.
- Validate direction rules: `tracks`, `informed_by`, `references`, and
  `supersedes`.
- Report dangling targets as `state-dangling-link` during validation.
- Test add, remove, re-add, duplicates, reversed directions, and missing
  targets.

### Phase 8: Bootstrap and change feed

- Return the current `change_id`, owner-relevant actionable todos, status
  counts, context index, and active plan headers.
- Implement `--changed-since` from `changes` and resolve each changed record to
  its current snapshot.
- Enforce `LIMIT`, field selection, and the response byte ceiling.
- Test blocked scheduled tasks, owners, empty repositories, and bounded
  responses.

### Phase 9: History, backup, and restore

- Implement `history show`, `history prune`, `db backup`, and `db restore`.
- Retain every snapshot by default. Prune only with explicit confirmation.
- Use the SQLite backup API and include WAL state.
- Refuse network filesystems and map I/O failures to `state-store-io`.
- Test backup, restore, pruning, and WAL checkpoint behavior.

### Phase 10: Semantic index and search

- Add `sqlite-vec` and register `sqlite3_vec_init` once through
  `sqlite3_auto_extension` before opening any connection.
- Add `vector_meta`, `embedding_chunks`, and `vec_chunks`. Create `vec_chunks`
  with the configured dimension when vector configuration is present.
- Implement an `Embedder` trait in the SQLite store crate with an
  OpenAI-compatible HTTP provider and a deterministic fake provider for tests.
- Send the configured embedding dimension as the provider `dimensions` request
  field and validate the returned vector width against it.
- Add an optional `[reranker]` configuration with endpoint, model, and candidate
  count. With `search --rerank`, over-fetch vector candidates, rerank full chunk
  text up to a configurable byte cap, and truncate to the requested result count.
- Add chunking for todos, context sections, and plans. Split sections longer
  than 4 KiB at paragraph boundaries.
- Implement `update`, `reindex`, `search`, and `vector status`.
- Add `search --include-text` for callers that need the full matched chunk.
- Include the repository key in human-readable search results under
  `--all-repos`.
- Exclude terminal records from search by default and add `search --terminal`
  for completed, cancelled, and removed records. Add
  `[search].include_terminal` config default and `--noterminal` override.
- Keep chunk generation and repository indexing in `SqliteStore`; the CLI
  selects repository scope and renders progress.
- Keep embedding calls outside state write transactions. Recheck the record
  revision before committing an embedding and discard stale results.
- Return stale chunks with `stale: true` instead of excluding them. A chunk is
  stale when its record revision is not current or the record was removed.
  Deduplicate results by record and keep the best distance.
- Require `reindex` when the embedding model or dimension changes.
- Test extension registration, chunking, index idempotency, stale-revision
  marking, tombstone marking, dimension mismatch, provider failure, and KNN
  ranking.

### Phase 11: Legacy importer

- Extend the separate `legacy-importer` binary to support `--source PATH
  [--source PATH ...] [--dry-run] [--allow-merge] [--on-conflict skip|fail]
  [--json]` and write through `--database PATH`.
- Require the target database to be initialized. Refuse to merge into a
  non-empty target unless `--allow-merge` is passed. Merge maps
  `repository_key` to an existing `repository_id` when present, otherwise
  inserts a new repository. A colliding live record with different content
  fails with `state-import-conflict` unless `--on-conflict=skip` is set.
- Copy or back up each source database before reading so the source is never
  modified. The importer writes state only; it does not embed during import.
- Implement `RecordStore` for the in-memory archive. Save methods return a
  read-only error.
- Write imported snapshots and changes through `SqliteStore::import`. The batch
  preserves exact snapshot revisions and legacy change rows, and a repeated
  import skips existing rows.
- Implement the mapping and reconstruction rules in the next section.
- Add a `~/src/repo_state_tools/tools/verify_legacy_import.py` support script
  that compares the latest legacy event for every record with the highest new
  snapshot and reports mismatches.

### Phase 12: CLI, docs, and skills

- Finalize the command surface and JSON schemas.
- Update `AGENTS.md`, `repository-state-workflows.md`, and the todo, context,
  and plans skills to name the new binary as the source of truth.
- Document the legacy import runbook and rollback procedure.
- Add `--version`.

### Phase 13: Cutover, post-import indexing, and rollback rehearsal

- Build the binary.
- Freeze writes through the old MemPalace-backed commands.
- Initialize a fresh database.
- Dry-run the import from the active palace and the archive.
- Import and validate.
- Run `repository-state --all-repos update` after validation to build the semantic
  index from the imported current snapshots.
- Verify `repository-state search` returns known todos, context topics, and
  plans before switching agent instructions.
- Compare counts and sample records.
- Switch agent instructions and PATH entries to the new binary.
- Keep the old palace and archive read-only for rollback.

## Legacy Import Specification

### Source handling

- Accept a palace directory containing `logstream.sqlite3` or a direct database
  path.
- Copy the source database and any `-wal` and `-shm` sidecars to a temporary
  directory, or use the SQLite backup API, before reading.
- Require an `events` table. Reject a missing or unreadable source with
  `state-import-source-invalid`.
- Read only `todo.state`, `context.state`, and `plan.state` events. Report and
  ignore checkpoint and adoption control events.
- Derive `repository_key` from `metadata_json.repository_key`. Validate it
  against the stream suffix `.../repository/<key>`.
- Derive the record ID from the JSON body `id`. Validate it against the event
  `correlation_id`.

### Event ordering and revisions

- Group events by `(repository_key, domain, record_id)`.
- Sort each group by legacy order: `COALESCE(hlc, created_at)`,
  `COALESCE(origin_replica, '')`, `COALESCE(origin_seq, 0)`, then event ID.
- Assign per-record revisions 1 through N in that order.
- Compute every per-record revision first, then insert snapshots and their
  `changes` rows in legacy `created_at` order with event ID as the tiebreaker.
  The global change feed then remains chronological.

### Todo mapping

| Legacy field | New field | Notes |
| --- | --- | --- |
| `schema_version` | none | Accept 1, 2, and 3 |
| `id` | `todo_id` | Immutable |
| `title` | `title` | Exact |
| `description` | `description` | Exact |
| `status` | `status` | `in_progress` to `active`, `done` to terminal `completed`, `waiting` and `deferred` to `blocked`; `removed_at` becomes terminal `removed` |
| `owner` | `owner` | Exact |
| `tags` | `tags_json` | Preserve the normalized list |
| `order` | `sort_order` | Exact integer |
| `verification` | `verification` | Exact |
| `blocking_reason` | blocked reason text | When status is blocked |
| `review_after` | blocked review time | v3; null for v1 and v2 |
| `created_at` | `created_at` | Exact |
| `updated_at` | `updated_at` | Exact |
| `completed_at` | terminal `at` | Used when status is `done` |
| `removed_at` | terminal `at` | When non-null, enter terminal state with reason `removed` and use this timestamp |
| `links` | Link snapshots | Extracted in a second pass |

Older schemas default absent fields: todo v1 and v2 get null `review_after` and
null `started_at`; todo v1 gets an empty link list; context v1 gets empty tags
and links. Legacy events never carry `started_at`, so imported todos leave it
null; new writes set it when a todo first enters `active`. Any tag that
normalizes differently from its legacy value is rewritten to the normalized form
and reported as an import warning.

A v1 or v2 todo with status `waiting` or `deferred` maps to `blocked`. The
current archive has no such record.

### Context mapping

| Legacy field | New field | Notes |
| --- | --- | --- |
| `id` | `topic_id` | Immutable |
| `content` | `sections_json` | Parsed once at import into the canonical section tree |
| `status` | `status` | `current` to `active`; terminal statuses use matching terminal reasons |
| `tags` | `tags_json` | Preserve the normalized list |
| `links` | Link snapshots | Extracted in a second pass |
| `created_at` | `created_at` | Exact |
| `updated_at` | `updated_at` | Exact |
| `removed_at` | terminal `at` | When non-null, enter terminal state with reason `removed` and use this timestamp |

Title and description are derived once at import, not copied:

- Title is the first H1 heading, or the topic ID when no H1 exists.
- Description is the first non-heading paragraph, whitespace-collapsed and
  capped at 500 characters.

### Plan mapping

| Legacy field | New field | Notes |
| --- | --- | --- |
| `id` | `plan_id` | Immutable |
| `title` | `title` | Exact |
| `objective` | `description` | Exact |
| `mode` | `mode` | `explicit` or `dynamic` |
| `status` | `status` | Live statuses retain their names; terminal statuses use matching terminal reasons |
| `owner` | `owner` | Exact |
| `tags` | `tags_json` | Preserve the normalized list |
| `links` | Link snapshots | Extracted in a second pass |
| `steps` | `steps_json` | Mapped per step |
| `blocking_reason` | blocked reason text | When status is blocked |
| `cancellation_reason` | `cancellation_reason` | Exact |
| `verification` | `verification` | Exact |
| `created_at` | `created_at` | Exact |
| `updated_at` | `updated_at` | Exact |
| `started_at` | `started_at` | Exact |
| `completed_at` | terminal `at` | Used when status is `completed` |
| `cancelled_at` | terminal `at` | When non-null and status is `cancelled`, use as the terminal timestamp |
| `removed_at` | terminal `at` | When non-null, enter terminal state with reason `removed` and use this timestamp |

Legacy `retired_step_ids` is dropped. Step IDs are scoped to the current step
list, and prior IDs remain in plan history.

Step mapping:

| Legacy field | New field | Notes |
| --- | --- | --- |
| `id` | `id` | Immutable within the plan |
| `description` | `description` | Exact text |
| derived | `title` | First line or sentence, capped at 200 characters; fall back to the step ID |
| `status` | `status` | `pending` to `draft`, `in_progress` to `active`, `completed` to terminal `completed`, `skipped` to terminal `skipped` |
| `verification` | `verification` | Exact |
| `created_at` | `created_at` | Exact |
| `updated_at` | `updated_at` | Exact |
| `started_at` | `started_at` | Exact |
| `completed_at` | terminal `at` | Used for terminal step statuses |

### Legacy context parser

The importer parses legacy `content` once into a title, top-level description,
and structured sections. The runtime type stores the section tree directly and
never parses Markdown for structure.

- Split on ATX headings (`#{1,6}` followed by whitespace).
- Ignore heading-like lines inside fenced code blocks.
- Treat setext headings as body text. Only ATX headings start a section.
- The first H1 supplies the topic title and is not stored as a section.
- Content before the first H1 and the H1 body before the next heading become the
  top-level description.
- A leading `Last verified: YYYY-MM-DD` line is removed from the description and
  stored in `last_verified_at` at midnight UTC. Invalid verification lines stay
  in the description.
- Each remaining heading starts a section. The body runs until the next heading.
  Nest the section under the nearest preceding heading with a lower level.
- Section ID is the slugified heading. Duplicate slugs get `-2`, `-3`, and so
  on.
- Use heading levels to build nesting, and preserve body whitespace and code
  blocks.
- If there is no H1, use the topic ID as the title.
- If there are no headings, the full `content` becomes the description and the
  section list is empty.

### Link reconstruction

- Legacy links use `{"type": ..., "target": {"kind": ..., "id": ...}}`.
- Link ID is the first 24 hex characters of SHA-256 over canonical JSON
  `[repository_key, source_domain, source_id, target_domain, target_id,
  link_type]`. `repository_key` is the durable identity; the integer
  `repository_id` is reassigned on a fresh import or merge.
- Assign link revisions in memory before writing. After record revisions are
  known, walk each `(repository_key, source_domain, source_id)` in revision
  order and diff the link set against the previous snapshot, assigning link
  revisions 1..M to added and removed links.
- Added link: append a live link snapshot with status `active` and `started_at`
  set to the first appearance time.
- Removed link: append a snapshot with terminal reason `removed` and the removal
  time. Existing unchanged link: append nothing.
- Use the source event time for the link snapshot `updated_at`. Keep the first
  appearance time as `created_at`.
- Insert links even when the target is missing, then report the dangling link in
  the import summary and fail validation. The current archive has zero missing
  targets.
- Emit one `changes` row per link snapshot with `domain='link'`,
  `action='legacy-import-link'`, and the source snapshot timestamp.

### Repository mapping

- Insert one `repositories` row per distinct legacy repository key.
- Leave `origin_url` null when the legacy key does not prove an origin.
- Leave `repository_roots` empty. The CLI fills roots and performs path-key
  adoption when a workspace is first resolved.
- The importer does not auto-merge cross-key records. It reports them in the
  dry run; the CLI adoption rule handles tombstone-only path keys and fails
  only on live collisions.
- Use the legacy metadata `action` when present; otherwise use `legacy-import`.
- Use the legacy event `created_at` as `changes.occurred_at`.

### Import transaction and idempotency

- Run the whole import in one `BEGIN IMMEDIATE` transaction.
- Compute all record and link revisions in memory, then insert snapshots and
  their `changes` rows in global `occurred_at` order with event ID as the
  tiebreaker.
- Insert every snapshot and `changes` row with
  `INSERT ... ON CONFLICT DO NOTHING`. The changes table has a unique index on
  `(repository_id, domain, record_id, record_revision)`, so re-runs do not
  duplicate records or links.
- Write `legacy_imports` rows for the source events. Skip an identical mapping;
  fail with `state-import-conflict` when the same event ID maps to different
  data.
- A failed import rolls back completely.

### Dry-run report

Report these fields without writing:

- Source paths and event counts.
- Counts by repository and domain.
- `snapshot_rows`, `record_keys`, `live_record_keys`, and
  `tombstone_only_record_keys`.
- `multi_key_record_ids` and whether any record has more than one live copy.
- Distinct link tuples and dangling targets.
- Unsupported schemas or malformed events.
- Whether the target is empty and ready for import.

### Post-import indexing

Legacy import commits snapshots and changes only. After the import and
`validate` pass, build the semantic index separately:

```sh
repository-state --all-repos update --json
repository-state vector status --json
```

`--all-repos update` embeds every current todo, context section, and plan chunk.
It must be idempotent. A failure leaves snapshots intact and reports pending
chunks.
`search --refresh` can be used later for incremental updates.

## Test Plan

- Unit tests for every command, transition, size limit, and error code.
- Snapshot tests for highest-revision reads, tombstones, restore, and stale
  revisions.
- Request-ID tests for retry replay and conflicting reuse.
- Repository identity tests for Git, Jujutsu, SSH, HTTPS, `.git`, default ports,
  worktrees, path fallback, and adoption.
- Context tests for status mapping, nested section round trips, duplicate
  headings, and stable section IDs.
- Legacy import tests for the one-time Markdown parser: headings, code fences,
  no headings, and duplicate slugs.
- Plan tests for `mode`, step title derivation, step status mapping, and
  completion rules.
- Link tests for add, remove, re-add, duplicate creation, direction rules, and
  dangling targets.
- Bootstrap tests for owner filtering, blocked scheduled tasks, counts, and
  response bounds.
- History, prune, backup, restore, and WAL tests.
- sqlite-vec tests with the fake embedder: chunking, index idempotency,
  stale-revision marking, tombstone marking, dimension mismatch, model
  change reindex, orphan vector detection, and KNN deduplication.
- Provider failure tests proving indexing and search fail without changing
  state.
- Post-import indexing tests proving every imported current record is searchable
  after `update --all-repos`.
- Legacy importer fixture tests covering every accepted schema version.
- A real-archive dry run asserting 710 snapshot rows, 19 plan and 27 context
  record keys, 18 plan and 23 context live records, 5 tombstone-only keys, and
  9 repositories.
- A real-archive import into a temporary database followed by
  `repository-state db validate` and the verification script.
- Re-running the import and asserting no new snapshots or changes.
- CLI JSON contract tests for success and error responses.

## Cutover Runbook

```sh
cargo build --release --manifest-path ~/src/repo_state_tools/Cargo.toml

STATE_DB="${XDG_STATE_HOME:-$HOME/.local/state}/repository-state/state.sqlite3"

repository-state db init --json

legacy-importer \
  --source "$HOME/.mempalace/palace" \
  --source "$HOME/.mempalace/palace.pre-rebuild-20261105-144627" \
  --dry-run --json

legacy-importer \
  --source "$HOME/.mempalace/palace" \
  --source "$HOME/.mempalace/palace.pre-rebuild-20261105-144627" \
  --database "$STATE_DB" \
  --json

repository-state db validate --json
repository-state --all-repos update --json
repository-state vector status --json
repository-state search "repository state" --limit 5 --json
repository-state bootstrap --owner "$USER@$HOSTNAME" --json
repository-state todo read --all-repos --status all --json
```

The active palace `logstream.sqlite3` currently has no committed record events;
the counts below come from the archive. The dry run reports per-source counts
before importing.

Expected dry-run and import totals:

| Item | Count |
| --- | --- |
| Legacy record events | 710 |
| Todo snapshot rows | 435 |
| Plan snapshot rows | 208 |
| Context snapshot rows | 67 |
| Todo record keys | 171 |
| Plan record keys | 19 |
| Context record keys | 27 |
| Todo live records | 171 |
| Plan live records | 18 |
| Context live records | 23 |
| Tombstone-only keys | 5 |
| Repositories | 9 |
| Distinct link tuples | 62 |
| Missing link targets | 0 |

After validation, update `AGENTS.md`, the skills, and the installed command
paths. Keep the old palace and archive unchanged. A rollback restores the old
commands and loses any writes made only to the new store after cutover.

## Risks and Mitigations

- Content loss in context conversion: parse legacy `content` once into
  structured sections and preserve each section description exactly.
- Plan field loss: preserve every legacy plan and step field listed above.
- Link loss: reconstruct link history from record snapshots in a second pass.
- Path-key split: replicate legacy key derivation. Adoption fails only on live
  collisions and supersedes tombstone-only path keys.
- Duplicate import: precompute revisions, use `ON CONFLICT DO NOTHING` with the
  unique changes index, and keep `legacy_imports` for conflict detection.
- WAL source mutation: copy or back up the source before reading.
- Unknown schema: fail closed with `state-import-unsupported-schema` and the
  event ID.
- Dangling links: report them and fail validation. The current archive has none.
- Embedding provider unavailable: import and state stay valid, but `update` and
  `search` fail closed until the provider is configured.
- Embedding model or dimension change: require `reindex`; never mix vectors from
  different models.
- Stale search results: filter to current record revisions and report stale
  chunks until `update` or `search --refresh` runs.
- Large history: use indexes on current views and insert in batches only if the
  single transaction becomes too large.

## Deliverables

- Workspace crates for domain, store, SQLite storage, CLI, and legacy import.
- Current schema including `legacy_imports`.
- Legacy importer and dry-run report.
- sqlite-vec semantic index, embedding provider, and search command.
- Post-import indexing runbook and search verification.
- Verification script for real-archive comparisons.
- Updated design document with import-fidelity fields.
- Updated AGENTS.md, workflow documentation, and skills.
- Test suite and cutover runbook.
