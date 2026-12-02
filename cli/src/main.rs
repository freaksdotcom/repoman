use std::path::PathBuf;

use clap::{Args, Parser, Subcommand};
use repository_state::diag;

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

fn main() -> anyhow::Result<()> {
    run(Cli::parse())
}

fn run(cli: Cli) -> anyhow::Result<()> {
    match cli.command {
        Command::Diag(args) => diag::run(args.repo, args.db, args.json),
    }
}
