use std::fmt;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Normalized actor identity in `user@host` form.
///
/// Parsing trims outer whitespace, rejects control characters and internal
/// whitespace, lowercases the host, and enforces a 128-character ceiling. The
/// user part is preserved as written.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Actor(String);

impl Actor {
    /// Maximum accepted actor length in characters.
    pub const MAX_CHARS: usize = 128;

    /// Parses and normalizes an actor identity.
    pub fn parse(raw: &str) -> Result<Self, ActorError> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(ActorError::Empty);
        }
        if trimmed.chars().any(char::is_control) {
            return Err(ActorError::ControlCharacter);
        }
        if trimmed.chars().count() > Self::MAX_CHARS {
            return Err(ActorError::TooLong);
        }

        let mut parts = trimmed.split('@');
        let user = parts.next().unwrap_or_default();
        let host = parts.next().ok_or(ActorError::MissingAt)?;
        if parts.next().is_some() {
            return Err(ActorError::MultipleAt);
        }
        if user.is_empty() {
            return Err(ActorError::EmptyUser);
        }
        if host.is_empty() {
            return Err(ActorError::EmptyHost);
        }
        if user.chars().any(char::is_whitespace) || host.chars().any(char::is_whitespace) {
            return Err(ActorError::Whitespace);
        }

        Ok(Self(format!("{user}@{}", host.to_ascii_lowercase())))
    }

    /// Returns the normalized identity.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Actor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl AsRef<str> for Actor {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl TryFrom<String> for Actor {
    type Error = ActorError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse(&value)
    }
}

impl From<Actor> for String {
    fn from(value: Actor) -> Self {
        value.0
    }
}

/// Reasons an actor identity cannot be normalized.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ActorError {
    #[error("actor is empty")]
    Empty,
    #[error("actor must be in user@host form")]
    MissingAt,
    #[error("actor contains more than one '@'")]
    MultipleAt,
    #[error("actor user part is empty")]
    EmptyUser,
    #[error("actor host part is empty")]
    EmptyHost,
    #[error("actor contains internal whitespace")]
    Whitespace,
    #[error("actor contains a control character")]
    ControlCharacter,
    #[error("actor exceeds {} characters", Actor::MAX_CHARS)]
    TooLong,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_host_case_and_outer_whitespace() {
        let actor = Actor::parse("  Alice@Example.COM ").unwrap();
        assert_eq!(actor.as_str(), "Alice@example.com");
    }

    #[test]
    fn rejects_malformed_identities() {
        assert_eq!(Actor::parse("").unwrap_err(), ActorError::Empty);
        assert_eq!(Actor::parse("alice").unwrap_err(), ActorError::MissingAt);
        assert_eq!(Actor::parse("a@b@c").unwrap_err(), ActorError::MultipleAt);
        assert_eq!(Actor::parse("@host").unwrap_err(), ActorError::EmptyUser);
        assert_eq!(Actor::parse("user@").unwrap_err(), ActorError::EmptyHost);
        assert_eq!(
            Actor::parse("a b@host").unwrap_err(),
            ActorError::Whitespace
        );
        assert_eq!(
            Actor::parse("a\n@host").unwrap_err(),
            ActorError::ControlCharacter
        );
    }

    #[test]
    fn serializes_and_deserializes_with_validation() {
        let actor = Actor::parse("root@host").unwrap();
        let json = serde_json::to_string(&actor).unwrap();
        assert_eq!(json, "\"root@host\"");
        let back: Actor = serde_json::from_str(&json).unwrap();
        assert_eq!(back, actor);
        assert!(serde_json::from_str::<Actor>("\"missing-at\"").is_err());
    }
}
