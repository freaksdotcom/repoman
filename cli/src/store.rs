//! Shared CLI store-opening and repository-resolution helpers.

use std::path::PathBuf;

use anyhow::{Context, anyhow, bail};
use repository_state_domain::RepositoryKey;
use repository_state_store_sqlite::SqliteStore;

use crate::config;
use crate::repository;

/// Repository key and shared checkout path selected for a CLI invocation.
pub struct ResolvedRepository {
    /// Durable repository key used by the store.
    pub key: RepositoryKey,
    /// Shared checkout path used to derive the fallback key.
    pub root: PathBuf,
}

/// Opens an existing state database, returning the store and resolved path.
pub fn open_existing(db: Option<PathBuf>) -> anyhow::Result<(SqliteStore, PathBuf)> {
    let database_path = existing_database_path(db)?;
    let store = SqliteStore::open(&database_path)
        .with_context(|| format!("open database {}", database_path.display()))?;
    Ok((store, database_path))
}

/// Resolves an existing state database path without opening it.
pub fn existing_database_path(db: Option<PathBuf>) -> anyhow::Result<PathBuf> {
    let database_path = match db {
        Some(path) => path,
        None => config::default_state_database_path()?,
    };
    if !database_path.exists() {
        bail!(
            "database does not exist at {}; run repository-state init",
            database_path.display()
        );
    }
    Ok(database_path)
}

/// Resolves the repository key and shared checkout path for a CLI invocation.
pub fn resolve_repository(repo: Option<PathBuf>) -> anyhow::Result<ResolvedRepository> {
    let start = repo
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| PathBuf::from("."));
    let diagnostics = repository::diagnose_local_repository(&start);
    let key = diagnostics.repository_key.ok_or_else(|| {
        anyhow!(
            "could not resolve repository key: {}",
            diagnostics.error.as_deref().unwrap_or("unknown error")
        )
    })?;
    let root = diagnostics
        .identity_path
        .or(diagnostics.canonical_start)
        .unwrap_or(start);
    Ok(ResolvedRepository { key, root })
}

/// Resolves only the repository key for a CLI invocation.
pub fn resolve_repository_key(repo: Option<PathBuf>) -> anyhow::Result<RepositoryKey> {
    Ok(resolve_repository(repo)?.key)
}
