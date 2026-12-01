# Legacy importer

Reads a MemPalace legacy `logstream.sqlite3` and builds repository-state domain objects in memory. Nothing is persisted.

```sh
cargo run -p legacy-importer -- --source ~/.mempalace/palace.pre-rebuild-20261105-144627
cargo run -p legacy-importer -- --source PATH --json
```

`PATH` may be a palace directory containing `logstream.sqlite3` or a direct database file.

The importer copies the database and any `-wal` and `-shm` sidecars to a temporary directory, reads the copy, and deletes it. This avoids mutating the source and handles WAL databases on read-only filesystems.

Current scope:

- All todo, plan, and context snapshots with per-record revisions.
- Plan steps and nested context sections.
- Current links from the latest snapshot of each record. Historical link revisions are not reconstructed.
- No `changes` or actor rows are imported.
