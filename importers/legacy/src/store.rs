use repo_state_tools::domain::{
    ContextSection, ContextTopic, Link, LinkDomain, LinkIndex, LinkLookup, Plan, PlanId,
    RecordFilter, RecordInfo, RecordRef, RecordStore, RecordTags, RepositoryKey, Revision,
    SearchHit, Todo, TodoId, TopicId,
};

use crate::archive::ImportedArchive;
use crate::error::ImportError;

impl RecordStore for ImportedArchive {
    type Error = ImportError;

    fn todo(&self, repository: &RepositoryKey, id: &TodoId) -> Result<Option<Todo>, Self::Error> {
        Ok(self
            .todos
            .iter()
            .find(|record| {
                record.current
                    && record.repository_key == repository.as_str()
                    && record.record.meta.id == *id
            })
            .map(|record| record.record.clone()))
    }

    fn plan(&self, repository: &RepositoryKey, id: &PlanId) -> Result<Option<Plan>, Self::Error> {
        Ok(self
            .plans
            .iter()
            .find(|record| {
                record.current
                    && record.repository_key == repository.as_str()
                    && record.record.meta.id == *id
            })
            .map(|record| record.record.clone()))
    }

    fn context(
        &self,
        repository: &RepositoryKey,
        id: &TopicId,
    ) -> Result<Option<ContextTopic>, Self::Error> {
        Ok(self
            .contexts
            .iter()
            .find(|record| {
                record.current
                    && record.repository_key == repository.as_str()
                    && record.record.meta.id == *id
            })
            .map(|record| record.record.clone()))
    }

    fn todos(
        &self,
        repository: &RepositoryKey,
        filter: &RecordFilter,
    ) -> Result<Vec<Todo>, Self::Error> {
        let mut result = Vec::new();
        for record in &self.todos {
            if !record.current || record.repository_key != repository.as_str() {
                continue;
            }
            if !matches_filter(&record.record, filter)
                || !matches_owner(record.record.owner.as_deref(), filter)
            {
                continue;
            }
            result.push(record.record.clone());
            if filter.limit.is_some_and(|limit| result.len() >= limit) {
                break;
            }
        }
        Ok(result)
    }

    fn plans(
        &self,
        repository: &RepositoryKey,
        filter: &RecordFilter,
    ) -> Result<Vec<Plan>, Self::Error> {
        let mut result = Vec::new();
        for record in &self.plans {
            if !record.current || record.repository_key != repository.as_str() {
                continue;
            }
            if !matches_filter(&record.record, filter)
                || !matches_owner(record.record.owner.as_deref(), filter)
            {
                continue;
            }
            result.push(record.record.clone());
            if filter.limit.is_some_and(|limit| result.len() >= limit) {
                break;
            }
        }
        Ok(result)
    }

    fn contexts(
        &self,
        repository: &RepositoryKey,
        filter: &RecordFilter,
    ) -> Result<Vec<ContextTopic>, Self::Error> {
        let mut result = Vec::new();
        for record in &self.contexts {
            if !record.current || record.repository_key != repository.as_str() {
                continue;
            }
            if !matches_filter(&record.record, filter) {
                continue;
            }
            result.push(record.record.clone());
            if filter.limit.is_some_and(|limit| result.len() >= limit) {
                break;
            }
        }
        Ok(result)
    }

    fn links_from(
        &self,
        repository: &RepositoryKey,
        record: &RecordRef,
    ) -> Result<Vec<Link>, Self::Error> {
        let index = link_index(self, repository);
        Ok(index.links_from(record).into_iter().cloned().collect())
    }

    fn links_to(
        &self,
        repository: &RepositoryKey,
        record: &RecordRef,
    ) -> Result<Vec<Link>, Self::Error> {
        let index = link_index(self, repository);
        Ok(index.links_to(record).into_iter().cloned().collect())
    }

    fn search(
        &self,
        repository: &RepositoryKey,
        query: &str,
        limit: usize,
    ) -> Result<Vec<SearchHit>, Self::Error> {
        let needle = query.to_lowercase();
        if limit == 0 || needle.is_empty() {
            return Ok(Vec::new());
        }

        let mut hits = Vec::new();
        for record in &self.todos {
            if !record.current
                || record.repository_key != repository.as_str()
                || !record.record.status().is_live()
            {
                continue;
            }
            let text = format!("{} {}", record.record.meta.title, record.record.description);
            if let Some(snippet) = snippet(&text, &needle) {
                hits.push(SearchHit {
                    domain: LinkDomain::Todo,
                    record_id: record.record.meta.id.as_str().to_owned(),
                    title: record.record.meta.title.clone(),
                    revision: record.record.revision,
                    snippet,
                });
                if hits.len() >= limit {
                    return Ok(hits);
                }
            }
        }
        for record in &self.plans {
            if !record.current
                || record.repository_key != repository.as_str()
                || !record.record.status().is_live()
            {
                continue;
            }
            let mut text = format!("{} {}", record.record.meta.title, record.record.description);
            for step in &record.record.steps {
                text.push(' ');
                text.push_str(&step.meta.title);
                text.push(' ');
                text.push_str(&step.description);
            }
            if let Some(snippet) = snippet(&text, &needle) {
                hits.push(SearchHit {
                    domain: LinkDomain::Plan,
                    record_id: record.record.meta.id.as_str().to_owned(),
                    title: record.record.meta.title.clone(),
                    revision: record.record.revision,
                    snippet,
                });
                if hits.len() >= limit {
                    return Ok(hits);
                }
            }
        }
        for record in &self.contexts {
            if !record.current
                || record.repository_key != repository.as_str()
                || !record.record.status().is_live()
            {
                continue;
            }
            let mut text = format!("{} {}", record.record.meta.title, record.record.description);
            for section in &record.record.sections {
                collect_section_text(section, &mut text);
            }
            if let Some(snippet) = snippet(&text, &needle) {
                hits.push(SearchHit {
                    domain: LinkDomain::Context,
                    record_id: record.record.meta.id.as_str().to_owned(),
                    title: record.record.meta.title.clone(),
                    revision: record.record.revision,
                    snippet,
                });
                if hits.len() >= limit {
                    return Ok(hits);
                }
            }
        }
        Ok(hits)
    }

    fn save_todo(
        &mut self,
        _repository: &RepositoryKey,
        _todo: Todo,
        _expected_revision: Option<Revision>,
    ) -> Result<Todo, Self::Error> {
        Err(ImportError::ReadOnly)
    }

    fn save_plan(
        &mut self,
        _repository: &RepositoryKey,
        _plan: Plan,
        _expected_revision: Option<Revision>,
    ) -> Result<Plan, Self::Error> {
        Err(ImportError::ReadOnly)
    }

    fn save_context(
        &mut self,
        _repository: &RepositoryKey,
        _context: ContextTopic,
        _expected_revision: Option<Revision>,
    ) -> Result<ContextTopic, Self::Error> {
        Err(ImportError::ReadOnly)
    }

    fn save_link(
        &mut self,
        _repository: &RepositoryKey,
        _link: Link,
        _expected_revision: Option<Revision>,
    ) -> Result<Link, Self::Error> {
        Err(ImportError::ReadOnly)
    }
}

fn matches_filter<T: RecordInfo + RecordTags>(record: &T, filter: &RecordFilter) -> bool {
    if !filter.include_removed && !record.status().is_live() {
        return false;
    }
    if let Some(status) = filter.status
        && record.status() != status
    {
        return false;
    }
    filter
        .tags
        .iter()
        .all(|tag| record.tags().iter().any(|value| value == tag))
}

fn matches_owner(owner: Option<&str>, filter: &RecordFilter) -> bool {
    match (&filter.owner, owner) {
        (None, _) => true,
        (Some(expected), Some(actual)) => actual == expected,
        (Some(_), None) => false,
    }
}

fn link_index(archive: &ImportedArchive, repository: &RepositoryKey) -> LinkIndex {
    LinkIndex::new(
        archive
            .links
            .iter()
            .filter(|record| record.repository_key == repository.as_str())
            .filter(|record| record.current && record.record.status.is_live())
            .map(|record| record.record.clone()),
    )
}

fn snippet(text: &str, needle: &str) -> Option<String> {
    let lower = text.to_lowercase();
    let found = lower.find(needle)?;
    let char_index = lower[..found].chars().count();
    let start = text
        .char_indices()
        .nth(char_index.saturating_sub(40))
        .map(|(index, _)| index)
        .unwrap_or(0);
    let snippet: String = text[start..].chars().take(160).collect();
    Some(snippet.replace('\n', " "))
}

fn collect_section_text(section: &ContextSection, text: &mut String) {
    text.push(' ');
    text.push_str(&section.heading);
    text.push(' ');
    text.push_str(&section.description);
    for child in &section.children {
        collect_section_text(child, text);
    }
}
