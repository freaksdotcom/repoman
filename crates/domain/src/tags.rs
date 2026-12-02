use std::ops::Deref;

use serde::{Deserialize, Serialize};

/// Ordered labels attached to a record.
///
/// The inner vector is private so callers cannot mutate a record's tags without
/// replacing the whole value through its setter.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Tags(Vec<String>);

impl Tags {
    /// Wraps a list of tag strings.
    pub fn new(tags: Vec<String>) -> Self {
        Self(tags)
    }

    /// Returns the tags as a slice.
    pub fn as_slice(&self) -> &[String] {
        &self.0
    }

    /// Returns the tags as an owned vector.
    pub fn into_vec(self) -> Vec<String> {
        self.0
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
    pub fn iter(&self) -> std::slice::Iter<'_, String> {
        self.0.iter()
    }
}

impl Deref for Tags {
    type Target = [String];

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl From<Vec<String>> for Tags {
    fn from(value: Vec<String>) -> Self {
        Self(value)
    }
}

impl From<Tags> for Vec<String> {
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
        assert_eq!(value, serde_json::json!(["ops", "backend"]));
        assert_eq!(tags.as_slice(), ["ops", "backend"]);
    }

    #[test]
    fn tags_deref_to_a_slice() {
        let tags = Tags::from(vec!["ops".to_owned()]);
        assert_eq!(tags.len(), 1);
        assert_eq!(tags.iter().next().map(String::as_str), Some("ops"));
    }
}
