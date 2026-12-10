//! Interprocess lock for provider-backed index runs.

use std::fs::{File, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};

/// Exclusive lock held for the full provider and write phase of an index run.
pub struct IndexLock {
    _file: File,
}

impl IndexLock {
    /// Acquires the database index lock without waiting.
    pub fn acquire(database_path: &Path) -> anyhow::Result<Self> {
        let lock_base = database_path
            .canonicalize()
            .unwrap_or_else(|_| database_path.to_path_buf());
        let path = lock_path(&lock_base);
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .mode(0o600)
            .open(&path)
            .with_context(|| format!("open index lock {}", path.display()))?;
        let result = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if result != 0 {
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::WouldBlock {
                bail!(
                    "state-store-busy: another index run is active ({})",
                    path.display()
                );
            }
            return Err(error).with_context(|| format!("acquire index lock {}", path.display()));
        }
        Ok(Self { _file: file })
    }
}

fn lock_path(database_path: &Path) -> PathBuf {
    let file_name = database_path
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("state.sqlite3");
    database_path.with_file_name(format!("{file_name}.index.lock"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lock_is_exclusive_and_released_on_drop() {
        let database = std::env::temp_dir().join(format!(
            "repository-state-lock-{}-{}.sqlite3",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let path = lock_path(&database);
        let _ = std::fs::remove_file(&path);

        let first = IndexLock::acquire(&database).unwrap();
        assert!(IndexLock::acquire(&database).is_err());
        drop(first);
        assert!(IndexLock::acquire(&database).is_ok());
        let _ = std::fs::remove_file(path);
    }
}
