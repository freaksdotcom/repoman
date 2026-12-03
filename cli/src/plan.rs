//! `repository-state plans` command.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail};
use chrono::{DateTime, Utc};
use clap::{Args, Subcommand};
use repository_state_domain::{
    Link, Plan, PlanId, RecordInfo, RecordRef, RecordTags, RepositoryKey, Status,
};
use repository_state_store::{RecordFilter, RecordStore};
use repository_state_store_sqlite::{SqliteStore, diagnostics};
use serde::Serialize;

use crate::output::write_stdout;
use crate::store::{open_existing, resolve_repository_key};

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
    /// Add a plan. Not implemented yet.
    Add(StubArgs),
    /// Edit a plan. Not implemented yet.
    Edit(StubArgs),
    /// Start a plan. Not implemented yet.
    Start(StubArgs),
    /// Block a plan. Not implemented yet.
    Block(StubArgs),
    /// Resume a blocked plan. Not implemented yet.
    Resume(StubArgs),
    /// Cancel a plan. Not implemented yet.
    Cancel(StubArgs),
    /// Complete a plan. Not implemented yet.
    Complete(StubArgs),
    /// Remove a live plan.
    Remove(RemoveArgs),
    /// Restore a removed plan. Not implemented yet.
    Restore(StubArgs),
    /// Manage plan steps. Not implemented yet.
    Step(StubArgs),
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

/// Arguments for commands that are parsed but not implemented yet.
#[derive(Debug, Args)]
pub struct StubArgs {
    #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
    pub args: Vec<String>,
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
    match command.unwrap_or(PlanCommand::List(ListArgs::default())) {
        PlanCommand::List(args) => run_list(repo, db, json, all_repos, args),
        PlanCommand::Read(args) | PlanCommand::Show(args) => {
            run_read(repo, db, json, all_repos, args)
        }
        PlanCommand::Add(_) => stub("add"),
        PlanCommand::Edit(_) => stub("edit"),
        PlanCommand::Start(_) => stub("start"),
        PlanCommand::Block(_) => stub("block"),
        PlanCommand::Resume(_) => stub("resume"),
        PlanCommand::Cancel(_) => stub("cancel"),
        PlanCommand::Complete(_) => stub("complete"),
        PlanCommand::Remove(args) => run_remove(repo, db, json, args),
        PlanCommand::Restore(_) => stub("restore"),
        PlanCommand::Step(_) => stub("step"),
    }
}

fn stub(command: &str) -> anyhow::Result<()> {
    bail!("plans {command} is not implemented yet")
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
    let repository_key = resolve_repository_key(repo)?;
    let plan = load_plan(&store, &repository_key, &args.plan_id, args.include_removed)?;
    let links = store.links_from(&repository_key, &RecordRef::plan(plan.id()))?;
    if json {
        write_stdout(&serde_json::to_string_pretty(&plan_record(
            &plan, None, &links,
        ))?)
    } else {
        write_stdout(&human_plan(&plan))
    }
}

fn run_remove(
    repo: Option<PathBuf>,
    db: Option<PathBuf>,
    json: bool,
    args: RemoveArgs,
) -> anyhow::Result<()> {
    let (mut store, _) = open_existing(db)?;
    let repository_key = resolve_repository_key(repo)?;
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
    PlanRecord {
        id: plan.id().as_str().to_owned(),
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
        let repository = if all_repos {
            format!("{}  ", entry.repository_key.as_str())
        } else {
            String::new()
        };
        let _ = writeln!(
            output,
            "{repository}{status:<width$}  {}  {}{owner}",
            entry.plan.id(),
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
    use repository_state_domain::{PlanMode, PlanStep, StepId, TerminalReason};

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

    fn remove_args(plan_id: &str, approved: bool) -> RemoveArgs {
        RemoveArgs {
            plan_id: plan_id.to_owned(),
            approved,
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
}
