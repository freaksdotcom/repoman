//! CLI configuration paths.

use std::ffi::OsString;
use std::path::PathBuf;

use thiserror::Error;

/// Reasons the default state path cannot be resolved.
#[derive(Debug, Error)]
pub enum ConfigError {
    /// Neither `XDG_STATE_HOME` nor `HOME` is set.
    #[error("XDG_STATE_HOME and HOME are unset; pass --db PATH")]
    StateHomeUnavailable,
}

/// Returns the default SQLite database path.
///
/// `XDG_STATE_HOME` takes precedence. Otherwise the path is relative to
/// `$HOME/.local/state`.
pub fn default_state_database_path() -> Result<PathBuf, ConfigError> {
    state_database_path(std::env::var_os("XDG_STATE_HOME"), std::env::var_os("HOME"))
}

/// Resolves the state database path from explicit environment values.
pub fn state_database_path(
    xdg_state_home: Option<OsString>,
    home: Option<OsString>,
) -> Result<PathBuf, ConfigError> {
    let base = match xdg_state_home.filter(|value| !value.is_empty()) {
        Some(path) => PathBuf::from(path),
        None => match home.filter(|value| !value.is_empty()) {
            Some(path) => PathBuf::from(path).join(".local/state"),
            None => return Err(ConfigError::StateHomeUnavailable),
        },
    };
    Ok(base.join("repository-state/state.sqlite3"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefers_xdg_state_home() {
        let path = state_database_path(Some("/tmp/state".into()), Some("/home/user".into()))
            .expect("path resolves");
        assert_eq!(
            path,
            PathBuf::from("/tmp/state/repository-state/state.sqlite3")
        );
    }

    #[test]
    fn falls_back_to_home() {
        let path = state_database_path(None, Some("/home/user".into())).expect("path resolves");
        assert_eq!(
            path,
            PathBuf::from("/home/user/.local/state/repository-state/state.sqlite3")
        );
    }

    #[test]
    fn ignores_empty_environment_values() {
        let path =
            state_database_path(Some("".into()), Some("/home/user".into())).expect("path resolves");
        assert_eq!(
            path,
            PathBuf::from("/home/user/.local/state/repository-state/state.sqlite3")
        );
    }

    #[test]
    fn reports_when_no_state_home_is_set() {
        assert!(matches!(
            state_database_path(Some("".into()), Some("".into())),
            Err(ConfigError::StateHomeUnavailable)
        ));
    }
}
