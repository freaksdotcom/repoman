use std::path::PathBuf;

use clap::{Args, Parser, Subcommand};
use repository_state::{diag, todo};

/// Repository-scoped state for agents and developers.
#[derive(Debug, Parser)]
#[command(name = "repository-state", version, about)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Diagnose CLI configuration, paths, and repository resolution.
    Diag(DiagArgs),
    /// List or inspect todos for the selected repository.
    Todo(TodoArgs),
}

#[derive(Debug, Args)]
struct DiagArgs {
    /// Repository root or child path used for resolution.
    #[arg(long, value_name = "PATH")]
    repo: Option<PathBuf>,

    /// Database path. Defaults to the configured state path.
    #[arg(long, value_name = "PATH")]
    db: Option<PathBuf>,

    /// Emit JSON instead of human-readable output.
    #[arg(long)]
    json: bool,
}

#[derive(Debug, Args)]
struct TodoArgs {
    /// Repository root or child path used for resolution.
    #[arg(long, global = true, value_name = "PATH")]
    repo: Option<PathBuf>,

    /// Database path. Defaults to the configured state path.
    #[arg(long, global = true, value_name = "PATH")]
    db: Option<PathBuf>,

    /// Emit JSON instead of human-readable output.
    #[arg(long, global = true)]
    json: bool,

    #[command(subcommand)]
    command: Option<todo::TodoCommand>,
}

fn main() -> anyhow::Result<()> {
    run(Cli::parse())
}

fn run(cli: Cli) -> anyhow::Result<()> {
    match cli.command {
        Command::Diag(args) => diag::run(args.repo, args.db, args.json),
        Command::Todo(args) => todo::run(args.repo, args.db, args.json, args.command),
    }
}
