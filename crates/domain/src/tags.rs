use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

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

    /// Adds a tag and returns true when it was not already present.
    pub fn add(&mut self, tag: impl Into<String>) -> bool {
        self.0.insert(tag.into())
    }

    /// Removes a tag and returns true when it was present.
    pub fn remove(&mut self, tag: &str) -> bool {
        self.0.remove(tag)
    }

    /// Returns true when the tag is present.
    pub fn contains(&self, tag: &str) -> bool {
        self.0.contains(tag)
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

impl From<Vec<String>> for Tags {
    fn from(value: Vec<String>) -> Self {
        Self(value.into_iter().collect())
    }
}

impl From<BTreeSet<String>> for Tags {
    fn from(value: BTreeSet<String>) -> Self {
        Self(value)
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
        let tags = Tags::from(vec!["ops".to_owned(), "backend".to_owned()]);
        let value = serde_json::to_value(&tags).unwrap();
        assert_eq!(value, serde_json::json!(["backend", "ops"]));
        assert_eq!(
            tags.iter().map(String::as_str).collect::<Vec<_>>(),
            ["backend", "ops"]
        );
    }

    #[test]
    fn tags_add_and_remove_without_duplicates() {
        let mut tags = Tags::from(vec!["ops".to_owned(), "ops".to_owned()]);
        assert_eq!(tags.len(), 1);
        assert!(!tags.add("ops".to_owned()));
        assert!(tags.add("backend".to_owned()));
        assert!(tags.remove("ops"));
        assert!(!tags.remove("ops"));
        assert_eq!(
            tags.iter().map(String::as_str).collect::<Vec<_>>(),
            ["backend"]
        );
    }
}
