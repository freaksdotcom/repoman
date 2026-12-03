use std::path::PathBuf;

use clap::{Args, Parser, Subcommand};
use repository_state::{bootstrap, context, diag, links, plan, repository_command, todo};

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
    /// Return bounded startup state for the selected repository and owner.
    Bootstrap(bootstrap::BootstrapArgs),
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
        Command::Bootstrap(args) => bootstrap::run(cli.repo, cli.db, cli.all_repos, args),
        Command::Context(args) => {
            context::run(cli.repo, cli.db, cli.json, cli.all_repos, args.command)
        }
        Command::Plans(args) => plan::run(cli.repo, cli.db, cli.json, cli.all_repos, args.command),
        Command::Todo(args) => todo::run(cli.repo, cli.db, cli.json, cli.all_repos, args.command),
    }
}
