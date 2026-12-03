//! Diagnostics for CLI paths, environment, and repository resolution.

use std::env;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::Context;
use repository_state_store_sqlite::diagnostics::{self, StatusCounts, StoreDiagnostics};
use serde::Serialize;

use crate::config;
use crate::output::write_stdout;
use crate::repository::{self, RepositoryDiagnostics};

/// Complete output of `repository-state diag`.
#[derive(Debug, Serialize)]
pub struct DiagReport {
    /// CLI package version.
    pub version: &'static str,
    /// Overall status: `ok` or `warnings`.
    pub status: &'static str,
    /// Path to the running executable.
    pub executable: Option<PathBuf>,
    /// Current working directory.
    pub current_dir: Option<PathBuf>,
    /// Repository start path used for resolution.
    pub repo_start: PathBuf,
    /// Repository discovery paths and result.
    pub repository: RepositoryDiagnostics,
    /// Database path and file status.
    pub database: DatabaseDiagnostics,
    /// Per-user config path, load status, and resolved embedding settings.
    pub config: config::ConfigDiagnostics,
    /// Native store record and repository summary.
    pub store: Option<StoreDiagnostics>,
    /// Why store diagnostics are unavailable.
    pub store_error: Option<String>,
    /// Relevant environment variables.
    pub environment: EnvironmentDiagnostics,
}

/// Database path and file status.
#[derive(Debug, Serialize)]
pub struct DatabaseDiagnostics {
    /// Resolved database path.
    pub path: Option<PathBuf>,
    /// Why the default database path could not be resolved.
    pub path_error: Option<String>,
    /// Whether the database file exists.
    pub exists: bool,
    /// Database file size in bytes.
    pub size_bytes: Option<u64>,
    /// Why database metadata could not be read.
    pub size_bytes_error: Option<String>,
    /// Database parent directory.
    pub parent: Option<PathBuf>,
    /// Whether the parent directory exists and is a directory.
    pub parent_exists: bool,
    /// Whether the SQLite WAL sidecar exists.
    pub wal_exists: bool,
    /// Whether the SQLite shared-memory sidecar exists.
    pub shm_exists: bool,
}

/// Environment variables that affect CLI path resolution.
#[derive(Debug, Serialize)]
pub struct EnvironmentDiagnostics {
    /// Configured `XDG_STATE_HOME`.
    pub xdg_state_home: Option<PathBuf>,
    /// Configured `HOME`.
    pub home: Option<PathBuf>,
}

/// Runs the diagnostic command.
pub fn run(repo: Option<PathBuf>, db: Option<PathBuf>, json: bool) -> anyhow::Result<()> {
    let report = build_report(repo, db)?;
    let output = if json {
        serde_json::to_string_pretty(&report).context("serialize diagnostics")?
    } else {
        human_report(&report)
    };
    write_stdout(&output)
}

fn build_report(repo: Option<PathBuf>, db: Option<PathBuf>) -> anyhow::Result<DiagReport> {
    let current_dir = env::current_dir().ok();
    let repo_start = repo
        .or_else(|| current_dir.clone())
        .unwrap_or_else(|| PathBuf::from("."));
    let repository = repository::diagnose_local_repository(&repo_start);
    let config_diagnostics = config::diagnose();
    let database = match db {
        Some(path) => DatabaseDiagnostics::from_path(Some(path), None),
        None => match config::default_state_database_path() {
            Ok(path) => DatabaseDiagnostics::from_path(Some(path), None),
            Err(error) => DatabaseDiagnostics::from_path(None, Some(error.to_string())),
        },
    };
    let (store, store_error) = match database.path.as_deref() {
        Some(path) if database.exists => match diagnostics::diagnose(path) {
            Ok(store) => (Some(store), None),
            Err(error) => (None, Some(error.to_string())),
        },
        Some(_) => (None, Some("database does not exist".to_owned())),
        None => (None, Some("database path is unavailable".to_owned())),
    };
    let status = if repository.repository_key.is_some()
        && database.path.is_some()
        && (!database.exists || store.is_some())
        && config_diagnostics.path_error.is_none()
        && config_diagnostics.error.is_none()
    {
        "ok"
    } else {
        "warnings"
    };
    Ok(DiagReport {
        version: env!("CARGO_PKG_VERSION"),
        status,
        executable: env::current_exe().ok(),
        current_dir,
        repo_start,
        repository,
        database,
        config: config_diagnostics,
        store,
        store_error,
        environment: EnvironmentDiagnostics {
            xdg_state_home: env::var_os("XDG_STATE_HOME").map(PathBuf::from),
            home: env::var_os("HOME").map(PathBuf::from),
        },
    })
}

impl DatabaseDiagnostics {
    fn from_path(path: Option<PathBuf>, path_error: Option<String>) -> Self {
        let Some(path) = path else {
            return Self {
                path: None,
                path_error,
                exists: false,
                size_bytes: None,
                size_bytes_error: None,
                parent: None,
                parent_exists: false,
                wal_exists: false,
                shm_exists: false,
            };
        };
        let (exists, size_bytes, size_bytes_error) = match std::fs::metadata(&path) {
            Ok(metadata) => (true, Some(metadata.len()), None),
            Err(error) => (false, None, Some(error.to_string())),
        };
        let parent = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .map(Path::to_path_buf);
        Self {
            path: Some(path.clone()),
            path_error,
            exists,
            size_bytes,
            size_bytes_error,
            parent_exists: parent.as_deref().is_some_and(Path::is_dir),
            parent,
            wal_exists: sidecar_exists(&path, "-wal"),
            shm_exists: sidecar_exists(&path, "-shm"),
        }
    }
}

fn sidecar_exists(path: &Path, suffix: &str) -> bool {
    sidecar_path(path, suffix).exists()
}

fn sidecar_path(path: &Path, suffix: &str) -> PathBuf {
    let mut value = path.as_os_str().to_owned();
    value.push(suffix);
    PathBuf::from(value)
}

fn human_report(report: &DiagReport) -> String {
    let mut output = String::new();
    let _ = writeln!(output, "repository-state {}", report.version);
    let _ = writeln!(output, "status: {}", report.status);
    let _ = writeln!(
        output,
        "executable: {}",
        display_path(report.executable.as_deref())
    );
    let _ = writeln!(
        output,
        "current_dir: {}",
        display_path(report.current_dir.as_deref())
    );
    let _ = writeln!(
        output,
        "XDG_STATE_HOME: {}",
        display_path(report.environment.xdg_state_home.as_deref())
    );
    let _ = writeln!(
        output,
        "HOME: {}",
        display_path(report.environment.home.as_deref())
    );
    let _ = writeln!(
        output,
        "config_path: {}",
        display_path(report.config.path.as_deref())
    );
    let _ = writeln!(
        output,
        "config_path_error: {}",
        report.config.path_error.as_deref().unwrap_or("<none>")
    );
    let _ = writeln!(output, "config_exists: {}", report.config.exists);
    let _ = writeln!(
        output,
        "include_terminal: {}",
        report.config.include_terminal
    );
    let _ = writeln!(
        output,
        "config_error: {}",
        report.config.error.as_deref().unwrap_or("<none>")
    );
    if let Some(embedding) = &report.config.embedding {
        let _ = writeln!(output, "embedding_endpoint: {}", embedding.endpoint);
        let _ = writeln!(output, "embedding_model: {}", embedding.model);
        let _ = writeln!(output, "embedding_dimension: {}", embedding.dimension.get());
        let _ = writeln!(output, "embedding_normalize: {}", embedding.normalize);
        let _ = writeln!(
            output,
            "embedding_chunk_max_bytes: {}",
            embedding.chunk_max_bytes
        );
        let _ = writeln!(output, "embedding_batch_size: {}", embedding.batch_size);
        let _ = writeln!(output, "embedding_threads: {}", embedding.threads);
    } else {
        let _ = writeln!(output, "embedding: <none>");
    }
    if let Some(reranker) = &report.config.reranker {
        let _ = writeln!(output, "reranker_endpoint: {}", reranker.endpoint);
        let _ = writeln!(output, "reranker_model: {}", reranker.model);
        let _ = writeln!(output, "reranker_candidates: {}", reranker.candidates);
        let _ = writeln!(
            output,
            "reranker_max_document_bytes: {}",
            reranker.max_document_bytes
        );
    } else {
        let _ = writeln!(output, "reranker: <none>");
    }
    let _ = writeln!(
        output,
        "repo_start: {}",
        display_path(Some(&report.repo_start))
    );
    let _ = writeln!(
        output,
        "repo_search_start: {}",
        display_path(Some(&report.repository.search_start))
    );
    let _ = writeln!(
        output,
        "repo_canonical_start: {}",
        display_path(report.repository.canonical_start.as_deref())
    );
    let _ = writeln!(
        output,
        "jj_git_root: {}",
        display_path(report.repository.jj_git_root.as_deref())
    );
    let _ = writeln!(
        output,
        "git_common_dir: {}",
        display_path(report.repository.git_common_dir.as_deref())
    );
    let _ = writeln!(
        output,
        "origin_url: {}",
        report.repository.origin_url.as_deref().unwrap_or("<none>")
    );
    let _ = writeln!(
        output,
        "origin_source: {}",
        report
            .repository
            .origin_source
            .map(|source| source.to_string())
            .unwrap_or_else(|| "<none>".to_owned())
    );
    let _ = writeln!(
        output,
        "canonical_origin_url: {}",
        report
            .repository
            .canonical_origin_url
            .as_deref()
            .unwrap_or("<none>")
    );
    let _ = writeln!(
        output,
        "repository_identity_path: {}",
        display_path(report.repository.identity_path.as_deref())
    );
    let _ = writeln!(
        output,
        "repository_key_source: {}",
        report.repository.key_source
    );
    let _ = writeln!(
        output,
        "repository_key_material: {}",
        report
            .repository
            .key_material
            .as_deref()
            .unwrap_or("<none>")
    );
    let _ = writeln!(
        output,
        "repository_path_key: {}",
        report
            .repository
            .path_key
            .as_ref()
            .map(ToString::to_string)
            .unwrap_or_else(|| "<unavailable>".to_owned())
    );
    let _ = writeln!(
        output,
        "repository_origin_key: {}",
        report
            .repository
            .origin_key
            .as_ref()
            .map(ToString::to_string)
            .unwrap_or_else(|| "<unavailable>".to_owned())
    );
    let _ = writeln!(
        output,
        "repository_key: {}",
        report
            .repository
            .repository_key
            .as_ref()
            .map(ToString::to_string)
            .unwrap_or_else(|| "<unavailable>".to_owned())
    );
    let _ = writeln!(
        output,
        "repository_error: {}",
        report.repository.error.as_deref().unwrap_or("<none>")
    );
    let _ = writeln!(
        output,
        "database_path: {}",
        display_path(report.database.path.as_deref())
    );
    let _ = writeln!(
        output,
        "database_path_error: {}",
        report.database.path_error.as_deref().unwrap_or("<none>")
    );
    let _ = writeln!(output, "database_exists: {}", report.database.exists);
    let _ = writeln!(
        output,
        "database_size_bytes: {}",
        report
            .database
            .size_bytes
            .map(|value| value.to_string())
            .unwrap_or_else(|| report
                .database
                .size_bytes_error
                .as_ref()
                .map(|error| format!("<unavailable: {error}>"))
                .unwrap_or_else(|| "<unavailable>".to_owned()))
    );
    let _ = writeln!(
        output,
        "database_parent: {}",
        display_path(report.database.parent.as_deref())
    );
    let _ = writeln!(
        output,
        "database_parent_exists: {}",
        report.database.parent_exists
    );
    let _ = writeln!(
        output,
        "database_wal_exists: {}",
        report.database.wal_exists
    );
    let _ = writeln!(
        output,
        "database_shm_exists: {}",
        report.database.shm_exists
    );
    if let Some(store) = &report.store {
        let _ = writeln!(output, "known_repositories: {}", store.repositories.len());
        for repository in &store.repositories {
            let superseded_by = repository
                .superseded_by
                .map(|value| value.to_string())
                .unwrap_or_else(|| "<none>".to_owned());
            let _ = writeln!(
                output,
                "  repository: id={} key={} origin={} superseded_by={} created_at={} records(todos={}, plans={}, contexts={}, links={})",
                repository.repository_id,
                repository.repository_key,
                repository.origin_url.as_deref().unwrap_or("<none>"),
                superseded_by,
                repository.created_at,
                repository.current_records.todos,
                repository.current_records.plans,
                repository.current_records.contexts,
                repository.current_records.links,
            );
        }
        let _ = writeln!(
            output,
            "records_current: todos={} plans={} contexts={} links={}",
            store.totals.current.todos,
            store.totals.current.plans,
            store.totals.current.contexts,
            store.totals.current.links,
        );
        let _ = writeln!(
            output,
            "records_revisions: todos={} plans={} contexts={} links={}",
            store.totals.revisions.todos,
            store.totals.revisions.plans,
            store.totals.revisions.contexts,
            store.totals.revisions.links,
        );
        let _ = writeln!(output, "changes: {}", store.changes);
        write_status_line(&mut output, "status_todos", &store.statuses.todos);
        write_status_line(&mut output, "status_plans", &store.statuses.plans);
        write_status_line(&mut output, "status_contexts", &store.statuses.contexts);
        write_status_line(&mut output, "status_links", &store.statuses.links);
    } else {
        let _ = writeln!(
            output,
            "store_error: {}",
            report.store_error.as_deref().unwrap_or("<unknown>")
        );
    }
    output
}

fn write_status_line(output: &mut String, label: &str, counts: &StatusCounts) {
    let _ = writeln!(
        output,
        "{label}: draft={} open={} active={} blocked={} completed={} cancelled={} removed={} skipped={} other={} total={}",
        counts.draft,
        counts.open,
        counts.active,
        counts.blocked,
        counts.completed,
        counts.cancelled,
        counts.removed,
        counts.skipped,
        counts.other,
        counts.total,
    );
}

fn display_path(path: Option<&Path>) -> String {
    path.map(|path| path.display().to_string())
        .unwrap_or_else(|| "<unavailable>".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_path(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "repository-state-diag-{}-{}-{name}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock after epoch")
                .as_nanos()
        ))
    }

    #[test]
    fn database_diagnostics_report_sidecars() {
        let path = temp_path("state.sqlite3");
        let wal = sidecar_path(&path, "-wal");
        let shm = sidecar_path(&path, "-shm");
        std::fs::write(&path, b"db").unwrap();
        std::fs::write(&wal, b"wal").unwrap();
        std::fs::write(&shm, b"shm").unwrap();

        let diagnostics = DatabaseDiagnostics::from_path(Some(path.clone()), None);
        assert!(diagnostics.exists);
        assert_eq!(diagnostics.size_bytes, Some(2));
        assert!(diagnostics.size_bytes_error.is_none());
        assert!(diagnostics.parent_exists);
        assert!(diagnostics.wal_exists);
        assert!(diagnostics.shm_exists);

        std::fs::remove_file(path).unwrap();
        std::fs::remove_file(wal).unwrap();
        std::fs::remove_file(shm).unwrap();
    }

    #[test]
    fn missing_database_reports_metadata_error() {
        let path = temp_path("missing.sqlite3");
        let diagnostics = DatabaseDiagnostics::from_path(Some(path), None);
        assert!(!diagnostics.exists);
        assert_eq!(diagnostics.size_bytes, None);
        assert!(diagnostics.size_bytes_error.is_some());
    }
}
