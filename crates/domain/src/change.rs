use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Action recorded on one change-feed row.
///
/// New writes use the structured variants. Imported legacy actions that do not
/// map to a structured action keep their original text in `Legacy`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ChangeAction {
    Create,
    Edit,
    Claim,
    Start,
    Block,
    Complete,
    Reopen,
    Cancel,
    Remove,
    Restore,
    AddStep,
    StartStep,
    CompleteStep,
    RemoveStep,
    ReorderStep,
    SkipStep,
    AddLink,
    RemoveLink,
    AddTag,
    RemoveTag,
    Import,
    Legacy(String),
}

impl ChangeAction {
    /// Returns the stored text form.
    pub fn as_str(&self) -> &str {
        match self {
            Self::Create => "create",
            Self::Edit => "edit",
            Self::Claim => "claim",
            Self::Start => "start",
            Self::Block => "block",
            Self::Complete => "complete",
            Self::Reopen => "reopen",
            Self::Cancel => "cancel",
            Self::Remove => "remove",
            Self::Restore => "restore",
            Self::AddStep => "add_step",
            Self::StartStep => "start_step",
            Self::CompleteStep => "complete_step",
            Self::RemoveStep => "remove_step",
            Self::ReorderStep => "reorder_step",
            Self::SkipStep => "skip_step",
            Self::AddLink => "add_link",
            Self::RemoveLink => "remove_link",
            Self::AddTag => "add_tag",
            Self::RemoveTag => "remove_tag",
            Self::Import => "import",
            Self::Legacy(value) => value,
        }
    }

    /// Parses a stored text form, falling back to `Legacy`.
    pub fn from_text(value: &str) -> Self {
        match value {
            "create" => Self::Create,
            "edit" => Self::Edit,
            "claim" => Self::Claim,
            "start" => Self::Start,
            "block" => Self::Block,
            "complete" => Self::Complete,
            "reopen" => Self::Reopen,
            "cancel" => Self::Cancel,
            "remove" => Self::Remove,
            "restore" => Self::Restore,
            "add_step" => Self::AddStep,
            "start_step" => Self::StartStep,
            "complete_step" => Self::CompleteStep,
            "remove_step" => Self::RemoveStep,
            "reorder_step" => Self::ReorderStep,
            "skip_step" => Self::SkipStep,
            "add_link" => Self::AddLink,
            "remove_link" => Self::RemoveLink,
            "add_tag" => Self::AddTag,
            "remove_tag" => Self::RemoveTag,
            "import" => Self::Import,
            other => Self::Legacy(other.to_owned()),
        }
    }
}

impl fmt::Display for ChangeAction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl Serialize for ChangeAction {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for ChangeAction {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        Ok(Self::from_text(&value))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_actions_round_trip_as_snake_case() {
        let action = ChangeAction::AddStep;
        assert_eq!(action.as_str(), "add_step");
        assert_eq!(ChangeAction::from_text("add_step"), ChangeAction::AddStep);
        assert_eq!(serde_json::to_string(&action).unwrap(), "\"add_step\"");
        assert_eq!(
            serde_json::from_str::<ChangeAction>("\"add_step\"").unwrap(),
            ChangeAction::AddStep
        );
    }

    #[test]
    fn unknown_actions_are_preserved() {
        let action = ChangeAction::from_text("migrate-repository-json");
        assert_eq!(
            action,
            ChangeAction::Legacy("migrate-repository-json".to_owned())
        );
        assert_eq!(action.as_str(), "migrate-repository-json");
        assert_eq!(
            serde_json::to_string(&action).unwrap(),
            "\"migrate-repository-json\""
        );
        assert_eq!(
            serde_json::from_str::<ChangeAction>("\"migrate-repository-json\"").unwrap(),
            ChangeAction::Legacy("migrate-repository-json".to_owned())
        );
    }
}
