use clap::Parser;

/// Repository-scoped state for agents and developers.
#[derive(Debug, Parser)]
#[command(name = "repository-state", version, about)]
struct Cli {}

fn main() {
    Cli::parse();
}
