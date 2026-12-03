//! Builds embedding chunks from current repository records.

use sha2::{Digest, Sha256};

use repository_state_domain::{
    ContextSection, ContextTopic, LinkDomain, Plan, RecordInfo, RepositoryKey, Revision, Todo,
};
use repository_state_store::{RecordFilter, RecordStore};

use crate::{SqliteStore, SqliteStoreError};

/// One text chunk before embedding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ChunkCandidate {
    pub domain: LinkDomain,
    pub record_id: String,
    pub section_id: Option<String>,
    pub chunk_index: usize,
    pub record_revision: Revision,
    pub content_sha256: String,
    pub text: String,
}

/// Builds all embedding chunks for one repository.
pub(crate) fn chunks_for_repository(
    store: &SqliteStore,
    repository: &RepositoryKey,
    chunk_max_bytes: usize,
) -> Result<Vec<ChunkCandidate>, SqliteStoreError> {
    let filter = RecordFilter::default();
    let mut chunks = Vec::new();
    for todo in store.todos(repository, &filter)? {
        push_record_chunks(&mut chunks, LinkDomain::Todo, &todo, chunk_max_bytes);
    }
    for plan in store.plans(repository, &filter)? {
        push_plan_chunks(&mut chunks, &plan, chunk_max_bytes);
    }
    for context in store.contexts(repository, &filter)? {
        push_context_chunks(&mut chunks, &context, chunk_max_bytes);
    }
    Ok(chunks)
}

fn push_record_chunks(
    chunks: &mut Vec<ChunkCandidate>,
    domain: LinkDomain,
    todo: &Todo,
    chunk_max_bytes: usize,
) {
    let mut text = todo.title().into_owned();
    if !todo.description().trim().is_empty() {
        text.push('\n');
        text.push_str(todo.description().trim());
    }
    push_split(
        chunks,
        domain,
        todo.id().as_str(),
        None,
        todo.meta().revision(),
        &text,
        chunk_max_bytes,
    );
}

fn push_plan_chunks(chunks: &mut Vec<ChunkCandidate>, plan: &Plan, chunk_max_bytes: usize) {
    let mut text = plan.title().into_owned();
    if !plan.description().trim().is_empty() {
        text.push('\n');
        text.push_str(plan.description().trim());
    }
    push_split(
        chunks,
        LinkDomain::Plan,
        plan.id().as_str(),
        None,
        plan.meta().revision(),
        &text,
        chunk_max_bytes,
    );
    for step in plan.steps() {
        let mut text = plan.title().into_owned();
        text.push('\n');
        text.push_str(step.title().as_ref());
        if !step.description().trim().is_empty() && step.description() != step.title() {
            text.push('\n');
            text.push_str(step.description().trim());
        }
        push_split(
            chunks,
            LinkDomain::Plan,
            plan.id().as_str(),
            Some(step.id().as_str()),
            plan.meta().revision(),
            &text,
            chunk_max_bytes,
        );
    }
}

fn push_context_chunks(
    chunks: &mut Vec<ChunkCandidate>,
    topic: &ContextTopic,
    chunk_max_bytes: usize,
) {
    for section in topic.sections() {
        push_context_section(chunks, topic, section, chunk_max_bytes);
    }
}

fn push_context_section(
    chunks: &mut Vec<ChunkCandidate>,
    topic: &ContextTopic,
    section: &ContextSection,
    chunk_max_bytes: usize,
) {
    let mut text = topic.title().into_owned();
    text.push('\n');
    text.push_str(section.heading());
    if !section.description().trim().is_empty() {
        text.push('\n');
        text.push_str(section.description().trim());
    }
    push_split(
        chunks,
        LinkDomain::Context,
        topic.id().as_str(),
        Some(section.id().as_str()),
        topic.meta().revision(),
        &text,
        chunk_max_bytes,
    );
    for child in section.children() {
        push_context_section(chunks, topic, child, chunk_max_bytes);
    }
}

fn push_split(
    chunks: &mut Vec<ChunkCandidate>,
    domain: LinkDomain,
    record_id: &str,
    section_id: Option<&str>,
    revision: Revision,
    text: &str,
    chunk_max_bytes: usize,
) {
    for (chunk_index, text) in split_text(text, chunk_max_bytes).into_iter().enumerate() {
        chunks.push(ChunkCandidate {
            domain,
            record_id: record_id.to_owned(),
            section_id: section_id.map(ToOwned::to_owned),
            chunk_index,
            record_revision: revision,
            content_sha256: format!("{:x}", Sha256::digest(text.as_bytes())),
            text,
        });
    }
}

/// Splits text at paragraph boundaries, then at character boundaries if needed.
pub fn split_text(text: &str, max_bytes: usize) -> Vec<String> {
    let text = text.trim();
    if text.is_empty() || text.len() <= max_bytes {
        return vec![text.to_owned()];
    }
    let mut chunks = Vec::new();
    let mut current = String::new();
    for paragraph in text
        .split("\n\n")
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        let candidate_len = if current.is_empty() {
            paragraph.len()
        } else {
            current.len() + 2 + paragraph.len()
        };
        if candidate_len <= max_bytes {
            if !current.is_empty() {
                current.push_str("\n\n");
            }
            current.push_str(paragraph);
            continue;
        }
        if !current.is_empty() {
            chunks.push(std::mem::take(&mut current));
        }
        if paragraph.len() <= max_bytes {
            current.push_str(paragraph);
        } else {
            chunks.extend(split_long(paragraph, max_bytes));
        }
    }
    if !current.is_empty() {
        chunks.push(current);
    }
    if chunks.is_empty() {
        chunks.push(text.to_owned());
    }
    chunks
}

fn split_long(text: &str, max_bytes: usize) -> Vec<String> {
    let mut chunks = Vec::new();
    let mut current = String::new();
    for character in text.chars() {
        if !current.is_empty() && current.len() + character.len_utf8() > max_bytes {
            chunks.push(std::mem::take(&mut current));
        }
        current.push(character);
    }
    if !current.is_empty() {
        chunks.push(current);
    }
    chunks
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_text_is_one_chunk() {
        assert_eq!(split_text("short", 1024), ["short"]);
    }

    #[test]
    fn splits_at_paragraph_boundaries() {
        let chunks = split_text("first paragraph\n\nsecond paragraph", 20);
        assert_eq!(chunks, ["first paragraph", "second paragraph"]);
    }

    #[test]
    fn splits_long_paragraph_without_breaking_utf8() {
        let text = "é".repeat(10);
        let chunks = split_text(&text, 5);
        assert_eq!(
            chunks.iter().map(|chunk| chunk.len()).collect::<Vec<_>>(),
            [4, 4, 4, 4, 4]
        );
        assert_eq!(chunks.concat(), text);
    }
}
