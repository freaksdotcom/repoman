//! Storage implementations for repository state.

pub mod import;
mod interface;
pub mod sqlite;

pub use import::{ImportChange, ImportSnapshot, ImportSummary};
pub use interface::{RecordFilter, RecordStore, SearchHit};
pub use sqlite::{SqliteStore, SqliteStoreError};
