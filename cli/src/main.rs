use std::path::PathBuf;

use clap::{Args, Parser, Subcommand};
use repository_state::{
    bootstrap, context, diag, history, links, plan, repository_command, telemetry, todo, vector_cli,
};

/// Repository-scoped state for agents and developers.
#[derive(Debug, Parser)]
#[command(name = "repository-state", version, about)]
struct Cli {
    /// Repository root or child path used for resolution.
    #[arg(long, global = true, value_name = "PATH")]
    repo: Option<PathBuf>,

    /// Database path. Defaults to the configured state path.
    #[arg(long, global = true, value_name = "PATH")]
    db: Option<PathBuf>,

    /// Emit JSON instead of human-readable output.
    #[arg(long, global = true)]
    json: bool,

    /// List records from every known repository.
    #[arg(long, global = true)]
    all_repos: bool,

    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Diagnose CLI configuration, paths, and repository resolution.
    Diag,
    /// List repositories known to the state database.
    Repository(repository_command::RepositoryArgs),
    /// List links for the selected repository.
    Links(links::LinksArgs),
    /// Show revision history for a record.
    History(history::HistoryArgs),
    /// Return bounded startup state for the selected repository and owner.
    Bootstrap(bootstrap::BootstrapArgs),
    /// Update the semantic vector index incrementally.
    Update,
    /// Rebuild the semantic vector index.
    Reindex,
    /// Search indexed records by semantic similarity.
    Search(vector_cli::SearchArgs),
    /// Inspect the semantic vector index.
    Vector(vector_cli::VectorArgs),
    /// List or inspect context topics for the selected repository.
    Context(ContextArgs),
    /// List or inspect plans for the selected repository.
    #[command(alias = "plan")]
    Plans(PlanArgs),
    /// List or inspect todos for the selected repository.
    Todo(TodoArgs),
}

#[derive(Debug, Args)]
struct ContextArgs {
    #[command(subcommand)]
    command: context::ContextCommand,
}

#[derive(Debug, Args)]
struct PlanArgs {
    #[command(subcommand)]
    command: Option<plan::PlanCommand>,
}

#[derive(Debug, Args)]
struct TodoArgs {
    #[command(subcommand)]
    command: Option<todo::TodoCommand>,
}

fn main() -> anyhow::Result<()> {
    telemetry::init();
    run(Cli::parse())
}

fn run(cli: Cli) -> anyhow::Result<()> {
    if cli.all_repos && cli.repo.is_some() {
        anyhow::bail!("--repo and --all-repos cannot be combined");
    }
    match cli.command {
        Command::Diag => diag::run(cli.repo, cli.db, cli.json),
        Command::Repository(args) => repository_command::run(cli.db, cli.json, args.command),
        Command::Links(args) => links::run(cli.repo, cli.db, cli.json, cli.all_repos, args.command),
        Command::History(args) => history::run(cli.repo, cli.db, cli.json, cli.all_repos, args),
        Command::Bootstrap(args) => bootstrap::run(cli.repo, cli.db, cli.all_repos, args),
        Command::Update => vector_cli::run_update(cli.repo, cli.db, cli.all_repos, cli.json),
        Command::Reindex => vector_cli::run_reindex(cli.repo, cli.db, cli.all_repos, cli.json),
        Command::Search(args) => {
            vector_cli::run_search(cli.repo, cli.db, cli.all_repos, cli.json, args)
        }
        Command::Vector(args) => vector_cli::run_vector(cli.db, cli.json, args),
        Command::Context(args) => {
            context::run(cli.repo, cli.db, cli.json, cli.all_repos, args.command)
        }
        Command::Plans(args) => plan::run(cli.repo, cli.db, cli.json, cli.all_repos, args.command),
        Command::Todo(args) => todo::run(cli.repo, cli.db, cli.json, cli.all_repos, args.command),
    }
}
