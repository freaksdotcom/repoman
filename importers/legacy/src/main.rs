mod archive;
mod error;
mod mapping;
mod markdown;
mod persist;
mod store;

use std::io::{self, Write};
use std::path::PathBuf;

use clap::Parser;
use serde::Serialize;

use crate::archive::{ImportOptions, ImportedArchive, ImportedRecord, Selection};
use crate::error::ImportError;

fn main() {
    match run() {
        Ok(()) => {}
        // A closed stdout pipe, such as `legacy-importer --json | head`, is a
        // normal early exit rather than an import failure.
        Err(ImportError::Io(error)) if error.kind() == io::ErrorKind::BrokenPipe => {}
        Err(error) => {
            let _ = writeln!(io::stderr(), "error: {error}");
            std::process::exit(1);
        }
    }
}

fn run() -> Result<(), ImportError> {
    let options = Options::parse();
    let selection = options.selection();
    let source = options.source.unwrap_or_else(default_source);
    let import_options = ImportOptions {
        selection,
        include_original: options.compare,
    };
    let archive = archive::read_path(&source, import_options)?;
    let report = match &options.database {
        Some(database) => Some(persist::write_archive(&archive, database)?),
        None => None,
    };
    if options.compare {
        print_compare(&archive, options.json)?;
        if let Some(report) = &report {
            print_import_status(report)?;
        }
    } else if options.json {
        if let Some(report) = &report {
            let output = serde_json::json!({
                "import": report,
                "archive": &archive,
            });
            write_stdout(&serde_json::to_string_pretty(&output)?)?;
        } else {
            write_stdout(&serde_json::to_string_pretty(&archive)?)?;
        }
    } else {
        print_summary(&archive, selection, report.as_ref())?;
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
    /// Show each current record's original legacy event metadata and body
    /// followed by the mapped Rust record.
    #[arg(long)]
    compare: bool,
    /// Write the mapped snapshots and changes into a native SQLite database.
    #[arg(long, value_name = "PATH")]
    database: Option<PathBuf>,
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

fn print_summary(
    archive: &ImportedArchive,
    selection: Selection,
    report: Option<&persist::ImportReport>,
) -> Result<(), ImportError> {
    let mut stdout = io::stdout().lock();
    if let Some(report) = report {
        write_import_status(&mut stdout, report)?;
    }
    writeln!(stdout, "source: {}", archive.source)?;
    writeln!(
        stdout,
        "filter: {}",
        if selection.is_all() {
            "all".to_owned()
        } else {
            selection.labels().join(", ")
        }
    )?;
    writeln!(
        stdout,
        "events: {} (todo {}, plan {}, context {}, other {})",
        archive.event_count,
        archive.todo_events,
        archive.plan_events,
        archive.context_events,
        archive.other_events
    )?;
    writeln!(stdout, "repositories: {}", archive.repositories.len())?;
    writeln!(stdout, "changes: {}", archive.changes.len())?;
    writeln!(
        stdout,
        "todos: {} snapshots, {} records",
        archive.todos.len(),
        archive.todo_record_count()
    )?;
    writeln!(
        stdout,
        "plans: {} snapshots, {} records",
        archive.plans.len(),
        archive.plan_record_count()
    )?;
    writeln!(
        stdout,
        "contexts: {} snapshots, {} records",
        archive.contexts.len(),
        archive.context_record_count()
    )?;
    writeln!(
        stdout,
        "links: {} snapshots, {} distinct, {} live",
        archive.links.len(),
        archive.link_record_count(),
        archive.live_link_count()
    )?;
    Ok(())
}

fn print_import_status(report: &persist::ImportReport) -> Result<(), ImportError> {
    let mut stderr = io::stderr().lock();
    write_import_status(&mut stderr, report)
}

fn write_import_status(
    writer: &mut impl Write,
    report: &persist::ImportReport,
) -> Result<(), ImportError> {
    writeln!(writer, "database: {}", report.database.display())?;
    writeln!(
        writer,
        "imported: {} snapshots, {} changes",
        report.summary.snapshots, report.summary.changes
    )?;
    writeln!(
        writer,
        "repositories touched: {}",
        report.summary.repositories
    )?;
    if report.summary.skipped_snapshots > 0 || report.summary.skipped_changes > 0 {
        writeln!(
            writer,
            "skipped: {} snapshots, {} changes",
            report.summary.skipped_snapshots, report.summary.skipped_changes
        )?;
    }
    Ok(())
}

fn print_compare(archive: &ImportedArchive, json: bool) -> Result<(), ImportError> {
    if json {
        let mut entries = Vec::new();
        append_compare(&mut entries, "todo", &archive.todos)?;
        append_compare(&mut entries, "context", &archive.contexts)?;
        append_compare(&mut entries, "plan", &archive.plans)?;
        append_compare(&mut entries, "link", &archive.links)?;
        write_stdout(&serde_json::to_string_pretty(&entries)?)?;
    } else {
        print_compare_records("todo", &archive.todos)?;
        print_compare_records("context", &archive.contexts)?;
        print_compare_records("plan", &archive.plans)?;
        print_compare_records("link", &archive.links)?;
    }
    Ok(())
}

fn print_compare_records<T: Serialize>(
    kind: &str,
    records: &[ImportedRecord<T>],
) -> Result<(), ImportError> {
    let mut stdout = io::stdout().lock();
    for record in records.iter().filter(|record| record.current) {
        writeln!(stdout, "=== {kind} {} ===", record.repository_key)?;
        writeln!(stdout, "ORIGINAL:")?;
        match &record.original {
            Some(original) => writeln!(stdout, "{}", serde_json::to_string_pretty(original)?)?,
            None => writeln!(stdout, "<not captured>")?,
        }
        writeln!(stdout, "RUST:")?;
        writeln!(stdout, "{}", serde_json::to_string_pretty(&record.record)?)?;
        writeln!(stdout)?;
    }
    Ok(())
}

fn write_stdout(text: &str) -> Result<(), ImportError> {
    let mut stdout = io::stdout().lock();
    stdout.write_all(text.as_bytes())?;
    stdout.write_all(b"\n")?;
    Ok(())
}

fn append_compare<T: Serialize>(
    entries: &mut Vec<serde_json::Value>,
    kind: &str,
    records: &[ImportedRecord<T>],
) -> Result<(), ImportError> {
    for record in records.iter().filter(|record| record.current) {
        entries.push(serde_json::json!({
            "kind": kind,
            "repository_key": &record.repository_key,
            "original": record.original.clone(),
            "record": serde_json::to_value(&record.record)?,
        }));
    }
    Ok(())
}
