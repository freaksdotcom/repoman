//! Shared command output helpers.

use std::io::{self, Write};

/// Writes one command result to stdout, treating a closed pipe as success.
pub fn write_stdout(value: &str) -> anyhow::Result<()> {
    let mut stdout = io::stdout().lock();
    let result = if value.ends_with('\n') {
        write!(stdout, "{value}")
    } else {
        writeln!(stdout, "{value}")
    };
    match result {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::BrokenPipe => Ok(()),
        Err(error) => Err(error.into()),
    }
}
