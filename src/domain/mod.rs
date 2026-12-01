//! Core domain types for repository state.
//!
//! Every record is a full snapshot at a positive [`Revision`]. Plans, context
//! topics, and links mark tombstones with `deleted_at`; todos use status
//! `deleted` and `completed_at`. These types perform no I/O; persistence maps
//! them to the SQLite schema and back.

mod actor;
mod change;
mod context;
mod error;
mod id;
mod link;
mod meta;
mod plan;
mod repository;
mod status;
mod store;
mod todo;

pub use actor::{Actor, ActorError};
pub use change::ChangeAction;
pub use context::{ContextSection, ContextTopic};
pub use error::{StateError, StateErrorCode};
pub use id::{PlanId, RepositoryId, RepositoryKey, Revision, SectionId, StepId, TodoId, TopicId};
pub use link::{Link, LinkDomain, LinkId, LinkIndex, LinkLookup, LinkType, RecordRef};
pub(crate) use meta::impl_record_access;
pub use meta::{
    RecordInfo, RecordLifecycle, RecordMeta, RecordRevision, RecordTags, RecordTimestamps,
};
pub use plan::{Plan, PlanMode, PlanStep};
pub use repository::Repository;
pub use status::Status;
pub use store::{RecordFilter, RecordStore, SearchHit};
pub use todo::Todo;
