use serde::{Deserialize, Serialize};

use crate::domain::impl_record_access;
use crate::domain::{RecordMeta, RecordRevision, RecordTags, Revision, SectionId, TopicId};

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
}
