mod archive;
mod error;
mod mapping;
mod markdown;

use std::path::PathBuf;

use crate::archive::ImportedArchive;
use crate::error::ImportError;

fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), ImportError> {
    let options = Options::parse(std::env::args().skip(1))?;
    if options.help {
        print_usage();
        return Ok(());
    }
    let source = options.source.unwrap_or_else(default_source);
    let archive = archive::read_path(&source)?;
    if options.json {
        println!("{}", serde_json::to_string_pretty(&archive)?);
    } else {
        print_summary(&archive);
    }
    Ok(())
}

struct Options {
    source: Option<PathBuf>,
    json: bool,
    help: bool,
}

impl Options {
    fn parse<I>(mut args: I) -> Result<Self, ImportError>
    where
        I: Iterator<Item = String>,
    {
        let mut options = Self {
            source: None,
            json: false,
            help: false,
        };
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--source" => {
                    let value = args
                        .next()
                        .ok_or_else(|| ImportError::invalid("cli", "--source requires a path"))?;
                    options.source = Some(PathBuf::from(value));
                }
                "--json" => options.json = true,
                "--help" | "-h" => options.help = true,
                other => {
                    return Err(ImportError::invalid(
                        "cli",
                        format!("unknown argument {other:?}"),
                    ));
                }
            }
        }
        Ok(options)
    }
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

fn print_usage() {
    println!("usage: legacy-importer [--source PATH] [--json]");
    println!("PATH may be a palace directory containing logstream.sqlite3 or a database file.");
}
