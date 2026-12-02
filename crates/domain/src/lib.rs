//! Core domain types for repository state.
//!
//! Every record is a full snapshot at a positive [`Revision`]. All record kinds
//! use the shared [`Status`] lifecycle. Terminal statuses carry a timestamp and
//! reason, and removed or skipped records are tombstones.
//! These types perform no I/O; persistence maps them to the SQLite schema and
//! back.

mod change;
mod context;
mod error;
mod freeform;
mod id;
mod link;
mod meta;
mod plan;
mod repository;
mod status;
mod tags;
mod todo;

pub use change::ChangeAction;
pub use context::{ContextSection, ContextTopic};
pub use error::{StateError, StateErrorCode};
pub use freeform::FreeformRecord;
pub use id::{
    FreeformRecordId, PlanId, RepositoryId, RepositoryKey, Revision, SectionId, StepId, TodoId,
    TopicId,
};
pub use link::{Link, LinkDomain, LinkId, LinkIndex, LinkLookup, LinkType, RecordRef};
pub(crate) use meta::impl_record_access;
pub(crate) use meta::impl_record_meta_mutators;
pub use meta::{
    RecordInfo, RecordLifecycle, RecordMeta, RecordOwner, RecordRevision, RecordTags,
    RecordTimestamps,
};
pub use plan::{Plan, PlanMode, PlanStep};
pub use repository::Repository;
pub use status::{BlockReason, BlockedState, Status, TerminalReason, TerminalState};
pub use tags::{TagError, Tags};
pub use todo::Todo;
