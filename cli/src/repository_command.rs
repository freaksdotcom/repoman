//! `repository-state repository` command.

use std::fmt::Write as _;
use std::path::PathBuf;

use anyhow::Context;
use clap::{Args, Subcommand};
use repository_state_store_sqlite::diagnostics::{self, KnownRepository};

use crate::output::write_stdout;
use crate::store::existing_database_path;

/// Repository subcommands.
#[derive(Debug, Args)]
pub struct RepositoryArgs {
    #[command(subcommand)]
    pub command: RepositoryCommand,
}

/// Commands for inspecting known repositories.
#[derive(Debug, Subcommand)]
pub enum RepositoryCommand {
    /// List every repository known to the state database.
    List(ListArgs),
}

/// Arguments for `repository list`.
#[derive(Debug, Args, Default)]
pub struct ListArgs {}

/// Runs a repository subcommand.
pub fn run(db: Option<PathBuf>, json: bool, command: RepositoryCommand) -> anyhow::Result<()> {
    match command {
        RepositoryCommand::List(args) => list(db, json, args),
    }
}

fn list(db: Option<PathBuf>, json: bool, _args: ListArgs) -> anyhow::Result<()> {
    let database_path = existing_database_path(db)?;
    let mut repositories = diagnostics::diagnose(&database_path)
        .with_context(|| format!("diagnose database {}", database_path.display()))?
        .repositories;
    repositories.sort_by(|left, right| left.repository_key.cmp(&right.repository_key));
    if json {
        write_stdout(&serde_json::to_string_pretty(&repositories)?)
    } else {
        write_stdout(&human_list(&repositories))
    }
}

fn human_list(repositories: &[KnownRepository]) -> String {
    if repositories.is_empty() {
        return "No known repositories.\n".to_owned();
    }
    let mut output = String::new();
    for repository in repositories {
        let origin = repository.origin_url.as_deref().unwrap_or("-");
        let superseded = repository
            .superseded_by
            .map(|id| format!("  superseded_by={id}"))
            .unwrap_or_default();
        let _ = writeln!(
            output,
            "{}  id={}  origin={origin}  records(todos={}, plans={}, contexts={}, links={}){superseded}",
            repository.repository_key,
            repository.repository_id,
            repository.current_records.todos,
            repository.current_records.plans,
            repository.current_records.contexts,
            repository.current_records.links,
        );
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;
    use repository_state_store_sqlite::diagnostics::RecordCounts;

    fn repository(key: &str, origin: Option<&str>) -> KnownRepository {
        KnownRepository {
            repository_id: 1,
            repository_key: key.to_owned(),
            origin_url: origin.map(ToOwned::to_owned),
            superseded_by: None,
            created_at: "2026-01-01T00:00:00Z".to_owned(),
            current_records: RecordCounts {
                todos: 2,
                plans: 1,
                contexts: 3,
                links: 4,
            },
        }
    }

    #[test]
    fn human_list_includes_identity_and_counts() {
        let output = human_list(&[repository("abc123", Some("github.com/owner/repo"))]);
        assert!(output.contains("abc123"));
        assert!(output.contains("origin=github.com/owner/repo"));
        assert!(output.contains("todos=2, plans=1, contexts=3, links=4"));
    }

    #[test]
    fn empty_list_reports_no_repositories() {
        assert_eq!(human_list(&[]), "No known repositories.\n");
    }
}
