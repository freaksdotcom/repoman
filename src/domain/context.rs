use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::domain::impl_record_access;
use crate::domain::{RecordMeta, RecordRevision, RecordTags, Revision, SectionId, Status, TopicId};

/// One section of a context topic.
///
/// The section tree is the canonical document structure. `description` is rich
/// text and is not parsed to recover headings or ordering.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextSection {
    /// Stable identifier within the owning topic.
    pub id: SectionId,
    /// Section heading text.
    pub heading: String,
    /// Rich text for the section.
    pub description: String,
    /// Nested subsections in document order.
    #[serde(default)]
    pub children: Vec<ContextSection>,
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
    /// Shared identity, title, status, and timestamps.
    #[serde(flatten)]
    pub meta: RecordMeta<TopicId>,
    /// Per-record snapshot revision.
    pub revision: Revision,
    /// Short description of the topic.
    pub description: String,
    /// Canonical ordered section tree. The structure is stored directly and is
    /// never rebuilt by parsing a Markdown field.
    pub sections: Vec<ContextSection>,
    /// Labels used for filtering and grouping.
    pub tags: Vec<String>,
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
            meta: RecordMeta {
                id,
                title: title.into(),
                status: Status::Active,
                created_at,
                updated_at: created_at,
                started_at: None,
                completed_at: None,
            },
            revision: Revision::FIRST,
            description: description.into(),
            sections: Vec::new(),
            tags: Vec::new(),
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

    /// Returns the topic description.
    pub fn description(&self) -> &str {
        &self.description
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
        self.meta.title = title.into();
    }

    /// Sets the status without validating the transition.
    ///
    /// The command layer checks [`Status::can_transition_to`] and updates the
    /// lifecycle timestamps.
    pub fn set_status(&mut self, status: Status) {
        self.meta.status = status;
    }

    /// Sets the topic description.
    pub fn set_description(&mut self, description: impl Into<String>) {
        self.description = description.into();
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
    pub fn set_tags(&mut self, tags: Vec<String>) {
        self.tags = tags;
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

impl RecordRevision for ContextTopic {
    fn revision(&self) -> Revision {
        self.revision
    }
}

impl RecordTags for ContextTopic {
    fn tags(&self) -> &[String] {
        &self.tags
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{RecordLifecycle, RecordRevision, RecordTags, Revision, Status, TopicId};
    use chrono::{DateTime, Utc};

    #[test]
    fn nested_sections_serialize_with_children() {
        let child = ContextSection {
            id: SectionId::new("child"),
            heading: "Child".to_owned(),
            description: String::new(),
            children: Vec::new(),
        };
        let parent = ContextSection {
            id: SectionId::new("parent"),
            heading: "Parent".to_owned(),
            description: "Parent body".to_owned(),
            children: vec![child],
        };
        let value = serde_json::to_value(&parent).unwrap();
        assert_eq!(value["children"][0]["id"], "child");
    }

    #[test]
    fn removed_topic_is_not_live() {
        let at = DateTime::<Utc>::from_timestamp(0, 0).expect("unix epoch");
        let topic = ContextTopic {
            meta: RecordMeta {
                id: TopicId::new("t1"),
                title: "title".to_owned(),
                status: Status::Removed,
                created_at: at,
                updated_at: at,
                started_at: None,
                completed_at: Some(at),
            },
            revision: Revision::FIRST,
            description: String::new(),
            sections: Vec::new(),
            tags: Vec::new(),
        };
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
        assert_eq!(removed.id, SectionId::new("c1"));
        assert_eq!(section.heading(), "New heading");
        assert_eq!(section.description(), "New body");
    }

    #[test]
    fn context_topic_new_creates_an_active_first_revision() {
        let at = DateTime::<Utc>::from_timestamp(0, 0).expect("unix epoch");
        let topic = ContextTopic::new(TopicId::new("t1"), "Title", "Summary", at);
        assert_eq!(topic.meta.status, Status::Active);
        assert_eq!(topic.revision, Revision::FIRST);
        assert_eq!(topic.meta.created_at, at);
        assert_eq!(topic.meta.updated_at, at);
        assert_eq!(topic.description(), "Summary");
        assert!(topic.sections().is_empty());
        assert!(topic.tags().is_empty());
    }

    #[test]
    fn context_topic_setters_update_fields() {
        let at = DateTime::<Utc>::from_timestamp(0, 0).expect("unix epoch");
        let mut topic = ContextTopic::new(TopicId::new("t1"), "Title", "Summary", at);
        topic.set_title("New title");
        topic.set_status(Status::Blocked);
        topic.set_description("New summary");
        topic.set_tags(vec!["ops".to_owned()]);
        topic.set_sections(vec![ContextSection::new(
            SectionId::new("s1"),
            "Heading",
            "",
        )]);

        assert_eq!(topic.meta.title, "New title");
        assert_eq!(topic.meta.status, Status::Blocked);
        assert_eq!(topic.description(), "New summary");
        assert_eq!(topic.tags(), ["ops"]);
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
        assert_eq!(removed.id, SectionId::new("grandchild"));
        assert!(topic.section(&SectionId::new("grandchild")).is_none());
    }
}
