use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::domain::{RepositoryId, RepositoryKey};

/// One repository row.
///
/// A superseded row keeps its historical records after a path-key repository is
/// adopted by an existing origin-key repository.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Repository {
    pub repository_id: RepositoryId,
    pub repository_key: RepositoryKey,
    pub origin_url: Option<String>,
    pub superseded_by: Option<RepositoryId>,
    pub created_at: DateTime<Utc>,
}

impl Repository {
    /// Returns true when reads should resolve this key to another repository.
    pub fn is_superseded(&self) -> bool {
        self.superseded_by.is_some()
    }
}
