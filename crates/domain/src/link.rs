use std::collections::HashMap;
use std::fmt;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{
    PlanId, RecordMeta, RecordRevision, RepositoryKey, Revision, Status, TodoId, TopicId,
    impl_record_access,
};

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

    /// Parses a stored text form.
    pub fn from_text(value: &str) -> Option<Self> {
        match value {
            "todo" => Some(Self::Todo),
            "context" => Some(Self::Context),
            "plan" => Some(Self::Plan),
            _ => None,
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

    /// Parses a stored text form.
    pub fn from_text(value: &str) -> Option<Self> {
        match value {
            "tracks" => Some(Self::Tracks),
            "informed_by" => Some(Self::InformedBy),
            "references" => Some(Self::References),
            "supersedes" => Some(Self::Supersedes),
            _ => None,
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

    /// Wraps a stored link identifier.
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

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
///
/// The metadata title is derived from `source`, `target`, and `link_type`.
/// The endpoint setters refresh it, and metadata is exposed read-only so the
/// stored title stays consistent with those fields.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Link {
    /// Shared identity, revision, title, status, and timestamps.
    #[serde(flatten)]
    meta: RecordMeta<LinkId>,
    /// Source endpoint of the relationship.
    source: RecordRef,
    /// Target endpoint of the relationship.
    target: RecordRef,
    /// Kind of relationship between the endpoints.
    link_type: LinkType,
}

impl Link {
    /// Creates a live first-revision link and derives its identifier and title.
    pub fn new(
        repository_key: &RepositoryKey,
        source: RecordRef,
        target: RecordRef,
        link_type: LinkType,
        created_at: DateTime<Utc>,
    ) -> Self {
        let link_id = LinkId::derive(repository_key, &source, &target, link_type);
        Self::with_id(link_id, source, target, link_type, created_at)
    }

    /// Creates a live first-revision link from an existing identifier.
    pub fn with_id(
        link_id: LinkId,
        source: RecordRef,
        target: RecordRef,
        link_type: LinkType,
        created_at: DateTime<Utc>,
    ) -> Self {
        let title = link_title(&source, &target, link_type);
        let mut meta = RecordMeta::new(link_id, title, Status::Active, created_at);
        meta.set_started_at(Some(created_at));
        Self {
            meta,
            source,
            target,
            link_type,
        }
    }

    /// Returns the deterministic link identifier.
    pub fn link_id(&self) -> &LinkId {
        self.meta.id()
    }

    /// Returns the shared metadata.
    ///
    /// The metadata is read-only here because the title is derived from the
    /// endpoints and link type. Lifecycle changes use the mutators below.
    pub fn meta(&self) -> &RecordMeta<LinkId> {
        &self.meta
    }

    /// Returns the source endpoint.
    pub fn source(&self) -> &RecordRef {
        &self.source
    }

    /// Returns the target endpoint.
    pub fn target(&self) -> &RecordRef {
        &self.target
    }

    /// Returns the relationship type.
    pub fn link_type(&self) -> LinkType {
        self.link_type
    }

    /// Replaces the source endpoint and refreshes the title.
    pub fn set_source(&mut self, source: RecordRef) {
        self.source = source;
        self.refresh_title();
    }

    /// Replaces the target endpoint and refreshes the title.
    pub fn set_target(&mut self, target: RecordRef) {
        self.target = target;
        self.refresh_title();
    }

    /// Replaces the relationship type and refreshes the title.
    pub fn set_link_type(&mut self, link_type: LinkType) {
        self.link_type = link_type;
        self.refresh_title();
    }

    /// Sets the snapshot revision.
    pub fn set_revision(&mut self, revision: Revision) {
        self.meta.set_revision(revision);
    }

    /// Sets the status without validating the transition.
    pub fn set_status(&mut self, status: Status) {
        self.meta.set_status(status);
    }

    /// Marks the link as edited at `at`.
    pub fn touch(&mut self, at: DateTime<Utc>) {
        self.meta.touch(at);
    }

    /// Sets the start time.
    pub fn set_started_at(&mut self, at: Option<DateTime<Utc>>) {
        self.meta.set_started_at(at);
    }

    fn refresh_title(&mut self) {
        self.meta
            .set_title(link_title(&self.source, &self.target, self.link_type));
    }
}

fn link_title(source: &RecordRef, target: &RecordRef, link_type: LinkType) -> String {
    format!(
        "{}:{} {} {}:{}",
        source.domain.as_str(),
        source.id,
        link_type.as_str(),
        target.domain.as_str(),
        target.id
    )
}

impl_record_access!(Link, LinkId);

impl RecordRevision for Link {
    fn revision(&self) -> Revision {
        self.meta.revision()
    }
}

/// Queries links by source or target record.
pub trait LinkLookup {
    /// Returns links whose source is `record`.
    fn links_from(&self, record: &RecordRef) -> Vec<&Link>;

    /// Returns links whose target is `record`.
    fn links_to(&self, record: &RecordRef) -> Vec<&Link>;
}

/// A set of links indexed by source and target endpoint.
#[derive(Debug, Default)]
pub struct LinkIndex {
    links: Vec<Link>,
    by_source: HashMap<(LinkDomain, String), Vec<usize>>,
    by_target: HashMap<(LinkDomain, String), Vec<usize>>,
}

impl LinkIndex {
    /// Builds an endpoint index from an iterator of links.
    pub fn new(links: impl IntoIterator<Item = Link>) -> Self {
        let links: Vec<Link> = links.into_iter().collect();
        let mut by_source: HashMap<(LinkDomain, String), Vec<usize>> = HashMap::new();
        let mut by_target: HashMap<(LinkDomain, String), Vec<usize>> = HashMap::new();
        for (index, link) in links.iter().enumerate() {
            by_source
                .entry((link.source.domain, link.source.id.clone()))
                .or_default()
                .push(index);
            by_target
                .entry((link.target.domain, link.target.id.clone()))
                .or_default()
                .push(index);
        }
        Self {
            links,
            by_source,
            by_target,
        }
    }

    /// Returns the number of indexed links.
    pub fn len(&self) -> usize {
        self.links.len()
    }

    /// Returns true when no links are indexed.
    pub fn is_empty(&self) -> bool {
        self.links.is_empty()
    }
}

impl LinkLookup for LinkIndex {
    fn links_from(&self, record: &RecordRef) -> Vec<&Link> {
        self.by_source
            .get(&(record.domain, record.id.clone()))
            .map(|indices| indices.iter().map(|&index| &self.links[index]).collect())
            .unwrap_or_default()
    }

    fn links_to(&self, record: &RecordRef) -> Vec<&Link> {
        self.by_target
            .get(&(record.domain, record.id.clone()))
            .map(|indices| indices.iter().map(|&index| &self.links[index]).collect())
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{RecordInfo, RecordTimestamps};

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

    fn link(source: RecordRef, target: RecordRef, link_type: LinkType) -> Link {
        let key = RepositoryKey::new("abc123");
        let at = DateTime::<Utc>::from_timestamp(0, 0).expect("unix epoch");
        Link::new(&key, source, target, link_type, at)
    }

    #[test]
    fn link_index_finds_links_by_endpoint() {
        let plan = RecordRef::plan(&PlanId::new("p1"));
        let todo = RecordRef::todo(&TodoId::new("t1"));
        let context = RecordRef::context(&TopicId::new("c1"));
        let index = LinkIndex::new(vec![
            link(plan.clone(), todo.clone(), LinkType::Tracks),
            link(todo.clone(), context.clone(), LinkType::InformedBy),
        ]);

        assert_eq!(index.len(), 2);
        assert_eq!(index.links_from(&plan).len(), 1);
        assert_eq!(index.links_to(&todo).len(), 1);
        assert_eq!(index.links_from(&todo).len(), 1);
        assert_eq!(index.links_to(&context).len(), 1);
        assert!(index.links_from(&context).is_empty());
    }

    #[test]
    fn link_derives_title_and_exposes_shared_fields() {
        let at = DateTime::<Utc>::from_timestamp(0, 0).expect("unix epoch");
        let (key, source, target) = endpoints();
        let link_id = LinkId::derive(&key, &source, &target, LinkType::Tracks);
        let link = Link::new(&key, source, target, LinkType::Tracks, at);
        assert_eq!(link.id(), &link_id);
        assert_eq!(link.title().as_ref(), "plan:p1 tracks todo:t1");
        assert_eq!(link.status(), &Status::Active);
        assert_eq!(link.created_at(), at);
        assert_eq!(link.updated_at(), at);
        assert_eq!(link.started_at(), Some(at));
        assert_eq!(link.terminal_at(), None);
        assert_eq!(link.revision(), Revision::FIRST);
    }

    #[test]
    fn endpoint_setters_refresh_the_derived_title() {
        let at = DateTime::<Utc>::from_timestamp(0, 0).expect("unix epoch");
        let (key, source, target) = endpoints();
        let mut link = Link::new(&key, source, target, LinkType::Tracks, at);
        link.set_target(RecordRef::todo(&TodoId::new("t2")));
        assert_eq!(link.title().as_ref(), "plan:p1 tracks todo:t2");
        link.set_link_type(LinkType::References);
        assert_eq!(link.title().as_ref(), "plan:p1 references todo:t2");
    }
}
