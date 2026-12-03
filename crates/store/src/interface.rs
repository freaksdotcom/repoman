//! Public read, list, search, and save interface for record stores.

use chrono::{DateTime, Utc};

use repository_state_domain::{
    ContextTopic, Link, LinkDomain, Plan, PlanId, RecordInfo, RecordRef, RecordTags, RepositoryKey,
    Revision, Status, TerminalReason, Todo, TodoId, TopicId,
};

/// Filter for listing current records.
#[derive(Debug, Clone, Default)]
pub struct RecordFilter {
    /// Live status exact match. A terminal filter matches any terminal status;
    /// use `terminal_reason` to narrow the reason.
    pub status: Option<Status>,
    /// Exact terminal reason match, when the record is terminal.
    pub terminal_reason: Option<TerminalReason>,
    /// Tags that must all be present.
    pub tags: Vec<String>,
    /// Exact owner match for todos and plans.
    pub owner: Option<String>,
    /// Include scheduled records whose `review_after` is at or before this
    /// time. `None` does not apply the schedule rule.
    pub review_due_by: Option<DateTime<Utc>>,
    /// Include tombstone records.
    pub include_removed: bool,
    /// Maximum number of records to return.
    pub limit: Option<usize>,
}

impl RecordFilter {
    /// Returns true when the record matches the status, tag, and tombstone
    /// filters.
    pub fn matches<T: RecordInfo + RecordTags>(&self, record: &T) -> bool {
        if !self.include_removed && record.status().is_removed() {
            return false;
        }
        if let Some(status) = &self.status
            && if status.is_terminal() {
                !record.status().is_terminal()
            } else if status.blocked_state().is_some() {
                record.status().blocked_state().is_none()
            } else {
                record.status() != status
            }
        {
            return false;
        }
        if let Some(reason) = self.terminal_reason
            && record.status().terminal_reason() != Some(reason)
        {
            return false;
        }
        if !self.matches_schedule(record.status().review_after()) {
            return false;
        }
        self.tags
            .iter()
            .all(|tag| record.tags().iter().any(|value| value == tag))
    }

    /// Returns true when the owner matches the filter.
    pub fn matches_owner(&self, owner: Option<&str>) -> bool {
        match (&self.owner, owner) {
            (None, _) => true,
            (Some(expected), Some(actual)) => actual == expected,
            (Some(_), None) => false,
        }
    }

    /// Returns true when a blocked or deferred record is due.
    pub fn matches_schedule(&self, review_after: Option<DateTime<Utc>>) -> bool {
        match (self.review_due_by, review_after) {
            (None, _) | (Some(_), None) => true,
            (Some(due_by), Some(review_after)) => review_after <= due_by,
        }
    }
}

/// One text search result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchHit {
    /// Record domain.
    pub domain: LinkDomain,
    /// Record identifier within the repository.
    pub record_id: String,
    /// Record title.
    pub title: String,
    /// Current record revision.
    pub revision: Revision,
    /// Text around the match.
    pub snippet: String,
}

/// Read, list, search, and save repository records.
///
/// Reads return current snapshots. [`RecordFilter::include_removed`] allows list
/// results to include tombstones. Link queries return current live links.
pub trait RecordStore {
    /// Store-specific error type.
    type Error: std::error::Error + 'static;

    /// Returns the current todo, if present.
    fn todo(&self, repository: &RepositoryKey, id: &TodoId) -> Result<Option<Todo>, Self::Error>;

    /// Returns the current plan, if present.
    fn plan(&self, repository: &RepositoryKey, id: &PlanId) -> Result<Option<Plan>, Self::Error>;

    /// Returns the current context topic, if present.
    fn context(
        &self,
        repository: &RepositoryKey,
        id: &TopicId,
    ) -> Result<Option<ContextTopic>, Self::Error>;

    /// Lists current todos matching `filter`.
    fn todos(
        &self,
        repository: &RepositoryKey,
        filter: &RecordFilter,
    ) -> Result<Vec<Todo>, Self::Error>;

    /// Lists current plans matching `filter`.
    fn plans(
        &self,
        repository: &RepositoryKey,
        filter: &RecordFilter,
    ) -> Result<Vec<Plan>, Self::Error>;

    /// Lists current context topics matching `filter`.
    fn contexts(
        &self,
        repository: &RepositoryKey,
        filter: &RecordFilter,
    ) -> Result<Vec<ContextTopic>, Self::Error>;

    /// Lists current links matching `filter`.
    ///
    /// Tombstones are included only when `filter.include_removed` is set.
    fn links(
        &self,
        repository: &RepositoryKey,
        filter: &RecordFilter,
    ) -> Result<Vec<Link>, Self::Error>;

    /// Returns current live links whose source is `record`.
    fn links_from(
        &self,
        repository: &RepositoryKey,
        record: &RecordRef,
    ) -> Result<Vec<Link>, Self::Error>;

    /// Returns current live links whose target is `record`.
    fn links_to(
        &self,
        repository: &RepositoryKey,
        record: &RecordRef,
    ) -> Result<Vec<Link>, Self::Error>;

    /// Searches current live records by text.
    fn search(
        &self,
        repository: &RepositoryKey,
        query: &str,
        limit: usize,
    ) -> Result<Vec<SearchHit>, Self::Error>;

    /// Saves a todo, checking `expected_revision` when supplied.
    fn save_todo(
        &mut self,
        repository: &RepositoryKey,
        todo: Todo,
        expected_revision: Option<Revision>,
    ) -> Result<Todo, Self::Error>;

    /// Saves a plan, checking `expected_revision` when supplied.
    fn save_plan(
        &mut self,
        repository: &RepositoryKey,
        plan: Plan,
        expected_revision: Option<Revision>,
    ) -> Result<Plan, Self::Error>;

    /// Saves a context topic, checking `expected_revision` when supplied.
    fn save_context(
        &mut self,
        repository: &RepositoryKey,
        context: ContextTopic,
        expected_revision: Option<Revision>,
    ) -> Result<ContextTopic, Self::Error>;

    /// Saves a link, checking `expected_revision` when supplied.
    fn save_link(
        &mut self,
        repository: &RepositoryKey,
        link: Link,
        expected_revision: Option<Revision>,
    ) -> Result<Link, Self::Error>;
}
