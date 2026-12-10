//! `repository-state plans` command.

use std::collections::HashSet;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail};
use chrono::{DateTime, Utc};
use clap::{Args, Subcommand};
use repository_state_domain::{
    BlockReason, BlockedState, Link, Plan, PlanId, PlanMode, PlanStep, RecordInfo, RecordRef,
    RecordTags, RepositoryKey, Status, StepId, Tags,
};
use repository_state_store::{RecordFilter, RecordStore};
use repository_state_store_sqlite::{SqliteStore, diagnostics};
use serde::Serialize;

use crate::output::{format_history, write_stdout};
use crate::record_ref::ReferenceKind;
use crate::store::{open_existing, resolve_record_target, resolve_repository_key};

const STATUS_VALUES: &str = "draft, open, active, blocked, completed, cancelled, removed, all";

/// Plan subcommands.
#[derive(Debug, Subcommand)]
pub enum PlanCommand {
    /// Read one complete plan record.
    Read(ReadArgs),
    /// Alias for `read`.
    Show(ReadArgs),
    /// List plan summaries.
    List(ListArgs),
    /// Add a plan.
    Add(PlanAddArgs),
    /// Edit a draft plan.
    Edit(PlanEditArgs),
    /// Start a draft explicit plan.
    Start(PlanEventArgs),
    /// Block an active plan.
    Block(PlanBlockArgs),
    /// Resume a blocked plan.
    Resume(PlanEventArgs),
    /// Cancel a live plan.
    Cancel(PlanCancelArgs),
    /// Complete an active plan.
    Complete(PlanCompleteArgs),
    /// Remove a live plan.
    Remove(RemoveArgs),
    /// Restore a removed plan.
    Restore(PlanEventArgs),
    /// Manage plan steps.
    Step(StepArgs),
    /// Show a plan's revision history.
    History(PlanEventArgs),
}

/// Arguments for `plans read` and `plans show`.
#[derive(Debug, Args)]
pub struct ReadArgs {
    /// Exact plan ID.
    pub plan_id: String,
    /// Include removed plans.
    #[arg(long)]
    pub include_removed: bool,
}

/// Arguments for `plans list`.
#[derive(Debug, Args, Default)]
pub struct ListArgs {
    /// Filter by status. Repeat for multiple statuses.
    #[arg(long, value_name = "STATUS")]
    pub status: Vec<String>,
    /// Include removed plans.
    #[arg(long)]
    pub include_removed: bool,
    /// Filter by tag.
    #[arg(long)]
    pub tag: Option<String>,
    /// Filter by owner.
    #[arg(long)]
    pub owner: Option<String>,
    /// Maximum number of plans to return.
    #[arg(long)]
    pub limit: Option<usize>,
    /// Pagination cursor. Not implemented yet.
    #[arg(long)]
    pub cursor: Option<String>,
    /// Field projection. Not implemented yet.
    #[arg(long)]
    pub fields: Option<String>,
}

/// Arguments for `plans remove`.
#[derive(Debug, Args)]
pub struct RemoveArgs {
    /// Exact plan ID.
    pub plan_id: String,
    /// Confirm the removal.
    #[arg(long)]
    pub approved: bool,
}

/// Arguments for `plans add`.
#[derive(Debug, Args)]
pub struct PlanAddArgs {
    /// Plan title.
    pub title: String,
    /// Exact plan ID.
    #[arg(long = "id")]
    pub plan_id: String,
    /// Plan objective.
    #[arg(long)]
    pub objective: String,
    /// Step management mode: explicit or dynamic.
    #[arg(long, default_value = "explicit")]
    pub mode: String,
    /// Plan owner.
    #[arg(long)]
    pub owner: Option<String>,
    /// Plan tag. Repeat for multiple tags.
    #[arg(long = "tag", value_name = "TAG")]
    pub tags: Vec<String>,
    /// Initial step as STEP_ID DESCRIPTION. Repeat for multiple steps.
    #[arg(long = "step", num_args = 2, value_names = ["STEP_ID", "DESCRIPTION"])]
    pub steps: Vec<String>,
}

/// Arguments for `plans edit`.
#[derive(Debug, Args)]
pub struct PlanEditArgs {
    /// Exact plan ID.
    pub plan_id: String,
    /// Replacement title.
    #[arg(long)]
    pub title: Option<String>,
    /// Replacement objective.
    #[arg(long)]
    pub objective: Option<String>,
    /// Replacement owner.
    #[arg(long)]
    pub owner: Option<String>,
    /// Clear the owner.
    #[arg(long)]
    pub clear_owner: bool,
}

/// Arguments for plan commands that need only a plan ID.
#[derive(Debug, Args)]
pub struct PlanEventArgs {
    /// Exact plan ID.
    pub plan_id: String,
}

/// Arguments for `plans block`.
#[derive(Debug, Args)]
pub struct PlanBlockArgs {
    /// Exact plan ID.
    pub plan_id: String,
    /// Reason the plan is blocked.
    #[arg(long)]
    pub reason: String,
}

/// Arguments for `plans cancel`.
#[derive(Debug, Args)]
pub struct PlanCancelArgs {
    /// Exact plan ID.
    pub plan_id: String,
    /// Reason the plan is cancelled.
    #[arg(long)]
    pub reason: String,
}

/// Arguments for `plans complete`.
#[derive(Debug, Args)]
pub struct PlanCompleteArgs {
    /// Exact plan ID.
    pub plan_id: String,
    /// Evidence that the plan is complete.
    #[arg(long)]
    pub verification: String,
}

/// Arguments for the nested `plans step` command.
#[derive(Debug, Args)]
pub struct StepArgs {
    #[command(subcommand)]
    pub command: StepCommand,
}

/// Plan step subcommands.
#[derive(Debug, Subcommand)]
pub enum StepCommand {
    /// Add a step.
    Add(StepAddArgs),
    /// Edit step text fields.
    Edit(StepEditArgs),
    /// Remove a pending step.
    Remove(StepEventArgs),
    /// Reorder a pending step.
    Reorder(StepReorderArgs),
    /// Start a pending step.
    Start(StepEventArgs),
    /// Complete an active step.
    Complete(StepCompleteArgs),
    /// Skip a pending or active step.
    Skip(StepCompleteArgs),
}

impl StepCommand {
    fn plan_id(&self) -> &str {
        match self {
            Self::Add(args) => &args.plan_id,
            Self::Edit(args) => &args.plan_id,
            Self::Remove(args) => &args.plan_id,
            Self::Reorder(args) => &args.plan_id,
            Self::Start(args) => &args.plan_id,
            Self::Complete(args) => &args.plan_id,
            Self::Skip(args) => &args.plan_id,
        }
    }

    fn plan_id_mut(&mut self) -> &mut String {
        match self {
            Self::Add(args) => &mut args.plan_id,
            Self::Edit(args) => &mut args.plan_id,
            Self::Remove(args) => &mut args.plan_id,
            Self::Reorder(args) => &mut args.plan_id,
            Self::Start(args) => &mut args.plan_id,
            Self::Complete(args) => &mut args.plan_id,
            Self::Skip(args) => &mut args.plan_id,
        }
    }
}

/// Arguments for `plans step add`.
#[derive(Debug, Args)]
pub struct StepAddArgs {
    /// Exact plan ID.
    pub plan_id: String,
    /// Step ID.
    pub step_id: String,
    /// Step instructions.
    pub description: String,
    /// Explicit step title. Defaults to the first description line.
    #[arg(long)]
    pub title: Option<String>,
}

/// Arguments for `plans step edit`.
#[derive(Debug, Args)]
pub struct StepEditArgs {
    /// Exact plan ID.
    pub plan_id: String,
    /// Step ID.
    pub step_id: String,
    /// Replacement step title.
    #[arg(long)]
    pub title: Option<String>,
    /// Replacement step instructions.
    #[arg(long)]
    pub description: Option<String>,
    /// Replacement verification or skip reason.
    #[arg(long)]
    pub verification: Option<String>,
    /// Clear verification.
    #[arg(long)]
    pub clear_verification: bool,
}

/// Arguments for step actions that need only a plan and step ID.
#[derive(Debug, Args)]
pub struct StepEventArgs {
    /// Exact plan ID.
    pub plan_id: String,
    /// Step ID.
    pub step_id: String,
}

/// Arguments for `plans step reorder`.
#[derive(Debug, Args)]
pub struct StepReorderArgs {
    /// Exact plan ID.
    pub plan_id: String,
    /// Step ID.
    pub step_id: String,
    /// One-based target position.
    #[arg(long)]
    pub position: usize,
}

/// Arguments for `plans step complete` and `plans step skip`.
#[derive(Debug, Args)]
pub struct StepCompleteArgs {
    /// Exact plan ID.
    pub plan_id: String,
    /// Step ID.
    pub step_id: String,
    /// Optional verification or skip reason.
    #[arg(long)]
    pub verification: Option<String>,
}

struct Entry {
    repository_key: RepositoryKey,
    plan: Plan,
}

/// Runs a plan subcommand. A bare `plans` lists summaries.
pub fn run(
    repo: Option<PathBuf>,
    db: Option<PathBuf>,
    json: bool,
    all_repos: bool,
    command: Option<PlanCommand>,
) -> anyhow::Result<()> {
    let command = command.unwrap_or(PlanCommand::List(ListArgs::default()));
    if all_repos && !matches!(command, PlanCommand::List(_)) {
        bail!("--all-repos is only supported by plans list");
    }
    match command {
        PlanCommand::List(args) => run_list(repo, db, json, all_repos, args),
        PlanCommand::Read(args) | PlanCommand::Show(args) => {
            run_read(repo, db, json, all_repos, args)
        }
        PlanCommand::Add(args) => run_add(repo, db, json, args),
        PlanCommand::Edit(args) => run_edit(repo, db, json, args),
        PlanCommand::Start(args) => run_start(repo, db, json, args),
        PlanCommand::Block(args) => run_block(repo, db, json, args),
        PlanCommand::Resume(args) => run_resume(repo, db, json, args),
        PlanCommand::Cancel(args) => run_cancel(repo, db, json, args),
        PlanCommand::Complete(args) => run_complete(repo, db, json, args),
        PlanCommand::Remove(args) => run_remove(repo, db, json, args),
        PlanCommand::Restore(args) => run_restore(repo, db, json, args),
        PlanCommand::Step(args) => run_step(repo, db, json, all_repos, args),
        PlanCommand::History(args) => run_history(repo, db, json, args),
    }
}

fn run_list(
    repo: Option<PathBuf>,
    db: Option<PathBuf>,
    json: bool,
    all_repos: bool,
    args: ListArgs,
) -> anyhow::Result<()> {
    if args.cursor.is_some() || args.fields.is_some() {
        bail!("--cursor and --fields are not implemented yet");
    }
    for status in &args.status {
        validate_status(status)?;
    }
    if args.status.iter().any(|status| status == "all") && args.status.len() > 1 {
        bail!("--status all cannot be combined with other statuses");
    }
    let (store, database_path) = open_existing(db)?;
    let entries = load_entries(&store, &database_path, repo, all_repos)?;
    let entries = filter_entries(entries, &args);
    let entries = limit_entries(sort_entries(entries), args.limit);
    if json {
        write_stdout(&summary_json(&store, &entries, all_repos)?)?;
    } else {
        write_stdout(&human_list(&entries, all_repos))?;
    }
    Ok(())
}

fn run_read(
    repo: Option<PathBuf>,
    db: Option<PathBuf>,
    json: bool,
    all_repos: bool,
    args: ReadArgs,
) -> anyhow::Result<()> {
    if all_repos {
        bail!("--all-repos cannot be used with an exact plan read");
    }
    let (store, _) = open_existing(db)?;
    let (repository_key, plan_id) =
        resolve_record_target(repo, &args.plan_id, ReferenceKind::Plan)?;
    let plan = load_plan(&store, &repository_key, &plan_id, args.include_removed)?;
    let links = store.links_from(&repository_key, &RecordRef::plan(plan.id()))?;
    if json {
        write_stdout(&serde_json::to_string_pretty(&plan_record(
            &plan, None, &links,
        ))?)
    } else {
        write_stdout(&human_plan(&plan))
    }
}

fn run_add(
    repo: Option<PathBuf>,
    db: Option<PathBuf>,
    json: bool,
    args: PlanAddArgs,
) -> anyhow::Result<()> {
    let (mut store, _) = open_existing(db)?;
    let repository_key = resolve_repository_key(repo)?;
    let plan = add_plan(&mut store, &repository_key, args)?;
    write_plan_result(&store, &repository_key, &plan, json, "added")
}

fn run_edit(
    repo: Option<PathBuf>,
    db: Option<PathBuf>,
    json: bool,
    args: PlanEditArgs,
) -> anyhow::Result<()> {
    let (mut store, _) = open_existing(db)?;
    let (repository_key, plan_id) =
        resolve_record_target(repo, &args.plan_id, ReferenceKind::Plan)?;
    let mut args = args;
    args.plan_id = plan_id;
    let plan = edit_plan(&mut store, &repository_key, args)?;
    write_plan_result(&store, &repository_key, &plan, json, "edited")
}

fn run_start(
    repo: Option<PathBuf>,
    db: Option<PathBuf>,
    json: bool,
    args: PlanEventArgs,
) -> anyhow::Result<()> {
    let (mut store, _) = open_existing(db)?;
    let (repository_key, plan_id) =
        resolve_record_target(repo, &args.plan_id, ReferenceKind::Plan)?;
    let plan = start_plan(&mut store, &repository_key, &plan_id)?;
    write_plan_result(&store, &repository_key, &plan, json, "started")
}

fn run_block(
    repo: Option<PathBuf>,
    db: Option<PathBuf>,
    json: bool,
    args: PlanBlockArgs,
) -> anyhow::Result<()> {
    let (mut store, _) = open_existing(db)?;
    let (repository_key, plan_id) =
        resolve_record_target(repo, &args.plan_id, ReferenceKind::Plan)?;
    let mut args = args;
    args.plan_id = plan_id;
    let plan = block_plan(&mut store, &repository_key, &args)?;
    write_plan_result(&store, &repository_key, &plan, json, "blocked")
}

fn run_resume(
    repo: Option<PathBuf>,
    db: Option<PathBuf>,
    json: bool,
    args: PlanEventArgs,
) -> anyhow::Result<()> {
    let (mut store, _) = open_existing(db)?;
    let (repository_key, plan_id) =
        resolve_record_target(repo, &args.plan_id, ReferenceKind::Plan)?;
    let plan = resume_plan(&mut store, &repository_key, &plan_id)?;
    write_plan_result(&store, &repository_key, &plan, json, "resumed")
}

fn run_cancel(
    repo: Option<PathBuf>,
    db: Option<PathBuf>,
    json: bool,
    args: PlanCancelArgs,
) -> anyhow::Result<()> {
    let (mut store, _) = open_existing(db)?;
    let (repository_key, plan_id) =
        resolve_record_target(repo, &args.plan_id, ReferenceKind::Plan)?;
    let mut args = args;
    args.plan_id = plan_id;
    let plan = cancel_plan(&mut store, &repository_key, &args)?;
    write_plan_result(&store, &repository_key, &plan, json, "cancelled")
}

fn run_complete(
    repo: Option<PathBuf>,
    db: Option<PathBuf>,
    json: bool,
    args: PlanCompleteArgs,
) -> anyhow::Result<()> {
    let (mut store, _) = open_existing(db)?;
    let (repository_key, plan_id) =
        resolve_record_target(repo, &args.plan_id, ReferenceKind::Plan)?;
    let mut args = args;
    args.plan_id = plan_id;
    let plan = complete_plan(&mut store, &repository_key, &args)?;
    write_plan_result(&store, &repository_key, &plan, json, "completed")
}

fn run_restore(
    repo: Option<PathBuf>,
    db: Option<PathBuf>,
    json: bool,
    args: PlanEventArgs,
) -> anyhow::Result<()> {
    let (mut store, _) = open_existing(db)?;
    let (repository_key, plan_id) =
        resolve_record_target(repo, &args.plan_id, ReferenceKind::Plan)?;
    let plan = restore_plan(&mut store, &repository_key, &plan_id)?;
    write_plan_result(&store, &repository_key, &plan, json, "restored")
}

fn run_history(
    repo: Option<PathBuf>,
    db: Option<PathBuf>,
    json: bool,
    args: PlanEventArgs,
) -> anyhow::Result<()> {
    let (repository_key, plan_id) =
        resolve_record_target(repo, &args.plan_id, ReferenceKind::Plan)?;
    validate_plan_id(&plan_id)?;
    let (store, _) = open_existing(db)?;
    let entries = store.plan_history(&repository_key, &PlanId::new(&plan_id))?;
    if entries.is_empty() {
        bail!("plan not found: {}", plan_id);
    }
    if json {
        write_stdout(&serde_json::to_string_pretty(&entries)?)
    } else {
        write_stdout(&format_history(&entries))
    }
}

fn add_plan(
    store: &mut SqliteStore,
    repository: &RepositoryKey,
    args: PlanAddArgs,
) -> anyhow::Result<Plan> {
    validate_plan_id(&args.plan_id)?;
    if store
        .plan(repository, &PlanId::new(&args.plan_id))?
        .is_some()
    {
        bail!("plan ID already exists: {}", args.plan_id);
    }
    let title = validate_plan_title(&args.title)?;
    let objective = validate_objective(&args.objective)?;
    let mode = PlanMode::from_text(&args.mode).ok_or_else(|| {
        anyhow!(
            "invalid plan mode {:?}; expected explicit or dynamic",
            args.mode
        )
    })?;
    let owner = plan_owner(args.owner.as_deref())?;
    let tags = plan_tags(args.tags)?;
    if !args.steps.len().is_multiple_of(2) {
        bail!("--step requires STEP_ID and DESCRIPTION");
    }
    let now = Utc::now();
    let mut plan = Plan::with_mode(PlanId::new(&args.plan_id), title, objective, mode, now);
    plan.set_owner(owner);
    plan.set_tags(tags);
    if mode == PlanMode::Dynamic {
        plan.set_status(Status::Active);
        plan.set_started_at(Some(now));
    }
    let mut step_ids = HashSet::new();
    for pair in args.steps.chunks_exact(2) {
        let step_id = &pair[0];
        validate_step_id(step_id)?;
        if !step_ids.insert(step_id.clone()) {
            bail!("step IDs must be unique: {step_id}");
        }
        let description = validate_step_description(&pair[1])?;
        let title = derive_step_title(&description, step_id);
        plan.add_step(PlanStep::new(StepId::new(step_id), title, description, now));
    }
    Ok(store.save_plan(repository, plan, None)?)
}

fn edit_plan(
    store: &mut SqliteStore,
    repository: &RepositoryKey,
    args: PlanEditArgs,
) -> anyhow::Result<Plan> {
    if args.title.is_none() && args.objective.is_none() && args.owner.is_none() && !args.clear_owner
    {
        bail!("edit requires at least one changed field");
    }
    let current = load_plan(store, repository, &args.plan_id, false)?;
    if current.status() != &Status::Draft {
        bail!("only draft plans can be edited");
    }
    let mut plan = current.clone();
    if let Some(title) = args.title.as_deref() {
        plan.set_title(validate_plan_title(title)?);
    }
    if let Some(objective) = args.objective.as_deref() {
        plan.set_description(validate_objective(objective)?);
    }
    if let Some(owner) = args.owner.as_deref() {
        plan.set_owner(plan_owner(Some(owner))?);
    }
    if args.clear_owner {
        plan.set_owner(None);
    }
    if plan == current {
        bail!("plan is unchanged: {}", args.plan_id);
    }
    plan.touch(Utc::now());
    save_plan_checked(store, repository, plan)
}

fn start_plan(
    store: &mut SqliteStore,
    repository: &RepositoryKey,
    plan_id: &str,
) -> anyhow::Result<Plan> {
    let mut plan = load_plan(store, repository, plan_id, false)?;
    if plan.mode() != PlanMode::Explicit || plan.status() != &Status::Draft {
        bail!("only draft explicit plans can be started");
    }
    let now = Utc::now();
    plan.set_status(Status::Active);
    if plan.meta().started_at().is_none() {
        plan.set_started_at(Some(now));
    }
    plan.touch(now);
    save_plan_checked(store, repository, plan)
}

fn block_plan(
    store: &mut SqliteStore,
    repository: &RepositoryKey,
    args: &PlanBlockArgs,
) -> anyhow::Result<Plan> {
    let reason = args.reason.trim();
    if reason.is_empty() {
        bail!("reason must be a non-empty string");
    }
    let mut plan = load_plan(store, repository, &args.plan_id, false)?;
    if plan.status() != &Status::Active {
        bail!("only active plans can be blocked");
    }
    plan.set_status(Status::Blocked(BlockedState {
        reason: Some(BlockReason::Text(reason.to_owned())),
        review_after: None,
    }));
    plan.touch(Utc::now());
    save_plan_checked(store, repository, plan)
}

fn resume_plan(
    store: &mut SqliteStore,
    repository: &RepositoryKey,
    plan_id: &str,
) -> anyhow::Result<Plan> {
    let mut plan = load_plan(store, repository, plan_id, false)?;
    if plan.status().blocked_state().is_none() {
        bail!("only blocked plans can be resumed");
    }
    plan.set_status(Status::Active);
    plan.touch(Utc::now());
    save_plan_checked(store, repository, plan)
}

fn cancel_plan(
    store: &mut SqliteStore,
    repository: &RepositoryKey,
    args: &PlanCancelArgs,
) -> anyhow::Result<Plan> {
    let reason = args.reason.trim();
    if reason.is_empty() {
        bail!("reason must be a non-empty string");
    }
    let mut plan = load_plan(store, repository, &args.plan_id, false)?;
    if plan.status().is_terminal() {
        bail!("only non-terminal plans can be cancelled");
    }
    plan.set_cancellation_reason(Some(reason.to_owned()));
    plan.mark_cancelled(Utc::now());
    save_plan_checked(store, repository, plan)
}

fn complete_plan(
    store: &mut SqliteStore,
    repository: &RepositoryKey,
    args: &PlanCompleteArgs,
) -> anyhow::Result<Plan> {
    let mut plan = load_plan(store, repository, &args.plan_id, false)?;
    if plan.status() != &Status::Active {
        bail!("only active plans can be completed");
    }
    if !plan.can_complete() {
        let incomplete = plan
            .steps()
            .iter()
            .filter(|step| !step.status().is_removed() && !step.status().is_completed())
            .map(|step| step.id().as_str())
            .collect::<Vec<_>>();
        bail!("plan has incomplete steps: {}", incomplete.join(", "));
    }
    let verification = args.verification.trim();
    if verification.is_empty() {
        bail!("verification must be a non-empty string");
    }
    plan.set_verification(Some(verification.to_owned()));
    plan.mark_completed(Utc::now());
    save_plan_checked(store, repository, plan)
}

fn restore_plan(
    store: &mut SqliteStore,
    repository: &RepositoryKey,
    plan_id: &str,
) -> anyhow::Result<Plan> {
    let mut plan = store
        .plan(repository, &PlanId::new(plan_id))?
        .ok_or_else(|| anyhow!("plan not found: {plan_id}"))?;
    if !plan.status().is_removed() {
        bail!("only removed plans can be restored");
    }
    let now = Utc::now();
    let status = if plan.mode() == PlanMode::Explicit && plan.meta().started_at().is_none() {
        Status::Draft
    } else {
        if plan.meta().started_at().is_none() {
            plan.set_started_at(Some(now));
        }
        Status::Active
    };
    plan.set_cancellation_reason(None);
    plan.set_verification(None);
    plan.set_status(status);
    plan.touch(now);
    save_plan_checked(store, repository, plan)
}

fn validate_plan_id(value: &str) -> anyhow::Result<()> {
    let bytes = value.as_bytes();
    let valid = (1..=64).contains(&bytes.len())
        && bytes.first().is_some_and(u8::is_ascii_alphanumeric)
        && bytes.last().is_some_and(u8::is_ascii_alphanumeric)
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'-');
    if valid {
        Ok(())
    } else {
        bail!("plan ID must contain 1-64 lowercase letters, digits, or internal hyphens")
    }
}

fn validate_plan_title(value: &str) -> anyhow::Result<String> {
    let value = value.trim();
    if !(1..=200).contains(&value.chars().count()) {
        bail!("title must contain 1-200 characters");
    }
    Ok(value.to_owned())
}

fn validate_objective(value: &str) -> anyhow::Result<String> {
    let value = value.trim();
    if value.is_empty() {
        bail!("objective must be non-empty");
    }
    if value.len() > 4 * 1024 {
        bail!("objective must contain at most 4 KiB");
    }
    Ok(value.to_owned())
}

fn plan_owner(value: Option<&str>) -> anyhow::Result<Option<String>> {
    match value {
        Some(value) => {
            let value = value.trim();
            if value.is_empty() {
                bail!("owner must be a non-empty string or --clear-owner");
            }
            Ok(Some(value.to_owned()))
        }
        None => Ok(None),
    }
}

fn plan_tags(tags: Vec<String>) -> anyhow::Result<Tags> {
    let tags = Tags::try_from(tags)?;
    if tags.len() > 32 {
        bail!("a plan may carry at most 32 tags");
    }
    Ok(tags)
}

fn run_remove(
    repo: Option<PathBuf>,
    db: Option<PathBuf>,
    json: bool,
    args: RemoveArgs,
) -> anyhow::Result<()> {
    let (mut store, _) = open_existing(db)?;
    let (repository_key, plan_id) =
        resolve_record_target(repo, &args.plan_id, ReferenceKind::Plan)?;
    let mut args = args;
    args.plan_id = plan_id;
    let plan = remove_plan(&mut store, &repository_key, &args)?;
    write_plan_result(&store, &repository_key, &plan, json, "removed")
}

fn remove_plan(
    store: &mut SqliteStore,
    repository: &RepositoryKey,
    args: &RemoveArgs,
) -> anyhow::Result<Plan> {
    if !args.approved {
        bail!("remove requires explicit approval via --approved");
    }
    let current = load_plan(store, repository, &args.plan_id, false)?;
    if current.status().is_terminal() {
        bail!("only live plans can be removed");
    }
    let revision = current.meta().revision();
    let mut plan = current;
    plan.mark_removed(Utc::now());
    Ok(store.save_plan(repository, plan, Some(revision))?)
}

fn write_plan_result(
    store: &SqliteStore,
    repository: &RepositoryKey,
    plan: &Plan,
    json: bool,
    action: &str,
) -> anyhow::Result<()> {
    if json {
        let links = store.links_from(repository, &RecordRef::plan(plan.id()))?;
        write_stdout(&serde_json::to_string_pretty(&plan_record(
            plan, None, &links,
        ))?)
    } else {
        write_stdout(&format!("{action} {}  {}\n", plan.id(), plan.title()))
    }
}

fn run_step(
    repo: Option<PathBuf>,
    db: Option<PathBuf>,
    json: bool,
    all_repos: bool,
    args: StepArgs,
) -> anyhow::Result<()> {
    if all_repos {
        bail!("--all-repos cannot be used with plans step");
    }
    let mut args = args;
    let plan_arg = args.command.plan_id().to_owned();
    let (repository_key, plan_id) = resolve_record_target(repo, &plan_arg, ReferenceKind::Plan)?;
    *args.command.plan_id_mut() = plan_id;
    let (mut store, _) = open_existing(db)?;
    let (plan, action, step_id) = match args.command {
        StepCommand::Add(args) => {
            let step_id = args.step_id.clone();
            (
                step_add(&mut store, &repository_key, args)?,
                "step added",
                step_id,
            )
        }
        StepCommand::Edit(args) => {
            let step_id = args.step_id.clone();
            (
                step_edit(&mut store, &repository_key, args)?,
                "step edited",
                step_id,
            )
        }
        StepCommand::Remove(args) => {
            let step_id = args.step_id.clone();
            (
                step_remove(&mut store, &repository_key, args)?,
                "step removed",
                step_id,
            )
        }
        StepCommand::Reorder(args) => {
            let step_id = args.step_id.clone();
            (
                step_reorder(&mut store, &repository_key, args)?,
                "step reordered",
                step_id,
            )
        }
        StepCommand::Start(args) => {
            let step_id = args.step_id.clone();
            (
                step_start(&mut store, &repository_key, args)?,
                "step started",
                step_id,
            )
        }
        StepCommand::Complete(args) => {
            let step_id = args.step_id.clone();
            (
                step_complete(&mut store, &repository_key, args)?,
                "step completed",
                step_id,
            )
        }
        StepCommand::Skip(args) => {
            let step_id = args.step_id.clone();
            (
                step_skip(&mut store, &repository_key, args)?,
                "step skipped",
                step_id,
            )
        }
    };
    write_step_result(&store, &repository_key, &plan, json, action, &step_id)
}

fn step_add(
    store: &mut SqliteStore,
    repository: &RepositoryKey,
    args: StepAddArgs,
) -> anyhow::Result<Plan> {
    let mut plan = load_plan(store, repository, &args.plan_id, false)?;
    ensure_step_structure_mutable(&plan)?;
    validate_step_id(&args.step_id)?;
    if plan.step(&StepId::new(&args.step_id)).is_some() {
        bail!("step ID already exists: {}", args.step_id);
    }
    let description = validate_step_description(&args.description)?;
    let now = Utc::now();
    let title = match args.title.as_deref() {
        Some(title) => validate_step_title(title)?,
        None => derive_step_title(&description, &args.step_id),
    };
    plan.add_step(PlanStep::new(
        StepId::new(&args.step_id),
        title,
        description,
        now,
    ));
    plan.touch(now);
    save_plan_checked(store, repository, plan)
}

fn step_edit(
    store: &mut SqliteStore,
    repository: &RepositoryKey,
    args: StepEditArgs,
) -> anyhow::Result<Plan> {
    if args.title.is_none()
        && args.description.is_none()
        && args.verification.is_none()
        && !args.clear_verification
    {
        bail!("step edit requires at least one changed field");
    }
    let mut plan = load_plan(store, repository, &args.plan_id, false)?;
    if plan.status().is_terminal() {
        bail!("step fields cannot be edited on a terminal plan");
    }
    let step_id = StepId::new(&args.step_id);
    let before = plan
        .step(&step_id)
        .cloned()
        .ok_or_else(|| anyhow!("step does not exist: {}", args.step_id))?;
    let now = Utc::now();
    let step = plan.step_mut(&step_id).expect("step exists");
    if let Some(title) = args.title.as_deref() {
        step.set_title(validate_step_title(title)?);
    }
    if let Some(description) = args.description.as_deref() {
        let description = validate_step_description(description)?;
        step.set_description(description);
    }
    if let Some(verification) = args.verification.as_deref() {
        step.set_verification(optional_text(Some(verification)));
    }
    if args.clear_verification {
        step.set_verification(None);
    }
    if step == &before {
        bail!("step is unchanged: {}", args.step_id);
    }
    step.touch(now);
    plan.touch(now);
    save_plan_checked(store, repository, plan)
}

fn step_remove(
    store: &mut SqliteStore,
    repository: &RepositoryKey,
    args: StepEventArgs,
) -> anyhow::Result<Plan> {
    let mut plan = load_plan(store, repository, &args.plan_id, false)?;
    ensure_step_structure_mutable(&plan)?;
    let step = plan
        .step(&StepId::new(&args.step_id))
        .ok_or_else(|| anyhow!("step does not exist: {}", args.step_id))?;
    if !is_pending(step.status()) {
        bail!("started or terminal steps cannot be removed");
    }
    plan.remove_step(&StepId::new(&args.step_id));
    plan.touch(Utc::now());
    save_plan_checked(store, repository, plan)
}

fn step_reorder(
    store: &mut SqliteStore,
    repository: &RepositoryKey,
    args: StepReorderArgs,
) -> anyhow::Result<Plan> {
    let mut plan = load_plan(store, repository, &args.plan_id, false)?;
    ensure_step_structure_mutable(&plan)?;
    let step_id = StepId::new(&args.step_id);
    let step = plan
        .step(&step_id)
        .ok_or_else(|| anyhow!("step does not exist: {}", args.step_id))?;
    if !is_pending(step.status()) {
        bail!("only pending steps can be reordered");
    }
    let len = plan.steps().len();
    if args.position == 0 || args.position > len {
        bail!("step position is outside the plan");
    }
    let mut steps = plan.steps().to_vec();
    let index = steps
        .iter()
        .position(|step| step.id() == &step_id)
        .expect("step exists");
    let step = steps.remove(index);
    steps.insert(args.position - 1, step);
    plan.set_steps(steps);
    plan.touch(Utc::now());
    save_plan_checked(store, repository, plan)
}

fn step_start(
    store: &mut SqliteStore,
    repository: &RepositoryKey,
    args: StepEventArgs,
) -> anyhow::Result<Plan> {
    let mut plan = load_plan(store, repository, &args.plan_id, false)?;
    ensure_plan_active(&plan)?;
    let now = Utc::now();
    let step = plan
        .step_mut(&StepId::new(&args.step_id))
        .ok_or_else(|| anyhow!("step does not exist: {}", args.step_id))?;
    if !is_pending(step.status()) {
        bail!("only pending steps can be started");
    }
    step.set_status(Status::Active);
    step.set_started_at(Some(now));
    step.touch(now);
    plan.touch(now);
    save_plan_checked(store, repository, plan)
}

fn step_complete(
    store: &mut SqliteStore,
    repository: &RepositoryKey,
    args: StepCompleteArgs,
) -> anyhow::Result<Plan> {
    let mut plan = load_plan(store, repository, &args.plan_id, false)?;
    ensure_plan_active(&plan)?;
    let verification = optional_text(args.verification.as_deref());
    let now = Utc::now();
    let step = plan
        .step_mut(&StepId::new(&args.step_id))
        .ok_or_else(|| anyhow!("step does not exist: {}", args.step_id))?;
    if step.status() != &Status::Active {
        bail!("only active steps can be completed");
    }
    step.set_verification(verification);
    step.mark_completed(now);
    plan.touch(now);
    save_plan_checked(store, repository, plan)
}

fn step_skip(
    store: &mut SqliteStore,
    repository: &RepositoryKey,
    args: StepCompleteArgs,
) -> anyhow::Result<Plan> {
    let mut plan = load_plan(store, repository, &args.plan_id, false)?;
    ensure_plan_active(&plan)?;
    let verification = optional_text(args.verification.as_deref());
    let now = Utc::now();
    let step = plan
        .step_mut(&StepId::new(&args.step_id))
        .ok_or_else(|| anyhow!("step does not exist: {}", args.step_id))?;
    if !is_pending(step.status()) && step.status() != &Status::Active {
        bail!("only pending or active steps can be skipped");
    }
    if step.meta().started_at().is_none() {
        step.set_started_at(Some(now));
    }
    step.set_verification(verification);
    step.mark_skipped(now);
    plan.touch(now);
    save_plan_checked(store, repository, plan)
}

fn ensure_step_structure_mutable(plan: &Plan) -> anyhow::Result<()> {
    let mutable = matches!(
        (plan.mode(), plan.status()),
        (PlanMode::Explicit, Status::Draft) | (PlanMode::Dynamic, Status::Active)
    );
    if mutable {
        Ok(())
    } else {
        bail!("plan step structure is frozen")
    }
}

fn ensure_plan_active(plan: &Plan) -> anyhow::Result<()> {
    if plan.status() == &Status::Active {
        Ok(())
    } else {
        bail!("steps can run only while the plan is active")
    }
}

fn is_pending(status: &Status) -> bool {
    matches!(status, Status::Draft | Status::Open)
}

fn optional_text(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToOwned::to_owned)
}

fn validate_step_id(value: &str) -> anyhow::Result<()> {
    let bytes = value.as_bytes();
    let valid = (1..=64).contains(&bytes.len())
        && bytes.first().is_some_and(u8::is_ascii_alphanumeric)
        && bytes.last().is_some_and(u8::is_ascii_alphanumeric)
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'-');
    if valid {
        Ok(())
    } else {
        bail!("step ID must contain 1-64 lowercase letters, digits, or internal hyphens")
    }
}

fn derive_step_title(description: &str, fallback: &str) -> String {
    let first_line = description.lines().next().unwrap_or("").trim();
    let title = if first_line.is_empty() {
        description.trim()
    } else {
        first_line
    };
    let capped = title.chars().take(200).collect::<String>();
    if capped.trim().is_empty() {
        fallback.to_owned()
    } else {
        capped
    }
}

fn validate_step_title(value: &str) -> anyhow::Result<String> {
    let value = value.trim();
    if !(1..=200).contains(&value.chars().count()) {
        bail!("step title must contain 1-200 characters");
    }
    Ok(value.to_owned())
}

fn validate_step_description(value: &str) -> anyhow::Result<String> {
    let value = value.trim();
    if value.is_empty() {
        bail!("step description must be non-empty");
    }
    if value.len() > 16 * 1024 {
        bail!("step description must contain at most 16 KiB");
    }
    Ok(value.to_owned())
}

fn save_plan_checked(
    store: &mut SqliteStore,
    repository: &RepositoryKey,
    plan: Plan,
) -> anyhow::Result<Plan> {
    let revision = plan.meta().revision();
    Ok(store.save_plan(repository, plan, Some(revision))?)
}

fn write_step_result(
    store: &SqliteStore,
    repository: &RepositoryKey,
    plan: &Plan,
    json: bool,
    action: &str,
    step_id: &str,
) -> anyhow::Result<()> {
    if json {
        let links = store.links_from(repository, &RecordRef::plan(plan.id()))?;
        write_stdout(&serde_json::to_string_pretty(&plan_record(
            plan, None, &links,
        ))?)
    } else {
        write_stdout(&format!("{action} {}  {}\n", plan.id(), step_id))
    }
}

fn load_plan(
    store: &SqliteStore,
    repository: &RepositoryKey,
    plan_id: &str,
    include_removed: bool,
) -> anyhow::Result<Plan> {
    let plan = store
        .plan(repository, &PlanId::new(plan_id))?
        .ok_or_else(|| anyhow!("plan not found: {plan_id}"))?;
    if !include_removed && plan.status().is_removed() {
        bail!("plan not found: {plan_id}");
    }
    Ok(plan)
}

fn load_entries(
    store: &SqliteStore,
    database_path: &Path,
    repo: Option<PathBuf>,
    all_repos: bool,
) -> anyhow::Result<Vec<Entry>> {
    let filter = RecordFilter {
        include_removed: true,
        ..RecordFilter::default()
    };
    if all_repos {
        if repo.is_some() {
            bail!("--repo and --all-repos cannot be combined");
        }
        let diagnostics = diagnostics::diagnose(database_path)?;
        let mut entries = Vec::new();
        for repository in diagnostics.repositories {
            let repository_key = RepositoryKey::new(repository.repository_key);
            for plan in store.plans(&repository_key, &filter)? {
                entries.push(Entry {
                    repository_key: repository_key.clone(),
                    plan,
                });
            }
        }
        return Ok(entries);
    }

    let repository_key = resolve_repository_key(repo)?;
    Ok(store
        .plans(&repository_key, &filter)?
        .into_iter()
        .map(|plan| Entry {
            repository_key: repository_key.clone(),
            plan,
        })
        .collect())
}

fn filter_entries(entries: Vec<Entry>, args: &ListArgs) -> Vec<Entry> {
    let explicit_status = !args.status.is_empty();
    let all_statuses = args.status.iter().any(|status| status == "all");
    entries
        .into_iter()
        .filter(|entry| {
            let plan = &entry.plan;
            let status = plan.status();
            if !args.include_removed && status.is_removed() {
                return false;
            }
            if explicit_status
                && !all_statuses
                && !args
                    .status
                    .iter()
                    .any(|filter| matches_status(status, filter))
            {
                return false;
            }
            if let Some(owner) = args.owner.as_deref()
                && plan.owner() != Some(owner)
            {
                return false;
            }
            if let Some(tag) = args.tag.as_deref()
                && !plan.tags().contains(tag)
            {
                return false;
            }
            true
        })
        .collect()
}

fn matches_status(status: &Status, filter: &str) -> bool {
    match filter {
        "draft" => matches!(status, Status::Draft),
        "open" => matches!(status, Status::Open),
        "active" => matches!(status, Status::Active),
        "blocked" => matches!(status, Status::Blocked(_)),
        "completed" => status.is_completed(),
        "cancelled" => status.is_cancelled(),
        "removed" => status.is_removed(),
        _ => false,
    }
}

fn validate_status(status: &str) -> anyhow::Result<()> {
    if matches!(
        status,
        "draft" | "open" | "active" | "blocked" | "completed" | "cancelled" | "removed" | "all"
    ) {
        Ok(())
    } else {
        bail!("invalid status {status:?}; expected one of: {STATUS_VALUES}")
    }
}

fn sort_entries(mut entries: Vec<Entry>) -> Vec<Entry> {
    entries.sort_by(|left, right| {
        left.repository_key
            .as_str()
            .cmp(right.repository_key.as_str())
            .then_with(|| left.plan.id().cmp(right.plan.id()))
    });
    entries
}

fn limit_entries(mut entries: Vec<Entry>, limit: Option<usize>) -> Vec<Entry> {
    if let Some(limit) = limit {
        entries.truncate(limit);
    }
    entries
}

pub(crate) fn plan_status_label(status: &Status) -> &'static str {
    match status {
        Status::Draft => "draft",
        Status::Open => "open",
        Status::Active => "active",
        Status::Blocked(_) => "blocked",
        Status::Terminal(state) if state.reason.is_removed() => "removed",
        Status::Terminal(state) => state.reason.as_str(),
    }
}

#[derive(Debug, Serialize)]
struct JsonLink {
    #[serde(rename = "type")]
    link_type: &'static str,
    target: JsonTarget,
}

#[derive(Debug, Serialize)]
struct JsonTarget {
    kind: &'static str,
    id: String,
}

fn json_links(links: &[Link]) -> Vec<JsonLink> {
    let mut links = links
        .iter()
        .map(|link| JsonLink {
            link_type: link.link_type().as_str(),
            target: JsonTarget {
                kind: link.target().domain.as_str(),
                id: link.target().id.clone(),
            },
        })
        .collect::<Vec<_>>();
    links.sort_by(|left, right| {
        left.link_type
            .cmp(right.link_type)
            .then_with(|| left.target.kind.cmp(right.target.kind))
            .then_with(|| left.target.id.cmp(&right.target.id))
    });
    links
}

#[derive(Debug, Serialize)]
struct PlanSummary {
    id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    record_ref: Option<String>,
    title: String,
    status: &'static str,
    owner: Option<String>,
    updated_at: DateTime<Utc>,
    current_step_ids: Vec<String>,
    tags: Vec<String>,
    links: Vec<JsonLink>,
    #[serde(skip_serializing_if = "Option::is_none")]
    repository_key: Option<String>,
}

#[derive(Debug, Serialize)]
struct PlanRecord {
    id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    record_ref: Option<String>,
    title: String,
    description: String,
    mode: &'static str,
    status: &'static str,
    owner: Option<String>,
    tags: Vec<String>,
    steps: Vec<PlanStepRecord>,
    cancellation_reason: Option<String>,
    verification: Option<String>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    started_at: Option<DateTime<Utc>>,
    terminal_at: Option<DateTime<Utc>>,
    links: Vec<JsonLink>,
    #[serde(skip_serializing_if = "Option::is_none")]
    repository_key: Option<String>,
}

#[derive(Debug, Serialize)]
struct PlanStepRecord {
    id: String,
    title: String,
    description: String,
    status: &'static str,
    verification: Option<String>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    started_at: Option<DateTime<Utc>>,
    terminal_at: Option<DateTime<Utc>>,
}

pub(crate) fn current_step_ids(plan: &Plan) -> Vec<String> {
    let active = plan
        .steps()
        .iter()
        .filter(|step| step.status() == &Status::Active)
        .map(|step| step.id().as_str().to_owned())
        .collect::<Vec<_>>();
    if !active.is_empty() {
        return active;
    }
    plan.steps()
        .iter()
        .find(|step| matches!(step.status(), Status::Draft | Status::Open))
        .map(|step| vec![step.id().as_str().to_owned()])
        .unwrap_or_default()
}

fn summary_json(store: &SqliteStore, entries: &[Entry], all_repos: bool) -> anyhow::Result<String> {
    let summaries = entries
        .iter()
        .map(|entry| {
            let links =
                store.links_from(&entry.repository_key, &RecordRef::plan(entry.plan.id()))?;
            Ok(PlanSummary {
                id: entry.plan.id().as_str().to_owned(),
                record_ref: all_repos.then(|| {
                    format!(
                        "plan:{}:{}",
                        entry.repository_key.as_str(),
                        entry.plan.id().as_str()
                    )
                }),
                title: entry.plan.title().into_owned(),
                status: plan_status_label(entry.plan.status()),
                owner: entry.plan.owner().map(ToOwned::to_owned),
                updated_at: entry.plan.meta().updated_at(),
                current_step_ids: current_step_ids(&entry.plan),
                tags: entry.plan.tags().iter().cloned().collect(),
                links: json_links(&links),
                repository_key: all_repos.then(|| entry.repository_key.as_str().to_owned()),
            })
        })
        .collect::<anyhow::Result<Vec<_>>>()?;
    Ok(serde_json::to_string_pretty(&summaries)?)
}

fn plan_record(plan: &Plan, repository_key: Option<&str>, links: &[Link]) -> PlanRecord {
    let id = plan.id().as_str().to_owned();
    PlanRecord {
        record_ref: repository_key.map(|key| format!("plan:{key}:{id}")),
        id,
        title: plan.title().into_owned(),
        description: plan.description().to_owned(),
        mode: plan.mode().as_str(),
        status: plan_status_label(plan.status()),
        owner: plan.owner().map(ToOwned::to_owned),
        tags: plan.tags().iter().cloned().collect(),
        steps: plan.steps().iter().map(plan_step_record).collect(),
        cancellation_reason: plan.cancellation_reason().map(ToOwned::to_owned),
        verification: plan.verification().map(ToOwned::to_owned),
        created_at: plan.meta().created_at(),
        updated_at: plan.meta().updated_at(),
        started_at: plan.meta().started_at(),
        terminal_at: plan.status().terminal_at(),
        links: json_links(links),
        repository_key: repository_key.map(ToOwned::to_owned),
    }
}

fn plan_step_record(step: &repository_state_domain::PlanStep) -> PlanStepRecord {
    PlanStepRecord {
        id: step.id().as_str().to_owned(),
        title: step.title().into_owned(),
        description: step.description().to_owned(),
        status: plan_status_label(step.status()),
        verification: step.verification().map(ToOwned::to_owned),
        created_at: step.meta().created_at(),
        updated_at: step.meta().updated_at(),
        started_at: step.meta().started_at(),
        terminal_at: step.status().terminal_at(),
    }
}

fn human_list(entries: &[Entry], all_repos: bool) -> String {
    if entries.is_empty() {
        return "No plans.\n".to_owned();
    }
    let width = entries
        .iter()
        .map(|entry| plan_status_label(entry.plan.status()).len())
        .max()
        .unwrap_or(0);
    let mut output = String::new();
    for entry in entries {
        let status = plan_status_label(entry.plan.status());
        let owner = entry
            .plan
            .owner()
            .map(|owner| format!(" @{owner}"))
            .unwrap_or_default();
        let id = if all_repos {
            format!(
                "plan:{}:{}",
                entry.repository_key.as_str(),
                entry.plan.id().as_str()
            )
        } else {
            entry.plan.id().as_str().to_owned()
        };
        let _ = writeln!(
            output,
            "{status:<width$}  {id}  {}{owner}",
            entry.plan.title()
        );
    }
    output
}

fn human_plan(plan: &Plan) -> String {
    let mut output = String::new();
    let _ = writeln!(output, "# {}", plan.title());
    output.push('\n');
    let _ = writeln!(output, "status: {}", plan_status_label(plan.status()));
    if let Some(owner) = plan.owner() {
        let _ = writeln!(output, "owner: {owner}");
    }
    let _ = writeln!(output, "mode: {}", plan.mode().as_str());
    let _ = writeln!(
        output,
        "updated_at: {}",
        plan.meta().updated_at().to_rfc3339()
    );
    if let Some(started_at) = plan.meta().started_at() {
        let _ = writeln!(output, "started_at: {}", started_at.to_rfc3339());
    }
    if let Some(terminal_at) = plan.status().terminal_at() {
        let _ = writeln!(output, "terminal_at: {}", terminal_at.to_rfc3339());
    }
    if !plan.tags().is_empty() {
        let _ = writeln!(
            output,
            "tags: {}",
            plan.tags().iter().cloned().collect::<Vec<_>>().join(", ")
        );
    }
    if let Some(verification) = plan.verification() {
        let _ = writeln!(output, "verification: {verification}");
    }
    if let Some(reason) = plan.cancellation_reason() {
        let _ = writeln!(output, "cancellation_reason: {reason}");
    }
    if !plan.description().trim().is_empty() {
        output.push('\n');
        output.push_str(plan.description().trim());
        output.push('\n');
    }
    if !plan.steps().is_empty() {
        output.push_str("\n## Steps\n");
        for (index, step) in plan.steps().iter().enumerate() {
            let _ = writeln!(output, "\n{}. {}", index + 1, step.title());
            let _ = writeln!(output, "   id: {}", step.id());
            let _ = writeln!(output, "   status: {}", plan_status_label(step.status()));
            if !step.description().trim().is_empty() && step.description() != step.title() {
                output.push('\n');
                for line in step.description().trim().lines() {
                    output.push_str("   ");
                    output.push_str(line);
                    output.push('\n');
                }
            }
            if let Some(verification) = step.verification() {
                let _ = writeln!(output, "   verification: {verification}");
            }
        }
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{DateTime, Utc};
    use repository_state_domain::{PlanMode, PlanStep, Revision, StepId, TerminalReason};

    fn at(seconds: i64) -> DateTime<Utc> {
        DateTime::from_timestamp(seconds, 0).expect("valid timestamp")
    }

    fn entry(plan: Plan) -> Entry {
        Entry {
            repository_key: RepositoryKey::new("repo1"),
            plan,
        }
    }

    fn plan(id: &str, status: Status) -> Plan {
        let mut plan = Plan::new(PlanId::new(id), id, "Objective", at(0));
        plan.set_status(status);
        plan
    }

    #[test]
    fn history_lists_plan_revisions_newest_first() {
        let mut store = SqliteStore::open_in_memory().unwrap();
        let repository = RepositoryKey::new("repo1");
        store
            .save_plan(&repository, plan("p1", Status::Draft), None)
            .unwrap();

        let mut edited = store
            .plan(&repository, &PlanId::new("p1"))
            .unwrap()
            .unwrap();
        edited.set_title("Edited");
        edited.touch(at(2));
        store
            .save_plan(&repository, edited, Some(Revision::FIRST))
            .unwrap();

        let mut removed = store
            .plan(&repository, &PlanId::new("p1"))
            .unwrap()
            .unwrap();
        removed.mark_removed(at(3));
        store
            .save_plan(
                &repository,
                removed,
                Some(Revision::FIRST.checked_next().unwrap()),
            )
            .unwrap();

        let mut restored = store
            .plan(&repository, &PlanId::new("p1"))
            .unwrap()
            .unwrap();
        restored.set_status(Status::Draft);
        restored.touch(at(4));
        store
            .save_plan(&repository, restored, Some(Revision::new(3).unwrap()))
            .unwrap();

        let history = store.plan_history(&repository, &PlanId::new("p1")).unwrap();
        assert_eq!(
            history
                .iter()
                .map(|entry| entry.revision.get())
                .collect::<Vec<_>>(),
            [4, 3, 2, 1]
        );
        assert_eq!(
            history
                .iter()
                .map(|entry| entry.action.as_ref().map(|action| action.as_str()))
                .collect::<Vec<_>>(),
            [
                Some("restore"),
                Some("remove"),
                Some("edit"),
                Some("create")
            ]
        );
        assert_eq!(history[2].title, "Edited");
        assert!(crate::output::format_history(&history).contains("3  remove  removed"));
    }

    fn remove_args(plan_id: &str, approved: bool) -> RemoveArgs {
        RemoveArgs {
            plan_id: plan_id.to_owned(),
            approved,
        }
    }

    fn plan_add_args(plan_id: &str, mode: &str, steps: &[(&str, &str)]) -> PlanAddArgs {
        PlanAddArgs {
            title: "Plan title".to_owned(),
            plan_id: plan_id.to_owned(),
            objective: "Objective".to_owned(),
            mode: mode.to_owned(),
            owner: None,
            tags: Vec::new(),
            steps: steps
                .iter()
                .flat_map(|(id, description)| [(*id).to_owned(), (*description).to_owned()])
                .collect(),
        }
    }

    fn plan_block_args(plan_id: &str, reason: &str) -> PlanBlockArgs {
        PlanBlockArgs {
            plan_id: plan_id.to_owned(),
            reason: reason.to_owned(),
        }
    }

    fn plan_cancel_args(plan_id: &str, reason: &str) -> PlanCancelArgs {
        PlanCancelArgs {
            plan_id: plan_id.to_owned(),
            reason: reason.to_owned(),
        }
    }

    fn plan_complete_args(plan_id: &str, verification: &str) -> PlanCompleteArgs {
        PlanCompleteArgs {
            plan_id: plan_id.to_owned(),
            verification: verification.to_owned(),
        }
    }

    fn step_add_args(plan_id: &str, step_id: &str, description: &str) -> StepAddArgs {
        StepAddArgs {
            plan_id: plan_id.to_owned(),
            step_id: step_id.to_owned(),
            description: description.to_owned(),
            title: None,
        }
    }

    fn step_edit_args(plan_id: &str, step_id: &str) -> StepEditArgs {
        StepEditArgs {
            plan_id: plan_id.to_owned(),
            step_id: step_id.to_owned(),
            title: None,
            description: None,
            verification: None,
            clear_verification: false,
        }
    }

    fn step_event_args(plan_id: &str, step_id: &str) -> StepEventArgs {
        StepEventArgs {
            plan_id: plan_id.to_owned(),
            step_id: step_id.to_owned(),
        }
    }

    fn step_reorder_args(plan_id: &str, step_id: &str, position: usize) -> StepReorderArgs {
        StepReorderArgs {
            plan_id: plan_id.to_owned(),
            step_id: step_id.to_owned(),
            position,
        }
    }

    fn step_complete_args(
        plan_id: &str,
        step_id: &str,
        verification: Option<&str>,
    ) -> StepCompleteArgs {
        StepCompleteArgs {
            plan_id: plan_id.to_owned(),
            step_id: step_id.to_owned(),
            verification: verification.map(ToOwned::to_owned),
        }
    }

    #[test]
    fn default_filter_hides_removed_but_keeps_completed() {
        let open = plan("open", Status::Open);
        let mut completed = plan("completed", Status::Open);
        completed.mark_completed(at(1));
        let mut removed = plan("removed", Status::Open);
        removed.mark_removed(at(1));

        let filtered = filter_entries(
            vec![entry(open), entry(completed), entry(removed)],
            &ListArgs::default(),
        );
        assert_eq!(
            filtered
                .iter()
                .map(|entry| entry.plan.id().as_str())
                .collect::<Vec<_>>(),
            ["open", "completed"]
        );
    }

    #[test]
    fn multiple_statuses_match_a_union() {
        let entries = vec![
            entry(plan("draft", Status::Draft)),
            entry(plan("active", Status::Active)),
            entry(plan("blocked", Status::Blocked(Default::default()))),
        ];
        let args = ListArgs {
            status: vec!["draft".to_owned(), "active".to_owned()],
            ..ListArgs::default()
        };
        let filtered = filter_entries(entries, &args);
        assert_eq!(
            filtered
                .iter()
                .map(|entry| entry.plan.id().as_str())
                .collect::<Vec<_>>(),
            ["draft", "active"]
        );
    }

    #[test]
    fn sorts_by_repository_then_id() {
        let entries = vec![
            Entry {
                repository_key: RepositoryKey::new("repo2"),
                plan: plan("a", Status::Open),
            },
            Entry {
                repository_key: RepositoryKey::new("repo1"),
                plan: plan("b", Status::Open),
            },
            Entry {
                repository_key: RepositoryKey::new("repo1"),
                plan: plan("a", Status::Open),
            },
        ];
        let sorted = sort_entries(entries);
        assert_eq!(
            sorted
                .iter()
                .map(|entry| (entry.repository_key.as_str(), entry.plan.id().as_str()))
                .collect::<Vec<_>>(),
            [("repo1", "a"), ("repo1", "b"), ("repo2", "a")]
        );
    }

    #[test]
    fn current_steps_prefer_active_then_first_pending() {
        let mut plan = Plan::new(PlanId::new("p1"), "Plan", "", at(0));
        plan.set_mode(PlanMode::Explicit);
        let mut first = PlanStep::new(StepId::new("s1"), "First", "", at(0));
        first.set_status(Status::Active);
        plan.add_step(first);
        plan.add_step(PlanStep::new(StepId::new("s2"), "Second", "", at(0)));
        assert_eq!(current_step_ids(&plan), ["s1"]);

        let mut pending = Plan::new(PlanId::new("p2"), "Plan", "", at(0));
        pending.add_step(PlanStep::new(StepId::new("s1"), "First", "", at(0)));
        pending.add_step(PlanStep::new(StepId::new("s2"), "Second", "", at(0)));
        assert_eq!(current_step_ids(&pending), ["s1"]);
    }

    #[test]
    fn human_output_matches_the_legacy_shape() {
        let mut value = plan("p1", Status::Active);
        value.set_owner(Some("alice".to_owned()));
        let output = human_list(&[entry(value)], false);
        assert!(output.contains("active  p1  p1 @alice"));
    }

    #[test]
    fn human_plan_renders_header_and_steps() {
        let mut value = Plan::new(PlanId::new("p1"), "Release plan", "Ship it", at(0));
        value.set_status(Status::Active);
        value.set_owner(Some("alice".to_owned()));
        value.add_step(PlanStep::new(StepId::new("s1"), "Build", "Build it", at(0)));
        let output = human_plan(&value);
        assert!(output.contains("# Release plan"));
        assert!(output.contains("status: active"));
        assert!(output.contains("owner: alice"));
        assert!(output.contains("Ship it"));
        assert!(output.contains("1. Build"));
        assert!(output.contains("id: s1"));
        assert!(output.contains("status: draft"));
    }

    #[test]
    fn validates_statuses() {
        assert!(validate_status("active").is_ok());
        assert!(validate_status("all").is_ok());
        assert!(validate_status("in_progress").is_err());
        assert!(validate_status("done").is_err());
        assert!(validate_status("skipped").is_err());
        assert!(validate_status("unknown").is_err());
    }

    #[test]
    fn maps_plan_statuses() {
        assert_eq!(plan_status_label(&Status::Draft), "draft");
        assert_eq!(plan_status_label(&Status::Active), "active");
        assert_eq!(
            plan_status_label(&Status::terminal(at(1), TerminalReason::Skipped)),
            "removed"
        );
    }

    #[test]
    fn remove_requires_approval_and_a_live_plan() {
        let mut store = SqliteStore::open_in_memory().unwrap();
        let repository = RepositoryKey::new("repo1");
        let mut live = Plan::new(PlanId::new("p1"), "Plan", "Objective", at(0));
        live.set_status(Status::Active);
        live.set_started_at(Some(at(0)));
        store.save_plan(&repository, live, None).unwrap();

        assert!(remove_plan(&mut store, &repository, &remove_args("p1", false)).is_err());
        let removed = remove_plan(&mut store, &repository, &remove_args("p1", true)).unwrap();
        assert!(removed.status().is_removed());
        assert_eq!(removed.meta().revision().get(), 2);
        assert!(remove_plan(&mut store, &repository, &remove_args("p1", true)).is_err());
    }

    #[test]
    fn remove_rejects_completed_plans() {
        let mut store = SqliteStore::open_in_memory().unwrap();
        let repository = RepositoryKey::new("repo1");
        let mut completed = Plan::new(PlanId::new("p1"), "Plan", "Objective", at(0));
        completed.set_status(Status::Active);
        completed.set_started_at(Some(at(0)));
        completed.mark_completed(at(1));
        completed.set_verification(Some("verified".to_owned()));
        store.save_plan(&repository, completed, None).unwrap();

        assert!(remove_plan(&mut store, &repository, &remove_args("p1", true)).is_err());
    }

    #[test]
    fn step_structure_commands_add_reorder_and_remove() {
        let mut store = SqliteStore::open_in_memory().unwrap();
        let repository = RepositoryKey::new("repo1");
        let plan = Plan::new(PlanId::new("p1"), "Plan", "Objective", at(0));
        store.save_plan(&repository, plan, None).unwrap();

        step_add(&mut store, &repository, step_add_args("p1", "s1", "First")).unwrap();
        let plan = step_add(&mut store, &repository, step_add_args("p1", "s2", "Second")).unwrap();
        assert_eq!(
            plan.steps()
                .iter()
                .map(|step| step.id().as_str())
                .collect::<Vec<_>>(),
            ["s1", "s2"]
        );

        let plan = step_reorder(&mut store, &repository, step_reorder_args("p1", "s2", 1)).unwrap();
        assert_eq!(
            plan.steps()
                .iter()
                .map(|step| step.id().as_str())
                .collect::<Vec<_>>(),
            ["s2", "s1"]
        );

        let plan = step_remove(&mut store, &repository, step_event_args("p1", "s2")).unwrap();
        assert_eq!(
            plan.steps()
                .iter()
                .map(|step| step.id().as_str())
                .collect::<Vec<_>>(),
            ["s1"]
        );
    }

    #[test]
    fn step_execution_commands_require_an_active_plan() {
        let mut store = SqliteStore::open_in_memory().unwrap();
        let repository = RepositoryKey::new("repo1");
        let mut plan = Plan::new(PlanId::new("p1"), "Plan", "Objective", at(0));
        plan.set_status(Status::Active);
        plan.set_started_at(Some(at(0)));
        plan.add_step(PlanStep::new(StepId::new("s1"), "First", "First", at(0)));
        plan.add_step(PlanStep::new(StepId::new("s2"), "Second", "Second", at(0)));
        store.save_plan(&repository, plan, None).unwrap();

        let plan = step_start(&mut store, &repository, step_event_args("p1", "s1")).unwrap();
        assert_eq!(
            plan.step(&StepId::new("s1")).unwrap().status(),
            &Status::Active
        );
        let plan = step_complete(
            &mut store,
            &repository,
            step_complete_args("p1", "s1", Some("verified")),
        )
        .unwrap();
        assert!(
            plan.step(&StepId::new("s1"))
                .unwrap()
                .status()
                .is_completed()
        );

        let plan = step_skip(
            &mut store,
            &repository,
            step_complete_args("p1", "s2", Some("not needed")),
        )
        .unwrap();
        assert_eq!(
            plan.step(&StepId::new("s2"))
                .unwrap()
                .status()
                .terminal_reason(),
            Some(TerminalReason::Skipped)
        );
    }

    #[test]
    fn step_structure_is_frozen_outside_mutable_plan_states() {
        let mut store = SqliteStore::open_in_memory().unwrap();
        let repository = RepositoryKey::new("repo1");
        let mut active = Plan::new(PlanId::new("p1"), "Plan", "Objective", at(0));
        active.set_status(Status::Active);
        active.set_started_at(Some(at(0)));
        store.save_plan(&repository, active, None).unwrap();
        assert!(step_add(&mut store, &repository, step_add_args("p1", "s1", "First")).is_err());

        let draft = Plan::new(PlanId::new("p2"), "Plan", "Objective", at(0));
        store.save_plan(&repository, draft, None).unwrap();
        assert!(step_start(&mut store, &repository, step_event_args("p2", "s1")).is_err());
    }

    #[test]
    fn step_add_and_edit_accept_explicit_step_fields() {
        let mut store = SqliteStore::open_in_memory().unwrap();
        let repository = RepositoryKey::new("repo1");
        let plan = Plan::new(PlanId::new("p1"), "Plan", "Objective", at(0));
        store.save_plan(&repository, plan, None).unwrap();

        let mut add = step_add_args("p1", "s1", "Detailed instructions");
        add.title = Some("Short title".to_owned());
        let plan = step_add(&mut store, &repository, add).unwrap();
        let step = plan.step(&StepId::new("s1")).unwrap();
        assert_eq!(step.title(), "Short title");
        assert_eq!(step.description(), "Detailed instructions");

        let mut edit = step_edit_args("p1", "s1");
        edit.title = Some("New title".to_owned());
        edit.description = Some("New description".to_owned());
        edit.verification = Some("Evidence".to_owned());
        let plan = step_edit(&mut store, &repository, edit).unwrap();
        let step = plan.step(&StepId::new("s1")).unwrap();
        assert_eq!(step.title(), "New title");
        assert_eq!(step.description(), "New description");
        assert_eq!(step.verification(), Some("Evidence"));

        let mut clear = step_edit_args("p1", "s1");
        clear.clear_verification = true;
        let plan = step_edit(&mut store, &repository, clear).unwrap();
        assert_eq!(plan.step(&StepId::new("s1")).unwrap().verification(), None);
        assert!(step_edit(&mut store, &repository, step_edit_args("p1", "s1")).is_err());
    }

    #[test]
    fn add_plan_creates_explicit_draft_with_steps_and_tags() {
        let mut store = SqliteStore::open_in_memory().unwrap();
        let repository = RepositoryKey::new("repo1");
        let mut args = plan_add_args("p1", "explicit", &[("s1", "First"), ("s2", "Second")]);
        args.owner = Some("alice".to_owned());
        args.tags = vec!["Release Plan".to_owned()];
        let plan = add_plan(&mut store, &repository, args).unwrap();
        assert_eq!(plan.status(), &Status::Draft);
        assert_eq!(plan.mode(), PlanMode::Explicit);
        assert_eq!(plan.owner(), Some("alice"));
        assert_eq!(
            plan.tags().iter().map(String::as_str).collect::<Vec<_>>(),
            ["release-plan"]
        );
        assert_eq!(
            plan.steps()
                .iter()
                .map(|step| step.id().as_str())
                .collect::<Vec<_>>(),
            ["s1", "s2"]
        );
    }

    #[test]
    fn dynamic_plan_starts_active() {
        let mut store = SqliteStore::open_in_memory().unwrap();
        let repository = RepositoryKey::new("repo1");
        let plan = add_plan(&mut store, &repository, plan_add_args("p1", "dynamic", &[])).unwrap();
        assert_eq!(plan.status(), &Status::Active);
        assert!(plan.meta().started_at().is_some());
    }

    #[test]
    fn edit_plan_requires_draft_and_updates_fields() {
        let mut store = SqliteStore::open_in_memory().unwrap();
        let repository = RepositoryKey::new("repo1");
        add_plan(
            &mut store,
            &repository,
            plan_add_args("p1", "explicit", &[]),
        )
        .unwrap();
        let plan = edit_plan(
            &mut store,
            &repository,
            PlanEditArgs {
                plan_id: "p1".to_owned(),
                title: Some("New title".to_owned()),
                objective: Some("New objective".to_owned()),
                owner: Some("bob".to_owned()),
                clear_owner: false,
            },
        )
        .unwrap();
        assert_eq!(plan.title(), "New title");
        assert_eq!(plan.description(), "New objective");
        assert_eq!(plan.owner(), Some("bob"));

        start_plan(&mut store, &repository, "p1").unwrap();
        assert!(
            edit_plan(
                &mut store,
                &repository,
                PlanEditArgs {
                    plan_id: "p1".to_owned(),
                    title: Some("Again".to_owned()),
                    objective: None,
                    owner: None,
                    clear_owner: false,
                },
            )
            .is_err()
        );
    }

    #[test]
    fn plan_lifecycle_start_block_resume_and_cancel() {
        let mut store = SqliteStore::open_in_memory().unwrap();
        let repository = RepositoryKey::new("repo1");
        add_plan(
            &mut store,
            &repository,
            plan_add_args("p1", "explicit", &[]),
        )
        .unwrap();

        let plan = start_plan(&mut store, &repository, "p1").unwrap();
        assert_eq!(plan.status(), &Status::Active);
        let plan = block_plan(
            &mut store,
            &repository,
            &plan_block_args("p1", "waiting on dependency"),
        )
        .unwrap();
        assert!(plan.status().blocked_state().is_some());
        let plan = resume_plan(&mut store, &repository, "p1").unwrap();
        assert_eq!(plan.status(), &Status::Active);
        let plan = cancel_plan(
            &mut store,
            &repository,
            &plan_cancel_args("p1", "not needed"),
        )
        .unwrap();
        assert!(plan.status().is_cancelled());
        assert_eq!(plan.cancellation_reason(), Some("not needed"));
    }

    #[test]
    fn complete_and_restore_plan_follow_step_and_status_rules() {
        let mut store = SqliteStore::open_in_memory().unwrap();
        let repository = RepositoryKey::new("repo1");
        add_plan(
            &mut store,
            &repository,
            plan_add_args("p1", "explicit", &[("s1", "First")]),
        )
        .unwrap();
        start_plan(&mut store, &repository, "p1").unwrap();
        assert!(complete_plan(&mut store, &repository, &plan_complete_args("p1", "done")).is_err());
        step_skip(
            &mut store,
            &repository,
            step_complete_args("p1", "s1", Some("not needed")),
        )
        .unwrap();
        let plan =
            complete_plan(&mut store, &repository, &plan_complete_args("p1", "done")).unwrap();
        assert!(plan.status().is_completed());

        let removed = remove_plan(&mut store, &repository, &remove_args("p1", true));
        assert!(removed.is_err());

        let draft = add_plan(
            &mut store,
            &repository,
            plan_add_args("p2", "explicit", &[]),
        )
        .unwrap();
        assert_eq!(draft.status(), &Status::Draft);
        remove_plan(&mut store, &repository, &remove_args("p2", true)).unwrap();
        let restored = restore_plan(&mut store, &repository, "p2").unwrap();
        assert_eq!(restored.status(), &Status::Draft);
    }
}
