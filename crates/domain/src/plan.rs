use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::{
    PlanId, RecordMeta, RecordOwner, RecordRevision, RecordTags, Revision, Status, StepId,
    TagError, Tags,
};
use crate::{impl_record_access, impl_record_meta_mutators};

/// How a plan's steps are managed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanMode {
    /// Steps are curated directly by a writer.
    #[default]
    Explicit,
    /// Steps are produced or adjusted dynamically during execution.
    Dynamic,
}

impl PlanMode {
    /// Returns the stored text form.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Explicit => "explicit",
            Self::Dynamic => "dynamic",
        }
    }

    /// Parses a stored text form.
    pub fn from_text(value: &str) -> Option<Self> {
        match value {
            "explicit" => Some(Self::Explicit),
            "dynamic" => Some(Self::Dynamic),
            _ => None,
        }
    }
}

/// One step inside a plan snapshot.
///
/// Steps share the plan's revision history and are not independently versioned.
/// Their metadata revision tracks the owning plan snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanStep {
    /// Shared identity, revision, title, status, and timestamps.
    #[serde(flatten)]
    meta: RecordMeta<StepId>,
    /// Detailed instructions for the step.
    pub description: String,
    /// Evidence recorded when the step is completed.
    pub verification: Option<String>,
}

impl PlanStep {
    /// Creates a draft step.
    pub fn new(
        id: StepId,
        title: impl Into<String>,
        description: impl Into<String>,
        created_at: DateTime<Utc>,
    ) -> Self {
        Self {
            meta: RecordMeta::new(id, title, Status::Draft, created_at),
            description: description.into(),
            verification: None,
        }
    }

    /// Returns the step instructions.
    pub fn description(&self) -> &str {
        &self.description
    }

    /// Returns the completion evidence.
    pub fn verification(&self) -> Option<&str> {
        self.verification.as_deref()
    }

    /// Sets the title.
    pub fn set_title(&mut self, title: impl Into<String>) {
        self.meta.set_title(title);
    }

    /// Sets the step instructions.
    pub fn set_description(&mut self, description: impl Into<String>) {
        self.description = description.into();
    }

    /// Sets the completion evidence.
    pub fn set_verification(&mut self, verification: Option<String>) {
        self.verification = verification;
    }
}

impl_record_access!(PlanStep, StepId);
impl_record_meta_mutators!(PlanStep, StepId);

/// One full revision of a plan record, including its complete ordered step list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plan {
    /// Shared identity, revision, title, status, and timestamps.
    #[serde(flatten)]
    meta: RecordMeta<PlanId>,
    /// Outcome the plan is meant to achieve.
    pub description: String,
    /// Whether steps are curated explicitly or adjusted dynamically.
    pub mode: PlanMode,
    /// Stored owner text. Legacy imports preserve values such as `root`.
    pub owner: Option<String>,
    /// Ordered steps. The vector order is the plan order.
    pub steps: Vec<PlanStep>,
    /// Labels used for filtering and grouping.
    pub tags: Tags,
    /// Reason the plan was cancelled.
    pub cancellation_reason: Option<String>,
    /// Evidence recorded when the plan is completed.
    pub verification: Option<String>,
}

/// In-place constructors and mutators for a plan snapshot.
///
/// The command layer validates transitions and appends a changed snapshot as the
/// next revision with a fresh `updated_at`.
impl Plan {
    /// Creates a draft plan at revision 1 with no steps.
    pub fn new(
        id: PlanId,
        title: impl Into<String>,
        description: impl Into<String>,
        created_at: DateTime<Utc>,
    ) -> Self {
        Self {
            meta: RecordMeta::new(id, title, Status::Draft, created_at),
            description: description.into(),
            mode: PlanMode::Explicit,
            owner: None,
            steps: Vec::new(),
            tags: Tags::default(),
            cancellation_reason: None,
            verification: None,
        }
    }

    /// Creates a draft plan with an explicit mode.
    pub fn with_mode(
        id: PlanId,
        title: impl Into<String>,
        description: impl Into<String>,
        mode: PlanMode,
        created_at: DateTime<Utc>,
    ) -> Self {
        let mut plan = Self::new(id, title, description, created_at);
        plan.set_mode(mode);
        plan
    }

    /// Rebuilds a plan from a stored snapshot.
    ///
    /// Use [`Self::new`] or [`Self::with_mode`] for normal construction.
    // The hydration constructor mirrors the plan snapshot columns.
    #[allow(clippy::too_many_arguments)]
    pub fn from_parts(
        meta: RecordMeta<PlanId>,
        description: impl Into<String>,
        mode: PlanMode,
        owner: Option<String>,
        steps: Vec<PlanStep>,
        tags: Tags,
        cancellation_reason: Option<String>,
        verification: Option<String>,
    ) -> Self {
        Self {
            meta,
            description: description.into(),
            mode,
            owner,
            steps,
            tags,
            cancellation_reason,
            verification,
        }
    }

    /// Returns the plan's intended outcome.
    pub fn description(&self) -> &str {
        &self.description
    }

    /// Returns how steps are managed.
    pub fn mode(&self) -> PlanMode {
        self.mode
    }

    /// Returns the stored owner text.
    pub fn owner(&self) -> Option<&str> {
        self.owner.as_deref()
    }

    /// Returns the ordered steps.
    pub fn steps(&self) -> &[PlanStep] {
        &self.steps
    }

    /// Returns the step with `id`, if present.
    pub fn step(&self, id: &StepId) -> Option<&PlanStep> {
        self.steps.iter().find(|step| step.meta.id() == id)
    }

    /// Returns a mutable step with `id`, if present.
    pub fn step_mut(&mut self, id: &StepId) -> Option<&mut PlanStep> {
        self.steps.iter_mut().find(|step| step.meta.id() == id)
    }

    /// Returns the cancellation reason.
    pub fn cancellation_reason(&self) -> Option<&str> {
        self.cancellation_reason.as_deref()
    }

    /// Returns the completion evidence.
    pub fn verification(&self) -> Option<&str> {
        self.verification.as_deref()
    }

    /// Sets the title.
    pub fn set_title(&mut self, title: impl Into<String>) {
        self.meta.set_title(title);
    }

    /// Sets the intended outcome.
    pub fn set_description(&mut self, description: impl Into<String>) {
        self.description = description.into();
    }

    /// Sets how steps are managed.
    pub fn set_mode(&mut self, mode: PlanMode) {
        self.mode = mode;
    }

    /// Sets the stored owner text.
    pub fn set_owner(&mut self, owner: Option<String>) {
        self.owner = owner;
    }

    /// Replaces the step list.
    pub fn set_steps(&mut self, steps: Vec<PlanStep>) {
        self.steps = steps;
        self.sync_step_revisions();
    }

    /// Appends a step.
    pub fn add_step(&mut self, mut step: PlanStep) {
        step.set_revision(self.meta.revision());
        self.steps.push(step);
    }

    /// Sets the snapshot revision and applies it to every step.
    pub fn set_revision(&mut self, revision: Revision) {
        self.meta.set_revision(revision);
        self.sync_step_revisions();
    }

    /// Removes and returns the step with `id`, if present.
    pub fn remove_step(&mut self, id: &StepId) -> Option<PlanStep> {
        let index = self.steps.iter().position(|step| step.meta.id() == id)?;
        Some(self.steps.remove(index))
    }

    /// Sets the cancellation reason.
    pub fn set_cancellation_reason(&mut self, cancellation_reason: Option<String>) {
        self.cancellation_reason = cancellation_reason;
    }

    /// Sets the completion evidence.
    pub fn set_verification(&mut self, verification: Option<String>) {
        self.verification = verification;
    }

    /// Replaces the tags.
    pub fn set_tags(&mut self, tags: Tags) {
        self.tags = tags;
    }

    /// Adds a tag and returns true when it was not already present.
    pub fn add_tag(&mut self, tag: impl Into<String>) -> Result<bool, TagError> {
        self.tags.add(tag)
    }

    /// Removes a tag and returns true when it was present.
    pub fn remove_tag(&mut self, tag: &str) -> bool {
        self.tags.remove(tag)
    }

    fn sync_step_revisions(&mut self) {
        let revision = self.meta.revision();
        for step in &mut self.steps {
            step.set_revision(revision);
        }
    }
}

impl Plan {
    /// Returns true when every non-removed step is completed.
    ///
    /// Completing a plan requires this to hold.
    pub fn can_complete(&self) -> bool {
        self.steps
            .iter()
            .filter(|step| !step.meta.status().is_removed())
            .all(|step| step.meta.status().is_completed())
    }
}

impl_record_access!(Plan, PlanId);
impl_record_meta_mutators!(Plan, PlanId, keep_revision);

impl RecordRevision for Plan {
    fn revision(&self) -> Revision {
        self.meta.revision()
    }
}

impl RecordTags for Plan {
    fn tags(&self) -> &Tags {
        &self.tags
    }
}

impl RecordOwner for Plan {
    fn owner(&self) -> Option<&str> {
        self.owner.as_deref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{RecordInfo, RecordOwner, RecordTags};
    use chrono::{DateTime, Utc};

    #[test]
    fn plan_step_carries_description_and_meta() {
        let at = DateTime::<Utc>::from_timestamp(0, 0).expect("unix epoch");
        let step = PlanStep {
            meta: RecordMeta::from_parts(
                StepId::new("s1"),
                Revision::FIRST,
                "Short title",
                Status::Open,
                at,
                at,
                None,
            ),
            description: "Detailed instructions.".to_owned(),
            verification: None,
        };
        assert_eq!(step.description, "Detailed instructions.");
        assert_eq!(step.title(), "Short title");
    }

    #[test]
    fn plan_mode_defaults_to_explicit() {
        assert_eq!(PlanMode::default(), PlanMode::Explicit);
    }

    #[test]
    fn plan_step_new_creates_a_draft() {
        let at = DateTime::<Utc>::from_timestamp(0, 0).expect("unix epoch");
        let step = PlanStep::new(StepId::new("s1"), "Step", "Do the thing", at);
        assert_eq!(step.meta.status(), &Status::Draft);
        assert_eq!(step.meta.created_at(), at);
        assert_eq!(step.meta.updated_at(), at);
        assert_eq!(step.description(), "Do the thing");
        assert_eq!(step.verification(), None);
    }

    #[test]
    fn plan_new_creates_a_draft_with_no_steps() {
        let at = DateTime::<Utc>::from_timestamp(0, 0).expect("unix epoch");
        let plan = Plan::new(PlanId::new("p1"), "Plan", "Ship it", at);
        assert_eq!(plan.meta.status(), &Status::Draft);
        assert_eq!(plan.meta.revision(), Revision::FIRST);
        assert_eq!(plan.meta.created_at(), at);
        assert_eq!(plan.meta.updated_at(), at);
        assert_eq!(plan.description(), "Ship it");
        assert_eq!(plan.mode(), PlanMode::Explicit);
        assert!(plan.steps().is_empty());
        assert_eq!(plan.owner(), None);
        assert!(plan.tags().is_empty());
    }

    #[test]
    fn plan_with_mode_and_setters_update_fields() {
        let at = DateTime::<Utc>::from_timestamp(0, 0).expect("unix epoch");
        let mut plan = Plan::with_mode(PlanId::new("p1"), "Plan", "Ship it", PlanMode::Dynamic, at);
        assert_eq!(plan.mode(), PlanMode::Dynamic);

        plan.set_title("New title");
        plan.set_status(Status::Active);
        plan.set_description("New description");
        plan.set_owner(Some("alice@example.com".to_owned()));
        plan.set_cancellation_reason(Some("cancelled".to_owned()));
        plan.set_verification(Some("verified".to_owned()));
        plan.set_tags(Tags::try_from(vec!["release".to_owned()]).unwrap());

        let step = PlanStep::new(StepId::new("s1"), "Step", "Do it", at);
        plan.add_step(step);
        assert_eq!(plan.steps().len(), 1);
        assert_eq!(plan.steps()[0].meta.revision(), plan.meta.revision());
        let next = Revision::new(2).expect("valid revision");
        plan.set_revision(next);
        assert_eq!(plan.steps()[0].meta.revision(), next);
        assert!(plan.step(&StepId::new("s1")).is_some());
        plan.step_mut(&StepId::new("s1"))
            .unwrap()
            .set_status(Status::Active);
        assert_eq!(
            plan.step(&StepId::new("s1")).unwrap().meta.status(),
            &Status::Active
        );
        let removed = plan.remove_step(&StepId::new("s1")).unwrap();
        assert_eq!(removed.meta.id(), &StepId::new("s1"));
        assert!(plan.steps().is_empty());

        assert_eq!(plan.meta.title(), "New title");
        assert_eq!(plan.meta.status(), &Status::Active);
        assert_eq!(plan.description(), "New description");
        assert_eq!(plan.owner(), Some("alice@example.com"));
        assert_eq!(RecordOwner::owner(&plan), Some("alice@example.com"));
        assert_eq!(plan.cancellation_reason(), Some("cancelled"));
        assert_eq!(plan.verification(), Some("verified"));
        assert_eq!(
            plan.tags().iter().map(String::as_str).collect::<Vec<_>>(),
            ["release"]
        );
    }
}
