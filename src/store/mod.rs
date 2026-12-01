//! Storage implementations for repository state.

pub mod sqlite;

pub use sqlite::{SqliteStore, SqliteStoreError};
