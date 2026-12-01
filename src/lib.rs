//! Repository state domain model.
//!
//! The types in [`domain`] describe one full snapshot revision of each record.
//! They are storage- and CLI-neutral. Persistence and the command layer convert
//! to and from these values at their own boundaries.

pub mod domain;
pub mod store;
