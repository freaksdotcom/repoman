//! Core domain types for repository state.
//!
//! Every record is a full snapshot at a positive [`Revision`]. A tombstone is a
//! snapshot whose `deleted_at` is set and whose status is `removed` where the
//! domain has a status. These types perform no I/O; persistence maps them to the
//! SQLite schema and back.

mod actor;
mod context;
mod error;
mod id;
mod link;
mod plan;
mod repository;
mod status;
mod todo;

pub use actor::{Actor, ActorError};
pub use context::{ContextSection, ContextTopic, HeadingLevel, HeadingLevelError};
pub use error::{StateError, StateErrorCode};
pub use id::{PlanId, RepositoryId, RepositoryKey, Revision, SectionId, StepId, TodoId, TopicId};
pub use link::{Link, LinkDomain, LinkId, LinkType, RecordRef};
pub use plan::{Plan, PlanMode, PlanStep};
pub use repository::Repository;
pub use status::{PlanStatus, StepStatus, TodoStatus};
pub use todo::Todo;

/// An RFC 3339 timestamp stored as text in the database.
///
/// The alias keeps the domain model independent of the SQLite text
/// representation while preserving timezone information.
pub type Timestamp = time::OffsetDateTime;
