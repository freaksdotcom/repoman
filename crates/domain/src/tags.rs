use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Reasons a tag cannot be normalized.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum TagError {
    /// The tag is empty or contains characters outside the tag grammar.
    #[error("tag must normalize to 1-64 lowercase letters, digits, or internal hyphens")]
    Invalid,
}

/// Ordered, unique labels attached to a record.
///
/// The inner set is private so callers cannot mutate a record's tags without
/// going through the newtype's mutators or replacing the whole value.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Tags(BTreeSet<String>);

impl Tags {
    /// Returns the tags as a set.
    pub fn as_set(&self) -> &BTreeSet<String> {
        &self.0
    }

    /// Normalizes and adds a tag, returning true when it was not already present.
    pub fn add(&mut self, tag: impl Into<String>) -> Result<bool, TagError> {
        let tag = normalize_tag(&tag.into())?;
        Ok(self.0.insert(tag))
    }

    /// Normalizes and removes a tag, returning true when it was present.
    pub fn remove(&mut self, tag: &str) -> bool {
        normalize_tag(tag).is_ok_and(|tag| self.0.remove(&tag))
    }

    /// Normalizes and checks for a tag.
    pub fn contains(&self, tag: &str) -> bool {
        normalize_tag(tag).is_ok_and(|tag| self.0.contains(&tag))
    }

    /// Returns true when no tags are present.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Returns the number of tags.
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Iterates over the tags.
    pub fn iter(&self) -> std::collections::btree_set::Iter<'_, String> {
        self.0.iter()
    }
}

fn normalize_tag(value: &str) -> Result<String, TagError> {
    let mut normalized = String::new();
    let mut pending_dash = false;
    for character in value.trim().chars().flat_map(char::to_lowercase) {
        if character.is_ascii_lowercase() || character.is_ascii_digit() {
            if pending_dash && !normalized.is_empty() {
                normalized.push('-');
            }
            pending_dash = false;
            normalized.push(character);
        } else if character.is_whitespace() || character == '_' || character == '-' {
            pending_dash = true;
        } else {
            return Err(TagError::Invalid);
        }
    }
    let normalized = normalized.trim_matches('-');
    if !(1..=64).contains(&normalized.len()) {
        return Err(TagError::Invalid);
    }
    Ok(normalized.to_owned())
}

impl TryFrom<Vec<String>> for Tags {
    type Error = TagError;

    fn try_from(value: Vec<String>) -> Result<Self, Self::Error> {
        let mut tags = Self::default();
        for tag in value {
            tags.add(tag)?;
        }
        Ok(tags)
    }
}

impl TryFrom<BTreeSet<String>> for Tags {
    type Error = TagError;

    fn try_from(value: BTreeSet<String>) -> Result<Self, Self::Error> {
        let mut tags = Self::default();
        for tag in value {
            tags.add(tag)?;
        }
        Ok(tags)
    }
}

impl From<Tags> for Vec<String> {
    fn from(value: Tags) -> Self {
        value.0.into_iter().collect()
    }
}

impl From<Tags> for BTreeSet<String> {
    fn from(value: Tags) -> Self {
        value.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags_serialize_as_a_plain_array() {
        let tags = Tags::try_from(vec!["ops".to_owned(), "backend".to_owned()]).unwrap();
        let value = serde_json::to_value(&tags).unwrap();
        assert_eq!(value, serde_json::json!(["backend", "ops"]));
        assert_eq!(
            tags.iter().map(String::as_str).collect::<Vec<_>>(),
            ["backend", "ops"]
        );
    }

    #[test]
    fn tags_add_and_remove_without_duplicates() {
        let mut tags = Tags::try_from(vec!["ops".to_owned(), "ops".to_owned()]).unwrap();
        assert_eq!(tags.len(), 1);
        assert!(!tags.add("ops".to_owned()).unwrap());
        assert!(tags.add("backend".to_owned()).unwrap());
        assert!(tags.remove("ops"));
        assert!(!tags.remove("ops"));
        assert_eq!(
            tags.iter().map(String::as_str).collect::<Vec<_>>(),
            ["backend"]
        );
    }

    #[test]
    fn add_normalizes_tags() {
        let mut tags = Tags::default();
        assert!(tags.add("Backend Ops").unwrap());
        assert!(!tags.add("backend_ops").unwrap());
        assert!(tags.contains("BACKEND OPS"));
        assert!(tags.remove("backend-ops"));
        assert!(!tags.contains("backend-ops"));
        assert!(tags.add("bad/tag").is_err());
    }

    #[test]
    fn try_from_normalizes_and_rejects_invalid_tags() {
        let tags =
            Tags::try_from(vec!["Backend Ops".to_owned(), "backend_ops".to_owned()]).unwrap();
        assert_eq!(
            tags.iter().map(String::as_str).collect::<Vec<_>>(),
            ["backend-ops"]
        );
        assert!(Tags::try_from(vec!["bad/tag".to_owned()]).is_err());
    }
}
