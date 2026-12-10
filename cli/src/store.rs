//! Shared CLI store-opening and repository-resolution helpers.

use std::path::PathBuf;

use anyhow::{Context, anyhow, bail};
use repository_state_domain::RepositoryKey;
use repository_state_store_sqlite::SqliteStore;

use crate::config;
use crate::record_ref::{
    QualifiedReference, ReferenceKind, ReferenceTarget, ResolvedReference, parse_record_ref,
};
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

/// Resolves the repository named by a parsed reference, or the selected repository.
pub fn resolve_reference_repository(
    repo: Option<PathBuf>,
    reference: &QualifiedReference,
) -> anyhow::Result<RepositoryKey> {
    if let Some(key) = &reference.repository {
        if let Some(path) = repo {
            let selected = resolve_repository_key(Some(path))?;
            if &selected != key {
                bail!(
                    "--repo selects {} but the reference names {}",
                    selected.as_str(),
                    key.as_str()
                );
            }
        }
        return Ok(key.clone());
    }
    resolve_repository_key(repo)
}

/// Resolves a record reference to its repository and typed target.
pub fn resolve_reference(repo: Option<PathBuf>, value: &str) -> anyhow::Result<ResolvedReference> {
    let reference = parse_record_ref(value)?;
    let repository = resolve_reference_repository(repo, &reference)?;
    Ok(ResolvedReference {
        repository,
        target: reference.target,
    })
}

/// Resolves one record reference to its repository and bare ID.
pub fn resolve_record_target(
    repo: Option<PathBuf>,
    value: &str,
    expected: ReferenceKind,
) -> anyhow::Result<(RepositoryKey, String)> {
    let expected_domain = expected
        .domain()
        .ok_or_else(|| anyhow!("link references are not valid here"))?;
    let reference = resolve_reference(repo, value)?;
    match reference.target {
        ReferenceTarget::Record(record) if record.domain == expected_domain => {
            Ok((reference.repository, record.id))
        }
        target => bail!(
            "expected a {} reference, got {}",
            expected.as_str(),
            target.kind().as_str()
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qualified_references_resolve_without_a_working_directory() {
        let (repository, id) =
            resolve_record_target(None, "plan:abc123:p1", ReferenceKind::Plan).unwrap();
        assert_eq!(repository.as_str(), "abc123");
        assert_eq!(id, "p1");
        assert!(resolve_record_target(None, "todo:abc123:p1", ReferenceKind::Plan).is_err());
    }
}
