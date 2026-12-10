//! Shared parsing for record references.

use anyhow::{anyhow, bail};
use repository_state_domain::{LinkDomain, LinkId, RecordRef, RepositoryKey};

/// Record kind accepted in a reference.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReferenceKind {
    Todo,
    Context,
    Plan,
    Link,
}

impl ReferenceKind {
    pub fn from_text(value: &str) -> Option<Self> {
        match value {
            "todo" => Some(Self::Todo),
            "context" => Some(Self::Context),
            "plan" => Some(Self::Plan),
            "link" => Some(Self::Link),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Todo => "todo",
            Self::Context => "context",
            Self::Plan => "plan",
            Self::Link => "link",
        }
    }

    pub fn domain(self) -> Option<LinkDomain> {
        match self {
            Self::Todo => Some(LinkDomain::Todo),
            Self::Context => Some(LinkDomain::Context),
            Self::Plan => Some(LinkDomain::Plan),
            Self::Link => None,
        }
    }
}

/// Typed target of a record reference.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReferenceTarget {
    Record(RecordRef),
    Link(LinkId),
}

impl ReferenceTarget {
    pub fn kind(&self) -> ReferenceKind {
        match self {
            Self::Record(record) => match record.domain {
                LinkDomain::Todo => ReferenceKind::Todo,
                LinkDomain::Context => ReferenceKind::Context,
                LinkDomain::Plan => ReferenceKind::Plan,
            },
            Self::Link(_) => ReferenceKind::Link,
        }
    }
}

/// Parsed `KIND:ID` or `KIND:REPOSITORY_KEY:ID` reference.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QualifiedReference {
    pub repository: Option<RepositoryKey>,
    pub target: ReferenceTarget,
}

/// Reference with its repository resolved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedReference {
    pub repository: RepositoryKey,
    pub target: ReferenceTarget,
}

/// Parses a record reference.
///
/// Accepted forms are `KIND:ID` and `KIND:REPOSITORY_KEY:ID`. IDs and
/// repository keys cannot contain colons.
pub fn parse_record_ref(value: &str) -> anyhow::Result<QualifiedReference> {
    let parts = value.split(':').collect::<Vec<_>>();
    let (kind, repository, id) = match parts.as_slice() {
        [kind, id] => (*kind, None, *id),
        [kind, repository, id] => (*kind, Some(*repository), *id),
        _ => {
            bail!("record ref must be KIND:ID or KIND:REPOSITORY_KEY:ID, such as plan:p1")
        }
    };
    let kind = ReferenceKind::from_text(kind).ok_or_else(|| {
        anyhow!("invalid record ref kind {kind:?}; expected todo, context, plan, or link")
    })?;
    if repository.is_some_and(str::is_empty) {
        bail!("record ref repository key must be non-empty");
    }
    if id.is_empty() {
        bail!("record ref ID must be non-empty");
    }
    let target = match kind {
        ReferenceKind::Link => ReferenceTarget::Link(LinkId::new(id)),
        _ => ReferenceTarget::Record(RecordRef::new(
            kind.domain().expect("non-link kind has a domain"),
            id,
        )),
    };
    Ok(QualifiedReference {
        repository: repository.map(RepositoryKey::new),
        target,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_bare_and_qualified_references() {
        let bare = parse_record_ref("plan:p1").unwrap();
        assert_eq!(bare.target.kind(), ReferenceKind::Plan);
        assert!(bare.repository.is_none());
        assert_eq!(
            bare.target,
            ReferenceTarget::Record(RecordRef::new(LinkDomain::Plan, "p1"))
        );

        let qualified = parse_record_ref("plan:abc123:p1").unwrap();
        assert_eq!(qualified.target.kind(), ReferenceKind::Plan);
        assert_eq!(qualified.repository.unwrap().as_str(), "abc123");

        let link = parse_record_ref("link:abc123:l1").unwrap();
        assert_eq!(link.target.kind(), ReferenceKind::Link);
        assert!(matches!(link.target, ReferenceTarget::Link(_)));
    }

    #[test]
    fn rejects_invalid_references() {
        assert!(parse_record_ref("plan").is_err());
        assert!(parse_record_ref("plan:").is_err());
        assert!(parse_record_ref("plan::p1").is_err());
        assert!(parse_record_ref("unknown:p1").is_err());
    }
}
