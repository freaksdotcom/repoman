//! SQLite database backup support.

use std::path::Path;
use std::time::Duration;

use rusqlite::Connection;
use rusqlite::backup::Backup;

use crate::{SqliteStore, SqliteStoreError};

impl SqliteStore {
    /// Copies the live database to `path` using SQLite's backup API.
    ///
    /// The backup includes the current WAL state. The destination must not
    /// already exist, so an older backup is never overwritten silently.
    pub fn backup_to(&self, path: impl AsRef<Path>) -> Result<(), SqliteStoreError> {
        let path = path.as_ref();
        if path.exists() {
            return Err(SqliteStoreError::Invalid(format!(
                "backup destination already exists: {}",
                path.display()
            )));
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut destination = Connection::open(path)?;
        let backup = Backup::new(&self.connection, &mut destination)?;
        backup.run_to_completion(5, Duration::from_millis(50), None)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{DateTime, Utc};
    use repository_state_domain::{RecordInfo, RepositoryKey, Todo, TodoId};
    use repository_state_store::RecordStore;

    fn at(seconds: i64) -> DateTime<Utc> {
        DateTime::from_timestamp(seconds, 0).expect("valid timestamp")
    }

    #[test]
    fn backup_copies_current_state() {
        let base = std::env::temp_dir().join(format!(
            "repository-state-backup-{}-{}",
            std::process::id(),
            Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        let source_path = base.with_extension("sqlite3");
        let backup_path = base.with_extension("backup.sqlite3");
        let cleanup = || {
            for path in [&source_path, &backup_path] {
                let _ = std::fs::remove_file(path);
                let _ = std::fs::remove_file(format!("{}-wal", path.display()));
                let _ = std::fs::remove_file(format!("{}-shm", path.display()));
            }
        };
        cleanup();

        let repository = RepositoryKey::new("repo1");
        {
            let mut store = SqliteStore::open(&source_path).unwrap();
            store
                .save_todo(
                    &repository,
                    Todo::new(TodoId::new("t1"), "Backed up", at(0)),
                    None,
                )
                .unwrap();
            store.backup_to(&backup_path).unwrap();
        }
        let backup = SqliteStore::open(&backup_path).unwrap();
        assert_eq!(
            backup
                .todo(&repository, &TodoId::new("t1"))
                .unwrap()
                .unwrap()
                .title(),
            "Backed up"
        );
        cleanup();
    }
}
