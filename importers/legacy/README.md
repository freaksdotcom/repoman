# Legacy importer

Reads a MemPalace legacy `logstream.sqlite3` and builds repository-state domain
objects. With `--database PATH` it writes every snapshot and change row into a
native SQLite store. Without that flag it stays in memory.

```sh
cargo run -p legacy-importer -- --source ~/.mempalace/palace.pre-rebuild-20261105-144627
cargo run -p legacy-importer -- --source PATH --database ~/.local/state/repository-state/state.sqlite3
cargo run -p legacy-importer -- --source PATH --json
cargo run -p legacy-importer -- --source PATH --todo
cargo run -p legacy-importer -- --source PATH --context --plan
cargo run -p legacy-importer -- --source PATH --context --compare
cargo run -p legacy-importer -- --source PATH --context --compare --json
```

`PATH` may be a palace directory containing `logstream.sqlite3` or a direct database file.

`--todo`, `--context`, `--plan`, and `--link` select one or more record types.
With none set, every type is included. Changes are filtered to the selected
record domains.

`--database PATH` opens or creates the native SQLite store and imports the
selected snapshots and change rows in one transaction. Per-record revisions and
legacy change metadata are preserved. Re-running the same import skips rows that
already exist at the same revision, so the import is idempotent. With `--json`,
this mode emits `{ "import": ..., "archive": ... }` instead of the archive alone.
With `--compare`, import status is written to stderr.

`--compare` prints each current record's original legacy event metadata and body
followed by the mapped Rust object. With `--json` it emits an array of
`{kind, repository_key, original, record}` entries.

The importer copies the database and any `-wal` and `-shm` sidecars to a temporary directory, reads the copy, and deletes it. This avoids mutating the source and handles WAL databases on read-only filesystems.

The imported archive implements the `RecordStore` trait from
`repo_state_tools::store` for reads, lists, text search, and link queries. Its
save methods return a read-only error because persistence goes through the
native store.

Current scope:

- All todo, plan, and context snapshots with per-record revisions.
- Plan steps and nested context sections.
- Link history per source record: live snapshots for additions, tombstones for
  removals, per-link revisions, and `current` flags.
- A per-event change feed with normalized action, legacy actor text,
  `occurred_at`, and chronological `change_id`.
- Native SQLite persistence through `--database`, preserving exact snapshot
  revisions and change rows.
- Legacy actions map to `ChangeAction`; unmapped actions keep their original
  text in `ChangeAction::Legacy`.
- Legacy actor values are stored as text on change rows, not as validated
  `Actor` values.
- Link change rows are not added to the change feed.

Current live links have `current: true` and status `active`. Build a
`LinkIndex` from those entries to query links by source or target.
