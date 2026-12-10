//! Shared command output helpers.

use std::fmt::Write as _;
use std::io::{self, Write};

use repository_state_domain::ChangeAction;
use repository_state_store_sqlite::RecordHistoryEntry;

/// Writes one command result to stdout, treating a closed pipe as success.
pub fn write_stdout(value: &str) -> anyhow::Result<()> {
    write_stream(io::stdout().lock(), value)
}

/// Writes one progress line to stderr, treating a closed pipe as success.
pub fn write_stderr(value: &str) -> anyhow::Result<()> {
    write_stream(io::stderr().lock(), value)
}

/// Formats record history as one line per revision.
pub fn format_history(entries: &[RecordHistoryEntry]) -> String {
    let mut output = String::new();
    for entry in entries {
        let action = entry.action.as_ref().map_or("-", ChangeAction::as_str);
        let status = entry
            .terminal_reason
            .map_or(entry.status.as_str(), |reason| reason.as_str());
        let _ = writeln!(
            output,
            "{}  {}  {}  {}  {}",
            entry.revision.get(),
            action,
            status,
            entry.updated_at.to_rfc3339(),
            entry.title
        );
    }
    output
}

fn write_stream(mut stream: impl Write, value: &str) -> anyhow::Result<()> {
    let result = if value.ends_with('\n') {
        write!(stream, "{value}")
    } else {
        writeln!(stream, "{value}")
    };
    match result {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::BrokenPipe => Ok(()),
        Err(error) => Err(error.into()),
    }
}
