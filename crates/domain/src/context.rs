use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::{
    RecordMeta, RecordRevision, RecordTags, Revision, SectionId, Status, TagError, Tags, TopicId,
};
use crate::{impl_record_access, impl_record_meta_mutators};

/// One section of a context topic.
///
/// The section tree is the canonical document structure. `description` is rich
/// text and is not parsed to recover headings or ordering.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextSection {
    /// Stable identifier within the owning topic.
    id: SectionId,
    /// Section heading text.
    heading: String,
    /// Rich text for the section.
    description: String,
    /// Nested subsections in document order.
    #[serde(default)]
    children: Vec<ContextSection>,
}

impl ContextSection {
    /// Creates a section with no children.
    pub fn new(id: SectionId, heading: impl Into<String>, description: impl Into<String>) -> Self {
        Self {
            id,
            heading: heading.into(),
            description: description.into(),
            children: Vec::new(),
        }
    }

    /// Returns the stable section identifier.
    pub fn id(&self) -> &SectionId {
        &self.id
    }

    /// Returns the heading text.
    pub fn heading(&self) -> &str {
        &self.heading
    }

    /// Returns the section description.
    pub fn description(&self) -> &str {
        &self.description
    }

    /// Returns the nested subsections.
    pub fn children(&self) -> &[ContextSection] {
        &self.children
    }

    /// Returns the direct child with `id`, if present.
    pub fn child(&self, id: &SectionId) -> Option<&ContextSection> {
        self.children.iter().find(|child| &child.id == id)
    }

    /// Returns a mutable direct child with `id`, if present.
    pub fn child_mut(&mut self, id: &SectionId) -> Option<&mut ContextSection> {
        self.children.iter_mut().find(|child| &child.id == id)
    }

    /// Sets the heading text.
    pub fn set_heading(&mut self, heading: impl Into<String>) {
        self.heading = heading.into();
    }

    /// Sets the section description.
    pub fn set_description(&mut self, description: impl Into<String>) {
        self.description = description.into();
    }

    /// Replaces the children.
    pub fn set_children(&mut self, children: Vec<ContextSection>) {
        self.children = children;
    }

    /// Appends a direct child.
    pub fn add_child(&mut self, child: ContextSection) {
        self.children.push(child);
    }

    /// Removes and returns the direct child with `id`, if present.
    pub fn remove_child(&mut self, id: &SectionId) -> Option<ContextSection> {
        let index = self.children.iter().position(|child| &child.id == id)?;
        Some(self.children.remove(index))
    }
}

/// One full revision of a context topic.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextTopic {
    /// Shared identity, revision, title, status, and timestamps.
    #[serde(flatten)]
    meta: RecordMeta<TopicId>,
    /// Short description of the topic.
    description: String,
    /// When the topic's facts were last explicitly rechecked.
    #[serde(default)]
    last_verified_at: Option<DateTime<Utc>>,
    /// Canonical ordered section tree. The structure is stored directly and is
    /// never rebuilt by parsing a Markdown field.
    sections: Vec<ContextSection>,
    /// Labels used for filtering and grouping.
    tags: Tags,
}

/// In-place constructors and mutators for a context topic snapshot.
///
/// The command layer validates transitions and appends a changed snapshot as the
/// next revision with a fresh `updated_at`.
impl ContextTopic {
    /// Creates an active topic at revision 1 with no sections.
    pub fn new(
        id: TopicId,
        title: impl Into<String>,
        description: impl Into<String>,
        created_at: DateTime<Utc>,
    ) -> Self {
        Self {
            meta: RecordMeta::new(id, title, Status::Active, created_at),
            description: description.into(),
            last_verified_at: None,
            sections: Vec::new(),
            tags: Tags::default(),
        }
    }

    /// Creates an active topic with sections.
    pub fn with_sections(
        id: TopicId,
        title: impl Into<String>,
        description: impl Into<String>,
        sections: Vec<ContextSection>,
        created_at: DateTime<Utc>,
    ) -> Self {
        let mut topic = Self::new(id, title, description, created_at);
        topic.set_sections(sections);
        topic
    }

    /// Rebuilds a topic from a stored snapshot.
    ///
    /// Use [`Self::new`] or [`Self::with_sections`] for normal construction.
    pub fn from_parts(
        meta: RecordMeta<TopicId>,
        description: impl Into<String>,
        last_verified_at: Option<DateTime<Utc>>,
        sections: Vec<ContextSection>,
        tags: Tags,
    ) -> Self {
        Self {
            meta,
            description: description.into(),
            last_verified_at,
            sections,
            tags,
        }
    }

    /// Returns the topic description.
    pub fn description(&self) -> &str {
        &self.description
    }

    /// Returns when the topic's facts were last explicitly rechecked.
    pub fn last_verified_at(&self) -> Option<DateTime<Utc>> {
        self.last_verified_at
    }

    /// Returns the root sections.
    pub fn sections(&self) -> &[ContextSection] {
        &self.sections
    }

    /// Returns the section with `id` anywhere in the tree.
    pub fn section(&self, id: &SectionId) -> Option<&ContextSection> {
        find_section(&self.sections, id)
    }

    /// Returns a mutable section with `id` anywhere in the tree.
    pub fn section_mut(&mut self, id: &SectionId) -> Option<&mut ContextSection> {
        find_section_mut(&mut self.sections, id)
    }

    /// Sets the title.
    pub fn set_title(&mut self, title: impl Into<String>) {
        self.meta.set_title(title);
    }

    /// Sets the topic description.
    pub fn set_description(&mut self, description: impl Into<String>) {
        self.description = description.into();
    }

    /// Sets when the topic's facts were last explicitly rechecked.
    pub fn set_last_verified_at(&mut self, at: Option<DateTime<Utc>>) {
        self.last_verified_at = at;
    }

    /// Replaces the root sections.
    pub fn set_sections(&mut self, sections: Vec<ContextSection>) {
        self.sections = sections;
    }

    /// Appends a root section.
    pub fn add_section(&mut self, section: ContextSection) {
        self.sections.push(section);
    }

    /// Removes and returns the section with `id` anywhere in the tree.
    pub fn remove_section(&mut self, id: &SectionId) -> Option<ContextSection> {
        remove_section_in(&mut self.sections, id)
    }

    /// Replaces the tags.
    pub fn set_tags(&mut self, tags: Tags) {
        self.tags = tags;
    }

    /// Adds a tag and returns true when it was not already present.
    pub fn add_tag(&mut self, tag: impl Into<String>) -> Result<bool, TagError> {
        self.tags.add(tag)
    }

    /// Removes a tag and returns true when it was present.
    pub fn remove_tag(&mut self, tag: &str) -> bool {
        self.tags.remove(tag)
    }
}

fn find_section<'a>(sections: &'a [ContextSection], id: &SectionId) -> Option<&'a ContextSection> {
    for section in sections {
        if &section.id == id {
            return Some(section);
        }
        if let Some(found) = find_section(&section.children, id) {
            return Some(found);
        }
    }
    None
}

fn find_section_mut<'a>(
    sections: &'a mut [ContextSection],
    id: &SectionId,
) -> Option<&'a mut ContextSection> {
    for section in sections.iter_mut() {
        if &section.id == id {
            return Some(section);
        }
        if let Some(found) = find_section_mut(&mut section.children, id) {
            return Some(found);
        }
    }
    None
}

fn remove_section_in(sections: &mut Vec<ContextSection>, id: &SectionId) -> Option<ContextSection> {
    if let Some(index) = sections.iter().position(|section| &section.id == id) {
        return Some(sections.remove(index));
    }
    for section in sections.iter_mut() {
        if let Some(removed) = remove_section_in(&mut section.children, id) {
            return Some(removed);
        }
    }
    None
}

impl_record_access!(ContextTopic, TopicId);
impl_record_meta_mutators!(ContextTopic, TopicId);

impl RecordRevision for ContextTopic {
    fn revision(&self) -> Revision {
        self.meta.revision()
    }
}

impl RecordTags for ContextTopic {
    fn tags(&self) -> &Tags {
        &self.tags
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        BlockedState, RecordLifecycle, RecordRevision, RecordTags, Revision, Status,
        TerminalReason, TopicId,
    };
    use chrono::{DateTime, Utc};

    #[test]
    fn nested_sections_serialize_with_children() {
        let child = ContextSection::new(SectionId::new("child"), "Child", "");
        let mut parent = ContextSection::new(SectionId::new("parent"), "Parent", "Parent body");
        parent.add_child(child);
        let value = serde_json::to_value(&parent).unwrap();
        assert_eq!(value["children"][0]["id"], "child");
    }

    #[test]
    fn removed_topic_is_not_live() {
        let at = DateTime::<Utc>::from_timestamp(0, 0).expect("unix epoch");
        let topic = ContextTopic::from_parts(
            RecordMeta::from_parts(
                TopicId::new("t1"),
                Revision::FIRST,
                "title",
                Status::terminal(at, TerminalReason::Removed),
                at,
                at,
                None,
            ),
            String::new(),
            None,
            Vec::new(),
            Tags::default(),
        );
        assert!(!topic.is_live());
        assert_eq!(topic.revision(), Revision::FIRST);
        assert!(topic.tags().is_empty());
    }

    #[test]
    fn context_section_new_creates_a_leaf() {
        let section = ContextSection::new(SectionId::new("s1"), "Heading", "Body");
        assert_eq!(section.heading(), "Heading");
        assert_eq!(section.description(), "Body");
        assert!(section.children().is_empty());
    }

    #[test]
    fn context_section_mutators_update_fields() {
        let mut section = ContextSection::new(SectionId::new("s1"), "Heading", "Body");
        section.set_heading("New heading");
        section.set_description("New body");
        section.add_child(ContextSection::new(SectionId::new("c1"), "Child", ""));

        assert!(section.child(&SectionId::new("c1")).is_some());
        section
            .child_mut(&SectionId::new("c1"))
            .expect("child exists")
            .set_heading("Updated child");
        let removed = section
            .remove_child(&SectionId::new("c1"))
            .expect("child exists");
        assert_eq!(removed.id(), &SectionId::new("c1"));
        assert_eq!(section.heading(), "New heading");
        assert_eq!(section.description(), "New body");
    }

    #[test]
    fn context_topic_new_creates_an_active_first_revision() {
        let at = DateTime::<Utc>::from_timestamp(0, 0).expect("unix epoch");
        let topic = ContextTopic::new(TopicId::new("t1"), "Title", "Summary", at);
        assert_eq!(topic.meta().status(), &Status::Active);
        assert_eq!(topic.meta().revision(), Revision::FIRST);
        assert_eq!(topic.meta().created_at(), at);
        assert_eq!(topic.meta().updated_at(), at);
        assert_eq!(topic.description(), "Summary");
        assert_eq!(topic.last_verified_at(), None);
        assert!(topic.sections().is_empty());
        assert!(topic.tags().is_empty());
    }

    #[test]
    fn context_topic_setters_update_fields() {
        let at = DateTime::<Utc>::from_timestamp(0, 0).expect("unix epoch");
        let mut topic = ContextTopic::new(TopicId::new("t1"), "Title", "Summary", at);
        topic.set_title("New title");
        topic.set_status(Status::Blocked(BlockedState::new()));
        topic.set_description("New summary");
        topic.set_last_verified_at(Some(at));
        topic.set_tags(Tags::try_from(vec!["ops".to_owned()]).unwrap());
        topic.set_sections(vec![ContextSection::new(
            SectionId::new("s1"),
            "Heading",
            "",
        )]);

        assert_eq!(topic.meta().title(), "New title");
        assert_eq!(topic.meta().status(), &Status::Blocked(BlockedState::new()));
        assert_eq!(topic.description(), "New summary");
        assert_eq!(topic.last_verified_at(), Some(at));
        assert_eq!(
            topic.tags().iter().map(String::as_str).collect::<Vec<_>>(),
            ["ops"]
        );
        assert_eq!(topic.sections().len(), 1);
    }

    #[test]
    fn context_topic_navigates_nested_sections() {
        let at = DateTime::<Utc>::from_timestamp(0, 0).expect("unix epoch");
        let mut child = ContextSection::new(SectionId::new("child"), "Child", "Child body");
        child.add_child(ContextSection::new(
            SectionId::new("grandchild"),
            "Grandchild",
            "Grandchild body",
        ));
        let mut topic = ContextTopic::with_sections(
            TopicId::new("t1"),
            "Title",
            "Summary",
            vec![ContextSection::new(
                SectionId::new("root"),
                "Root",
                "Root body",
            )],
            at,
        );
        topic.add_section(ContextSection::new(SectionId::new("other"), "Other", ""));
        topic
            .section_mut(&SectionId::new("root"))
            .expect("root exists")
            .add_child(child);

        assert!(topic.section(&SectionId::new("grandchild")).is_some());
        topic
            .section_mut(&SectionId::new("grandchild"))
            .expect("grandchild exists")
            .set_description("Updated");
        assert_eq!(
            topic
                .section(&SectionId::new("grandchild"))
                .expect("grandchild exists")
                .description(),
            "Updated"
        );

        let removed = topic
            .remove_section(&SectionId::new("grandchild"))
            .expect("grandchild exists");
        assert_eq!(removed.id(), &SectionId::new("grandchild"));
        assert!(topic.section(&SectionId::new("grandchild")).is_none());
    }
}
