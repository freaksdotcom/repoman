# Repository State Open Work

Last updated: 2026-12-15
Baseline: `main` at `55bbe7d`
Scope: open implementation gaps against `docs/repository-state-greenfield-design.md`
and the follow-ups recorded in `docs/semantic-search-follow-ups.md`.

## Status

| ID | Area | Status |
| --- | --- | --- |
| O1 | CLI lifecycle and import commands | Open |
| O2 | Store contracts for idempotency and identity | Open |
| O3 | Validation command | Open |
| O4 | List pagination and field projection | Open |
| O5 | Response byte ceiling | Open |
| O6 | Bootstrap `--changed-since` contract | Open |
| O7 | Post-KNN candidate underfill | Open |
| O8 | Reranker request size limits | Open |
| O9 | Stable query embedding error code | Open |
| O10 | Network filesystem refusal | Open |
| O11 | Documentation and cutover | Open |

Status values: `Open`, `In progress`, `Blocked`, `Done`.

## O1. CLI lifecycle and import commands

Status: Open
Locations: `cli/src/main.rs:33`, `cli/src/store.rs:24`,
`crates/store-sqlite/src/backup.rs:16`

`repository-state` does not expose `init`, `backup`, `restore`, `export`, or
`import-legacy`. Normal commands use `open_existing`, which rejects a missing
database, so the main CLI cannot create a fresh state database. The store has
`backup_to`, used by `history prune`. A standalone `legacy-importer` exists, but
it is not exposed as `repository-state import-legacy`.

Next step: add the missing commands, expose backup and restore, integrate the
importer, and decide whether `init` is a thin wrapper over schema creation.

## O2. Store contracts for idempotency and identity

Status: Open
Location: `crates/store-sqlite/src/lib.rs:1572`

The schema has no `requests`, `repository_roots`, or `legacy_imports` table.
Request replay and hash conflict detection, repository root recording and
path-to-origin adoption, and legacy event conflict tracking are not implemented.

Next step: add the tables and transaction behavior, then cover replay,
request-hash conflict, adoption conflict, and import conflicts with tests.

## O3. Validation command

Status: Open
Location: `docs/repository-state-greenfield-design.md:997`

There is no `repository-state validate` implementation for the designed checks:
SQLite integrity and foreign keys, revision ordering, tombstones, JSON shapes,
dangling links, duplicate section and step IDs, vector and chunk consistency,
and size limits.

Next step: implement the checks with structured failures and tests for each
invariant group.

## O4. List pagination and field projection

Status: Open
Locations: `cli/src/todo.rs:234`, `cli/src/context.rs:188`,
`cli/src/plan.rs:348`

`--cursor` and `--fields` are accepted by the list commands but return
`not implemented yet`.

Next step: define cursor encoding and stable sort keys, then implement
projection and pagination for todo, context, and plan lists.

## O5. Response byte ceiling

Status: Open
Location: `crates/domain/src/error.rs:29`

`state-response-too-large` is defined, but no command enforces a response byte
ceiling. Bootstrap and list responses can exceed the designed budget.

Next step: add a configured ceiling, enforce it before writing output, and test
the boundary.

## O6. Bootstrap `--changed-since` contract

Status: Open
Location: `cli/src/bootstrap.rs:150`

`--changed-since` returns only `changed: false` when the cursor equals the
current change ID, or the full bootstrap report otherwise. The design calls for
the current snapshot of each changed record above the cursor.

Next step: implement the changed-record payload or explicitly update the design
to the boolean behavior.

## O7. Post-KNN candidate underfill

Status: Open
Locations: `crates/store-sqlite/src/vector_index.rs:448`,
`docs/semantic-search-follow-ups.md:11`

Search fetches a fixed candidate window, filters terminal and removed rows,
deduplicates by record, and truncates to `--limit`. It can return fewer results
than requested when eligible records exist beyond the window.

Next step: expand `k` iteratively until enough eligible records are found or the
index is exhausted, or keep ineligible chunks out of the searchable index.

## O8. Reranker request size limits

Status: Open
Locations: `crates/store-sqlite/src/reranker.rs:65`,
`docs/semantic-search-follow-ups.md:26`

The client sends up to `reranker.candidates` documents of up to
`max_document_bytes` each without estimating the request size. Large settings
can exceed provider limits.

Next step: validate or cap the estimated payload before sending and return a
structured error when the configured limits exceed the provider contract.

## O9. Stable query embedding error code

Status: Open
Locations: `cli/src/vector_cli.rs:175`, `crates/domain/src/error.rs:26`,
`docs/semantic-search-follow-ups.md:39`

Plain search embeds the query through `anyhow`, so callers see provider text
instead of `state-embedding-unavailable`.

Next step: map query embedding failures to
`StateErrorCode::StateEmbeddingUnavailable` and test the serialized error
boundary.

## O10. Network filesystem refusal

Status: Open
Location: `docs/repository-state-greenfield-design.md:1058`

The store opens the database without checking whether it is on a network
filesystem. SQLite WAL is unsafe there.

Next step: detect unsupported remote filesystems before opening and return a
structured error.

## O11. Documentation and cutover

Status: Open
Location: `docs/repository-state-greenfield-implementation-plan.md:288`

The repository has no README, command and JSON contract docs, legacy import
verification script, or cutover and rollback runbook.

Next step: finish these after the remaining command and storage work lands, and
rehearse the import, index, search, and rollback sequence.

## Related Documents

- `docs/repository-state-greenfield-design.md`
- `docs/repository-state-greenfield-implementation-plan.md`
- `docs/semantic-search-follow-ups.md`
- `docs/semantic-search-remediation-brief.md`
