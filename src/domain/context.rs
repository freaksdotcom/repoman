use std::fmt;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::domain::{Revision, SectionId, Status, TopicId};

/// Heading level for a context section.
///
/// Level 0 is the synthetic intro section before the first ATX heading. Levels
/// 1 through 6 correspond to ATX headings. Values above 6 are rejected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "u8", into = "u8")]
pub struct HeadingLevel(u8);

impl HeadingLevel {
    /// The synthetic intro section before the first heading.
    pub const INTRO: Self = Self(0);

    /// Returns a heading level, or `None` when it exceeds ATX level 6.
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

/// Error returned when a heading level exceeds the ATX range.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("heading level {0} exceeds ATX level 6")]
pub struct HeadingLevelError(pub u8);

/// One derived section of a context topic.
///
/// `content_md` on the owning [`ContextTopic`] is canonical. A section is a
/// parsed index over that Markdown and carries no independent history.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextSection {
    pub id: SectionId,
    pub heading: String,
    pub level: HeadingLevel,
    pub body_md: String,
    pub position: u32,
}

/// One full revision of a context topic.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextTopic {
    pub topic_id: TopicId,
    pub revision: Revision,
    pub status: Status,
    pub title: String,
    pub summary: String,
    pub content_md: String,
    pub sections: Vec<ContextSection>,
    pub tags: Vec<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub started_at: Option<DateTime<Utc>>,
    pub completed_at: Option<DateTime<Utc>>,
}

impl ContextTopic {
    /// Returns true when this snapshot is not a tombstone.
    pub fn is_live(&self) -> bool {
        self.status.is_live()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{Revision, TopicId};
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
            topic_id: TopicId::new("t1"),
            revision: Revision::FIRST,
            status: Status::Removed,
            title: "title".to_owned(),
            summary: String::new(),
            content_md: String::new(),
            sections: Vec::new(),
            tags: Vec::new(),
            created_at: at,
            updated_at: at,
            started_at: None,
            completed_at: Some(at),
        };
        assert!(!topic.is_live());
    }
}
