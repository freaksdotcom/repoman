mod archive;
mod error;
mod mapping;
mod markdown;

use std::path::PathBuf;

use clap::Parser;

use crate::archive::ImportedArchive;
use crate::error::ImportError;

fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), ImportError> {
    let options = Options::parse();
    let source = options.source.unwrap_or_else(default_source);
    let archive = archive::read_path(&source)?;
    if options.json {
        println!("{}", serde_json::to_string_pretty(&archive)?);
    } else {
        print_summary(&archive);
    }
    Ok(())
}

/// Reads a legacy MemPalace logstream into repository-state domain objects.
#[derive(Debug, Parser)]
#[command(name = "legacy-importer", version)]
struct Options {
    /// Palace directory containing logstream.sqlite3, or a direct database file.
    #[arg(long, value_name = "PATH")]
    source: Option<PathBuf>,
    /// Print the imported objects as JSON.
    #[arg(long)]
    json: bool,
}

fn default_source() -> PathBuf {
    let home = std::env::var_os("HOME").unwrap_or_default();
    PathBuf::from(home).join(".mempalace/palace.pre-rebuild-20261105-144627")
}

fn print_summary(archive: &ImportedArchive) {
    println!("source: {}", archive.source);
    println!(
        "events: {} (todo {}, plan {}, context {}, other {})",
        archive.event_count,
        archive.todo_events,
        archive.plan_events,
        archive.context_events,
        archive.other_events
    );
    println!("repositories: {}", archive.repositories.len());
    println!("changes: {}", archive.changes.len());
    println!(
        "todos: {} snapshots, {} records",
        archive.todos.len(),
        archive.todo_record_count()
    );
    println!(
        "plans: {} snapshots, {} records",
        archive.plans.len(),
        archive.plan_record_count()
    );
    println!(
        "contexts: {} snapshots, {} records",
        archive.contexts.len(),
        archive.context_record_count()
    );
    println!("links: {}", archive.links.len());
}
