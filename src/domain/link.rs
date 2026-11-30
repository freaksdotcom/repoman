use std::fmt;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::domain::{PlanId, RepositoryKey, Revision, Status, TodoId, TopicId};

/// Domain of one endpoint of a link.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkDomain {
    Todo,
    Context,
    Plan,
}

impl LinkDomain {
    /// Returns the stored text form.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Todo => "todo",
            Self::Context => "context",
            Self::Plan => "plan",
        }
    }
}

/// Kind of relationship represented by a link.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkType {
    Tracks,
    InformedBy,
    References,
    Supersedes,
}

impl LinkType {
    /// Returns the stored text form.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Tracks => "tracks",
            Self::InformedBy => "informed_by",
            Self::References => "references",
            Self::Supersedes => "supersedes",
        }
    }

    /// Returns whether the design permits this direction for the link type.
    pub const fn allows(self, source: LinkDomain, target: LinkDomain) -> bool {
        match self {
            Self::Tracks => matches!((source, target), (LinkDomain::Plan, LinkDomain::Todo)),
            Self::InformedBy => matches!(
                (source, target),
                (LinkDomain::Todo | LinkDomain::Plan, LinkDomain::Context)
            ),
            Self::References => true,
            Self::Supersedes => matches!(
                (source, target),
                (LinkDomain::Todo, LinkDomain::Todo)
                    | (LinkDomain::Context, LinkDomain::Context)
                    | (LinkDomain::Plan, LinkDomain::Plan)
            ),
        }
    }
}

/// Typed reference to one record endpoint.
///
/// The `id` is interpreted according to `domain`; it is kept as text because
/// links may point at any of the three record kinds.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct RecordRef {
    pub domain: LinkDomain,
    pub id: String,
}

impl RecordRef {
    /// Builds a record reference.
    pub fn new(domain: LinkDomain, id: impl Into<String>) -> Self {
        Self {
            domain,
            id: id.into(),
        }
    }

    /// Builds a reference to a todo.
    pub fn todo(id: &TodoId) -> Self {
        Self::new(LinkDomain::Todo, id.as_str())
    }

    /// Builds a reference to a context topic.
    pub fn context(id: &TopicId) -> Self {
        Self::new(LinkDomain::Context, id.as_str())
    }

    /// Builds a reference to a plan.
    pub fn plan(id: &PlanId) -> Self {
        Self::new(LinkDomain::Plan, id.as_str())
    }
}

/// Deterministic identifier for a link between two records.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct LinkId(String);

impl LinkId {
    /// Number of leading SHA-256 hex characters retained for a link ID.
    ///
    /// 24 hex characters is 96 bits, matching the repository key width.
    const HEX_LEN: usize = 24;

    /// Derives a link ID from its repository and endpoint tuple.
    ///
    /// The hash input is canonical JSON over the string parts, so the same link
    /// created twice gets the same ID across stores.
    pub fn derive(
        repository_key: &RepositoryKey,
        source: &RecordRef,
        target: &RecordRef,
        link_type: LinkType,
    ) -> Self {
        let parts = [
            repository_key.as_str(),
            source.domain.as_str(),
            source.id.as_str(),
            target.domain.as_str(),
            target.id.as_str(),
            link_type.as_str(),
        ];
        let canonical = serde_json::to_string(&parts).expect("string array serializes");
        let digest = Sha256::digest(canonical.as_bytes());
        let hex = hex::encode(digest);
        Self(hex[..Self::HEX_LEN].to_string())
    }

    /// Returns the identifier as stored.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for LinkId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// One full revision of a link between two records.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Link {
    pub link_id: LinkId,
    pub revision: Revision,
    pub status: Status,
    pub source: RecordRef,
    pub target: RecordRef,
    pub link_type: LinkType,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub started_at: Option<DateTime<Utc>>,
    pub completed_at: Option<DateTime<Utc>>,
}

impl Link {
    /// Returns true when this snapshot is not a tombstone.
    pub fn is_live(&self) -> bool {
        self.status.is_live()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn endpoints() -> (RepositoryKey, RecordRef, RecordRef) {
        (
            RepositoryKey::new("abc123"),
            RecordRef::plan(&PlanId::new("p1")),
            RecordRef::todo(&TodoId::new("t1")),
        )
    }

    #[test]
    fn link_id_is_24_hex_characters() {
        let (key, source, target) = endpoints();
        let id = LinkId::derive(&key, &source, &target, LinkType::Tracks);
        assert_eq!(id.as_str().len(), 24);
        assert!(id.as_str().chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn link_id_is_stable_and_input_sensitive() {
        let (key, source, target) = endpoints();
        let first = LinkId::derive(&key, &source, &target, LinkType::Tracks);
        let second = LinkId::derive(&key, &source, &target, LinkType::Tracks);
        let other_type = LinkId::derive(&key, &source, &target, LinkType::References);
        assert_eq!(first, second);
        assert_ne!(first, other_type);
    }

    #[test]
    fn direction_rules_match_the_design() {
        assert!(LinkType::Tracks.allows(LinkDomain::Plan, LinkDomain::Todo));
        assert!(!LinkType::Tracks.allows(LinkDomain::Todo, LinkDomain::Plan));
        assert!(LinkType::InformedBy.allows(LinkDomain::Todo, LinkDomain::Context));
        assert!(LinkType::InformedBy.allows(LinkDomain::Plan, LinkDomain::Context));
        assert!(!LinkType::InformedBy.allows(LinkDomain::Context, LinkDomain::Todo));
        assert!(LinkType::References.allows(LinkDomain::Context, LinkDomain::Plan));
        assert!(LinkType::Supersedes.allows(LinkDomain::Plan, LinkDomain::Plan));
        assert!(!LinkType::Supersedes.allows(LinkDomain::Plan, LinkDomain::Todo));
    }
}
