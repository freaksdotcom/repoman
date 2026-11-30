use std::fmt;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Stable machine-readable error code.
///
/// The kebab-case serialized form is part of the CLI contract. [`Self::as_str`]
/// returns the same text without depending on serde.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum StateErrorCode {
    StateStoreUninitialized,
    StateStoreSchemaTooNew,
    StateStoreBusy,
    StateStoreIo,
    StateInvalidRecord,
    StateStaleRevision,
    StateRequestConflict,
    StateDanglingLink,
    StateActorUnresolved,
    StateInvalidTransition,
    StateLimitExceeded,
    StateImportSourceInvalid,
    StateImportUnsupportedSchema,
    StateImportConflict,
    StateEmbeddingUnconfigured,
    StateEmbeddingUnavailable,
    StateVectorModelMismatch,
    StateVectorUnavailable,
    StateResponseTooLarge,
    RepositoryAdoptionConflict,
}

impl StateErrorCode {
    /// Returns the stable text code.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::StateStoreUninitialized => "state-store-uninitialized",
            Self::StateStoreSchemaTooNew => "state-store-schema-too-new",
            Self::StateStoreBusy => "state-store-busy",
            Self::StateStoreIo => "state-store-io",
            Self::StateInvalidRecord => "state-invalid-record",
            Self::StateStaleRevision => "state-stale-revision",
            Self::StateRequestConflict => "state-request-conflict",
            Self::StateDanglingLink => "state-dangling-link",
            Self::StateActorUnresolved => "state-actor-unresolved",
            Self::StateInvalidTransition => "state-invalid-transition",
            Self::StateLimitExceeded => "state-limit-exceeded",
            Self::StateImportSourceInvalid => "state-import-source-invalid",
            Self::StateImportUnsupportedSchema => "state-import-unsupported-schema",
            Self::StateImportConflict => "state-import-conflict",
            Self::StateEmbeddingUnconfigured => "state-embedding-unconfigured",
            Self::StateEmbeddingUnavailable => "state-embedding-unavailable",
            Self::StateVectorModelMismatch => "state-vector-model-mismatch",
            Self::StateVectorUnavailable => "state-vector-unavailable",
            Self::StateResponseTooLarge => "state-response-too-large",
            Self::RepositoryAdoptionConflict => "repository-adoption-conflict",
        }
    }
}

impl fmt::Display for StateErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Structured command error.
#[derive(Debug, Clone, PartialEq, Error, Serialize, Deserialize)]
#[error("{code}: {message}")]
pub struct StateError {
    pub code: StateErrorCode,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<serde_json::Value>,
}

impl StateError {
    /// Builds an error with no structured details.
    pub fn new(code: StateErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            details: None,
        }
    }

    /// Attaches structured details such as a field name and limit.
    pub fn with_details(mut self, details: serde_json::Value) -> Self {
        self.details = Some(details);
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_code_serializes_as_its_text() {
        let codes = [
            StateErrorCode::StateStoreUninitialized,
            StateErrorCode::StateStoreSchemaTooNew,
            StateErrorCode::StateStoreBusy,
            StateErrorCode::StateStoreIo,
            StateErrorCode::StateInvalidRecord,
            StateErrorCode::StateStaleRevision,
            StateErrorCode::StateRequestConflict,
            StateErrorCode::StateDanglingLink,
            StateErrorCode::StateActorUnresolved,
            StateErrorCode::StateInvalidTransition,
            StateErrorCode::StateLimitExceeded,
            StateErrorCode::StateImportSourceInvalid,
            StateErrorCode::StateImportUnsupportedSchema,
            StateErrorCode::StateImportConflict,
            StateErrorCode::StateEmbeddingUnconfigured,
            StateErrorCode::StateEmbeddingUnavailable,
            StateErrorCode::StateVectorModelMismatch,
            StateErrorCode::StateVectorUnavailable,
            StateErrorCode::StateResponseTooLarge,
            StateErrorCode::RepositoryAdoptionConflict,
        ];
        for code in codes {
            assert_eq!(
                serde_json::to_string(&code).unwrap(),
                format!("\"{}\"", code.as_str())
            );
        }
    }

    #[test]
    fn state_error_displays_code_and_message() {
        let error = StateError::new(StateErrorCode::StateStoreBusy, "retry later");
        assert_eq!(error.to_string(), "state-store-busy: retry later");
    }
}
