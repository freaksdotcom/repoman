use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use repository_state_domain::{
    BlockReason, BlockedState, ChangeAction, ContextTopic, LinkDomain, LinkType, Plan, PlanId,
    PlanMode, PlanStep, Revision, Status, StepId, Tags, TerminalReason, Todo, TodoId, TopicId,
};

use crate::archive::LegacyEvent;
use crate::error::ImportError;
use crate::markdown;

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct LegacyLink {
    #[serde(rename = "type")]
    pub link_type: String,
    pub target: LegacyTarget,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct LegacyTarget {
    pub kind: String,
    pub id: String,
}

#[derive(Debug, Deserialize)]
struct TodoBody {
    id: String,
    title: String,
    #[serde(default)]
    description: String,
    status: String,
    #[serde(default)]
    owner: Option<String>,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    order: i64,
    #[serde(default)]
    verification: Option<String>,
    #[serde(default)]
    blocking_reason: Option<String>,
    #[serde(default)]
    review_after: Option<String>,
    created_at: String,
    updated_at: String,
    #[serde(default)]
    completed_at: Option<String>,
    #[serde(default)]
    removed_at: Option<String>,
    #[serde(default)]
    links: Vec<LegacyLink>,
}

#[derive(Debug, Deserialize)]
struct ContextBody {
    id: String,
    content: String,
    status: String,
    #[serde(default)]
    tags: Vec<String>,
    created_at: String,
    updated_at: String,
    #[serde(default)]
    removed_at: Option<String>,
    #[serde(default)]
    links: Vec<LegacyLink>,
}

#[derive(Debug, Deserialize)]
struct PlanBody {
    id: String,
    title: String,
    objective: String,
    #[serde(default)]
    mode: Option<String>,
    status: String,
    #[serde(default)]
    owner: Option<String>,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    links: Vec<LegacyLink>,
    #[serde(default)]
    steps: Vec<StepBody>,
    #[serde(default)]
    blocking_reason: Option<String>,
    #[serde(default)]
    cancellation_reason: Option<String>,
    #[serde(default)]
    verification: Option<String>,
    created_at: String,
    updated_at: String,
    #[serde(default)]
    started_at: Option<String>,
    #[serde(default)]
    completed_at: Option<String>,
    #[serde(default)]
    cancelled_at: Option<String>,
    #[serde(default)]
    removed_at: Option<String>,
}

#[derive(Debug, Deserialize)]
struct StepBody {
    id: String,
    description: String,
    status: String,
    #[serde(default)]
    verification: Option<String>,
    #[serde(default)]
    created_at: Option<String>,
    #[serde(default)]
    updated_at: Option<String>,
    #[serde(default)]
    started_at: Option<String>,
    #[serde(default)]
    completed_at: Option<String>,
}

/// Maps one todo event to a todo snapshot and its current links.
pub fn map_todo(
    event: &LegacyEvent,
    revision: Revision,
) -> Result<(Todo, Vec<LegacyLink>), ImportError> {
    let body: TodoBody = serde_json::from_str(&event.body)?;
    let created_at = parse_time(&body.created_at, &event.id)?;
    let updated_at = parse_time(&body.updated_at, &event.id)?;
    let completed_at = parse_opt_time(body.completed_at.as_deref(), &event.id)?;
    let removed_at = parse_opt_time(body.removed_at.as_deref(), &event.id)?;
    let review_after = parse_opt_time(body.review_after.as_deref(), &event.id)?;

    let mut todo = Todo::new(TodoId::new(body.id), body.title, created_at);
    todo.set_revision(revision);
    todo.set_status(todo_status(
        &body.status,
        completed_at,
        removed_at,
        updated_at,
        body.blocking_reason.as_deref(),
        review_after,
        &event.id,
    )?);
    todo.set_description(body.description);
    todo.set_owner(body.owner);
    todo.set_sort_order(body.order);
    todo.set_verification(body.verification);
    todo.set_tags(
        Tags::try_from(body.tags)
            .map_err(|error| ImportError::invalid(&event.id, error.to_string()))?,
    );

    todo.touch(updated_at);

    Ok((todo, body.links))
}

/// Maps one context event to a context snapshot and its current links.
pub fn map_context(
    event: &LegacyEvent,
    revision: Revision,
) -> Result<(ContextTopic, Vec<LegacyLink>), ImportError> {
    let body: ContextBody = serde_json::from_str(&event.body)?;
    let created_at = parse_time(&body.created_at, &event.id)?;
    let updated_at = parse_time(&body.updated_at, &event.id)?;
    let removed_at = parse_opt_time(body.removed_at.as_deref(), &event.id)?;
    let parsed = markdown::parse_context(&body.content, &body.id);

    let mut topic = ContextTopic::new(
        TopicId::new(body.id),
        parsed.title,
        parsed.description,
        created_at,
    );
    topic.set_last_verified_at(parsed.last_verified.map(|date| {
        date.and_hms_opt(0, 0, 0)
            .expect("midnight is a valid time")
            .and_utc()
    }));
    topic.set_revision(revision);
    topic.set_status(context_status(
        &body.status,
        updated_at,
        removed_at,
        &event.id,
    )?);
    topic.set_sections(parsed.sections);
    topic.set_tags(
        Tags::try_from(body.tags)
            .map_err(|error| ImportError::invalid(&event.id, error.to_string()))?,
    );

    topic.touch(updated_at);

    Ok((topic, body.links))
}

/// Maps one plan event to a plan snapshot and its current links.
pub fn map_plan(
    event: &LegacyEvent,
    revision: Revision,
) -> Result<(Plan, Vec<LegacyLink>), ImportError> {
    let body: PlanBody = serde_json::from_str(&event.body)?;
    let created_at = parse_time(&body.created_at, &event.id)?;
    let updated_at = parse_time(&body.updated_at, &event.id)?;
    let completed_at = parse_opt_time(body.completed_at.as_deref(), &event.id)?;
    let cancelled_at = parse_opt_time(body.cancelled_at.as_deref(), &event.id)?;
    let removed_at = parse_opt_time(body.removed_at.as_deref(), &event.id)?;

    let mut plan = Plan::new(PlanId::new(body.id), body.title, body.objective, created_at);
    plan.set_revision(revision);
    plan.set_status(plan_status(
        &body.status,
        completed_at,
        cancelled_at,
        removed_at,
        updated_at,
        body.blocking_reason.as_deref(),
        &event.id,
    )?);
    plan.set_mode(plan_mode(body.mode.as_deref(), &event.id)?);
    plan.set_owner(body.owner);
    plan.set_tags(
        Tags::try_from(body.tags)
            .map_err(|error| ImportError::invalid(&event.id, error.to_string()))?,
    );
    plan.set_cancellation_reason(body.cancellation_reason);
    plan.set_verification(body.verification);
    plan.set_started_at(parse_opt_time(body.started_at.as_deref(), &event.id)?);
    plan.touch(updated_at);

    let steps = map_steps(&body.steps, created_at, &event.id)?;
    plan.set_steps(steps);

    Ok((plan, body.links))
}

/// Maps a legacy action name to a change action.
pub fn change_action(value: Option<&str>) -> ChangeAction {
    let Some(value) = value else {
        return ChangeAction::Import;
    };
    match value {
        "add" | "created" | "added" => ChangeAction::Create,
        "updated" | "edited" => ChangeAction::Edit,
        "claimed" => ChangeAction::Claim,
        "started" | "resumed" => ChangeAction::Start,
        "blocked" | "deferred" | "waiting" => ChangeAction::Block,
        "completed" => ChangeAction::Complete,
        "reopened" => ChangeAction::Reopen,
        "cancelled" => ChangeAction::Cancel,
        "removed" => ChangeAction::Remove,
        "restored" => ChangeAction::Restore,
        "step-added" => ChangeAction::AddStep,
        "step-started" => ChangeAction::StartStep,
        "step-completed" => ChangeAction::CompleteStep,
        "step-removed" => ChangeAction::RemoveStep,
        "step-reordered" => ChangeAction::ReorderStep,
        "step-skipped" => ChangeAction::SkipStep,
        "link-added" => ChangeAction::AddLink,
        "link-removed" => ChangeAction::RemoveLink,
        "tag-added" => ChangeAction::AddTag,
        "tag-removed" => ChangeAction::RemoveTag,
        other => ChangeAction::Legacy(other.to_owned()),
    }
}

/// Maps a legacy link target kind to a link domain.
pub fn link_domain(kind: &str, event_id: &str) -> Result<LinkDomain, ImportError> {
    match kind {
        "todo" => Ok(LinkDomain::Todo),
        "context" => Ok(LinkDomain::Context),
        "plan" => Ok(LinkDomain::Plan),
        other => Err(ImportError::invalid(
            event_id,
            format!("unknown link target kind {other:?}"),
        )),
    }
}

/// Maps a legacy link type string.
pub fn link_type(value: &str, event_id: &str) -> Result<LinkType, ImportError> {
    match value {
        "tracks" => Ok(LinkType::Tracks),
        "informed_by" => Ok(LinkType::InformedBy),
        "references" => Ok(LinkType::References),
        "supersedes" => Ok(LinkType::Supersedes),
        other => Err(ImportError::invalid(
            event_id,
            format!("unknown link type {other:?}"),
        )),
    }
}

fn map_steps(
    steps: &[StepBody],
    plan_created_at: DateTime<Utc>,
    event_id: &str,
) -> Result<Vec<PlanStep>, ImportError> {
    let mut mapped_steps = Vec::with_capacity(steps.len());
    for step in steps {
        let created_at =
            parse_opt_time(step.created_at.as_deref(), event_id)?.unwrap_or(plan_created_at);
        let updated_at =
            parse_opt_time(step.updated_at.as_deref(), event_id)?.unwrap_or(created_at);
        let title = derive_step_title(&step.description, &step.id);
        let mut mapped = PlanStep::new(
            StepId::new(step.id.clone()),
            title,
            step.description.clone(),
            created_at,
        );
        let completed_at = parse_opt_time(step.completed_at.as_deref(), event_id)?;
        mapped.set_status(step_status(
            &step.status,
            completed_at,
            updated_at,
            event_id,
        )?);
        mapped.set_verification(step.verification.clone());
        mapped.set_started_at(parse_opt_time(step.started_at.as_deref(), event_id)?);
        mapped.touch(updated_at);
        mapped_steps.push(mapped);
    }
    Ok(mapped_steps)
}

pub(crate) fn parse_time(value: &str, event_id: &str) -> Result<DateTime<Utc>, ImportError> {
    DateTime::parse_from_rfc3339(value)
        .map(|value| value.with_timezone(&Utc))
        .map_err(|error| {
            ImportError::invalid(event_id, format!("invalid timestamp {value:?}: {error}"))
        })
}

fn parse_opt_time(
    value: Option<&str>,
    event_id: &str,
) -> Result<Option<DateTime<Utc>>, ImportError> {
    value.map(|value| parse_time(value, event_id)).transpose()
}

fn todo_status(
    value: &str,
    completed_at: Option<DateTime<Utc>>,
    removed_at: Option<DateTime<Utc>>,
    updated_at: DateTime<Utc>,
    blocking_reason: Option<&str>,
    review_after: Option<DateTime<Utc>>,
    event_id: &str,
) -> Result<Status, ImportError> {
    match value {
        "open" => Ok(Status::Open),
        "in_progress" => Ok(Status::Active),
        "blocked" | "waiting" | "deferred" => Ok(Status::Blocked(BlockedState {
            reason: blocking_reason.map(|text| BlockReason::Text(text.to_owned())),
            review_after,
        })),
        "done" => Ok(Status::terminal(
            completed_at.unwrap_or(updated_at),
            TerminalReason::Completed,
        )),
        "removed" => Ok(Status::terminal(
            removed_at.or(completed_at).unwrap_or(updated_at),
            TerminalReason::Removed,
        )),
        other => Err(ImportError::invalid(
            event_id,
            format!("unknown todo status {other:?}"),
        )),
    }
}

fn context_status(
    value: &str,
    updated_at: DateTime<Utc>,
    removed_at: Option<DateTime<Utc>>,
    event_id: &str,
) -> Result<Status, ImportError> {
    match value {
        "current" | "active" => Ok(Status::Active),
        "draft" => Ok(Status::Draft),
        "open" => Ok(Status::Open),
        "blocked" => Ok(Status::Blocked(BlockedState::new())),
        "completed" => Ok(Status::terminal(updated_at, TerminalReason::Completed)),
        "cancelled" => Ok(Status::terminal(updated_at, TerminalReason::Cancelled)),
        "removed" => Ok(Status::terminal(
            removed_at.unwrap_or(updated_at),
            TerminalReason::Removed,
        )),
        other => Err(ImportError::invalid(
            event_id,
            format!("unknown context status {other:?}"),
        )),
    }
}

fn plan_status(
    value: &str,
    completed_at: Option<DateTime<Utc>>,
    cancelled_at: Option<DateTime<Utc>>,
    removed_at: Option<DateTime<Utc>>,
    updated_at: DateTime<Utc>,
    blocking_reason: Option<&str>,
    event_id: &str,
) -> Result<Status, ImportError> {
    match value {
        "draft" => Ok(Status::Draft),
        "open" => Ok(Status::Open),
        "active" => Ok(Status::Active),
        "blocked" => Ok(Status::Blocked(BlockedState {
            reason: blocking_reason.map(|text| BlockReason::Text(text.to_owned())),
            review_after: None,
        })),
        "completed" => Ok(Status::terminal(
            completed_at.unwrap_or(updated_at),
            TerminalReason::Completed,
        )),
        "cancelled" => Ok(Status::terminal(
            cancelled_at.or(completed_at).unwrap_or(updated_at),
            TerminalReason::Cancelled,
        )),
        "removed" => Ok(Status::terminal(
            removed_at.or(completed_at).unwrap_or(updated_at),
            TerminalReason::Removed,
        )),
        other => Err(ImportError::invalid(
            event_id,
            format!("unknown plan status {other:?}"),
        )),
    }
}

fn step_status(
    value: &str,
    completed_at: Option<DateTime<Utc>>,
    updated_at: DateTime<Utc>,
    event_id: &str,
) -> Result<Status, ImportError> {
    match value {
        "pending" => Ok(Status::Draft),
        "open" => Ok(Status::Open),
        "in_progress" | "active" => Ok(Status::Active),
        "blocked" => Ok(Status::Blocked(BlockedState::new())),
        "completed" | "done" => Ok(Status::terminal(
            completed_at.unwrap_or(updated_at),
            TerminalReason::Completed,
        )),
        "cancelled" => Ok(Status::terminal(
            completed_at.unwrap_or(updated_at),
            TerminalReason::Cancelled,
        )),
        "skipped" => Ok(Status::terminal(
            completed_at.unwrap_or(updated_at),
            TerminalReason::Skipped,
        )),
        "removed" => Ok(Status::terminal(
            completed_at.unwrap_or(updated_at),
            TerminalReason::Removed,
        )),
        other => Err(ImportError::invalid(
            event_id,
            format!("unknown step status {other:?}"),
        )),
    }
}

fn plan_mode(value: Option<&str>, event_id: &str) -> Result<PlanMode, ImportError> {
    match value.unwrap_or("explicit") {
        "explicit" => Ok(PlanMode::Explicit),
        "dynamic" => Ok(PlanMode::Dynamic),
        other => Err(ImportError::invalid(
            event_id,
            format!("unknown plan mode {other:?}"),
        )),
    }
}

fn derive_step_title(description: &str, fallback: &str) -> String {
    let first_line = description.lines().next().unwrap_or("").trim();
    let title = if first_line.is_empty() {
        description.trim()
    } else {
        first_line
    };
    let capped: String = title.chars().take(200).collect();
    if capped.trim().is_empty() {
        fallback.to_owned()
    } else {
        capped
    }
}
