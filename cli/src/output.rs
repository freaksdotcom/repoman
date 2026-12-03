//! Shared command output helpers.

use std::io::{self, Write};

/// Writes one command result to stdout, treating a closed pipe as success.
pub fn write_stdout(value: &str) -> anyhow::Result<()> {
    write_stream(io::stdout().lock(), value)
}

/// Writes one progress line to stderr, treating a closed pipe as success.
pub fn write_stderr(value: &str) -> anyhow::Result<()> {
    write_stream(io::stderr().lock(), value)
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
