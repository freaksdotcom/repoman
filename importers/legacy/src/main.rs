mod archive;
mod error;
mod mapping;
mod markdown;

use std::path::PathBuf;

use clap::Parser;

use crate::archive::{ImportedArchive, Selection};
use crate::error::ImportError;

fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), ImportError> {
    let options = Options::parse();
    let selection = options.selection();
    let source = options.source.unwrap_or_else(default_source);
    let archive = archive::read_path(&source, selection)?;
    if options.json {
        println!("{}", serde_json::to_string_pretty(&archive)?);
    } else {
        print_summary(&archive, selection);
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
    /// Include todos.
    #[arg(long)]
    todo: bool,
    /// Include context topics.
    #[arg(long)]
    context: bool,
    /// Include plans.
    #[arg(long)]
    plan: bool,
    /// Include links.
    #[arg(long)]
    link: bool,
}

impl Options {
    fn selection(&self) -> Selection {
        let all = !self.todo && !self.context && !self.plan && !self.link;
        if all {
            Selection::all()
        } else {
            Selection {
                todo: self.todo,
                context: self.context,
                plan: self.plan,
                link: self.link,
            }
        }
    }
}

fn default_source() -> PathBuf {
    let home = std::env::var_os("HOME").unwrap_or_default();
    PathBuf::from(home).join(".mempalace/palace.pre-rebuild-20261105-144627")
}

fn print_summary(archive: &ImportedArchive, selection: Selection) {
    println!("source: {}", archive.source);
    println!(
        "filter: {}",
        if selection.is_all() {
            "all".to_owned()
        } else {
            selection.labels().join(", ")
        }
    );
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
