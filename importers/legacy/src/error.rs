use thiserror::Error;

/// Errors raised while reading and mapping the legacy archive.
#[derive(Debug, Error)]
pub enum ImportError {
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error(transparent)]
    Store(#[from] repository_state_store_sqlite::SqliteStoreError),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid legacy event {event_id}: {message}")]
    Invalid { event_id: String, message: String },
    #[error("repository {key:?} is missing from the archive index")]
    MissingRepository { key: String },
    #[error("legacy eventlog store is read-only")]
    ReadOnly,
}

impl ImportError {
    /// Builds an invalid-event error.
    pub fn invalid(event_id: impl Into<String>, message: impl Into<String>) -> Self {
        Self::Invalid {
            event_id: event_id.into(),
            message: message.into(),
        }
    }
}
