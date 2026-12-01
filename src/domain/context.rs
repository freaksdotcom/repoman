use std::fmt;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::domain::impl_record_access;
use crate::domain::{RecordMeta, RecordRevision, RecordTags, Revision, SectionId, TopicId};

/// Heading level for a context section.
///
/// Level 0 is an intro section before any heading. Levels 1 through 6
/// correspond to heading depths. Values above 6 are rejected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "u8", into = "u8")]
pub struct HeadingLevel(u8);

impl HeadingLevel {
    /// An intro section before any heading.
    pub const INTRO: Self = Self(0);

    /// Returns a heading level, or `None` when it exceeds level 6.
    pub const fn new(level: u8) -> Option<Self> {
        if level <= 6 { Some(Self(level)) } else { None }
    }

    /// Returns the numeric level.
    pub const fn get(self) -> u8 {
        self.0
    }
}

impl fmt::Display for HeadingLevel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl TryFrom<u8> for HeadingLevel {
    type Error = HeadingLevelError;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        Self::new(value).ok_or(HeadingLevelError(value))
    }
}

impl From<HeadingLevel> for u8 {
    fn from(value: HeadingLevel) -> Self {
        value.0
    }
}

/// Error returned when a heading level exceeds the supported range.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("heading level {0} exceeds level 6")]
pub struct HeadingLevelError(pub u8);

/// One section of a context topic.
///
/// The section list is the canonical document structure. `body_md` is rich
/// text and is not parsed to recover headings or ordering.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextSection {
    /// Stable identifier within the owning topic.
    pub id: SectionId,
    /// Section heading text.
    pub heading: String,
    /// Heading depth. Level 0 marks an intro section.
    pub level: HeadingLevel,
    /// Rich text for the section.
    pub body_md: String,
}

/// One full revision of a context topic.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextTopic {
    /// Shared identity, title, status, and timestamps.
    #[serde(flatten)]
    pub meta: RecordMeta<TopicId>,
    /// Per-record snapshot revision.
    pub revision: Revision,
    /// Short summary of the topic.
    pub summary: String,
    /// Canonical ordered sections. The structure is stored directly and is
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
    fn heading_levels_stop_at_six() {
        assert_eq!(HeadingLevel::INTRO.get(), 0);
        assert_eq!(HeadingLevel::new(0), Some(HeadingLevel::INTRO));
        assert_eq!(HeadingLevel::new(6).map(HeadingLevel::get), Some(6));
        assert!(HeadingLevel::new(7).is_none());
        assert!(serde_json::from_str::<HeadingLevel>("7").is_err());
        assert_eq!(
            serde_json::to_string(&HeadingLevel::new(2).unwrap()).unwrap(),
            "2"
        );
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
            summary: String::new(),
            sections: Vec::new(),
            tags: Vec::new(),
        };
        assert!(!topic.is_live());
        assert_eq!(topic.revision(), Revision::FIRST);
        assert!(topic.tags().is_empty());
    }
}
