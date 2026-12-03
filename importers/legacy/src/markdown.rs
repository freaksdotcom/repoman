use std::collections::HashMap;

use chrono::NaiveDate;
use repository_state_domain::{ContextSection, SectionId};

#[derive(Debug, Clone)]
struct FlatSection {
    level: u8,
    heading: String,
    body: String,
}

fn is_fence(line: &str) -> bool {
    let trimmed = line.trim_start();
    trimmed.starts_with("```") || trimmed.starts_with("~~~")
}

fn atx_heading(line: &str) -> Option<(u8, String)> {
    let trimmed = line.trim_start();
    let hashes = trimmed.chars().take_while(|c| *c == '#').count();
    if !(1..=6).contains(&hashes) {
        return None;
    }
    let rest = &trimmed[hashes..];
    if !rest.chars().next().is_some_and(char::is_whitespace) {
        return None;
    }
    let heading = rest.trim().trim_end_matches('#').trim().to_owned();
    Some((hashes as u8, heading))
}

/// Parsed legacy context content.
pub struct ParsedContext {
    /// Topic title supplied by the first H1, or the caller's fallback.
    pub title: String,
    /// Explicit verification date extracted from the top-level content.
    pub last_verified: Option<NaiveDate>,
    /// Top-level body text before the first stored section.
    pub description: String,
    /// Nested sections below the title.
    pub sections: Vec<ContextSection>,
}

/// Parses legacy Markdown into a title, top-level description, and sections.
///
/// The first H1 supplies the title and is not stored as a section. Content
/// before that H1 and the H1 body before the next heading become the top-level
/// description. Remaining headings become sections nested by level. With no
/// headings, the whole content becomes the description and there are no
/// sections.
pub fn parse_context(content: &str, default_title: &str) -> ParsedContext {
    let (intro, mut flat) = parse_flat(content);
    let (title, description) = match flat
        .iter()
        .position(|section| section.level == 1 && !section.heading.is_empty())
    {
        Some(index) => {
            let title_section = flat.remove(index);
            let mut parts = Vec::new();
            if !intro.trim().is_empty() {
                parts.push(intro.trim().to_owned());
            }
            if !title_section.body.trim().is_empty() {
                parts.push(title_section.body.trim().to_owned());
            }
            (title_section.heading, parts.join("\n\n"))
        }
        None => (default_title.to_owned(), intro.trim().to_owned()),
    };
    let (last_verified, description) = split_last_verified(&description);
    let mut slugs = HashMap::new();
    let mut index = 0;
    let sections = build_nodes(&flat, &mut index, 0, &mut slugs);
    ParsedContext {
        title,
        last_verified,
        description,
        sections,
    }
}

fn split_last_verified(description: &str) -> (Option<NaiveDate>, String) {
    let description = description.trim();
    if description.is_empty() {
        return (None, String::new());
    }
    let (first, rest) = description.split_once('\n').unwrap_or((description, ""));
    let Some(last_verified) = last_verified_date(first) else {
        return (None, description.to_owned());
    };
    (Some(last_verified), rest.trim().to_owned())
}

fn last_verified_date(line: &str) -> Option<NaiveDate> {
    let value = line.trim().strip_prefix("Last verified:")?.trim();
    NaiveDate::parse_from_str(value, "%Y-%m-%d").ok()
}

fn parse_flat(content: &str) -> (String, Vec<FlatSection>) {
    let mut intro = Vec::new();
    let mut sections = Vec::new();
    let mut current: Option<FlatSection> = None;
    let mut in_fence = false;

    for line in content.lines() {
        if is_fence(line) {
            in_fence = !in_fence;
            push_body(&mut current, &mut intro, line);
            continue;
        }
        if !in_fence && let Some((level, heading)) = atx_heading(line) {
            if let Some(section) = current.take() {
                sections.push(section);
            }
            current = Some(FlatSection {
                level,
                heading,
                body: String::new(),
            });
            continue;
        }
        push_body(&mut current, &mut intro, line);
    }
    if let Some(section) = current {
        sections.push(section);
    }
    (intro.join("\n"), sections)
}

fn push_body(current: &mut Option<FlatSection>, intro: &mut Vec<String>, line: &str) {
    match current {
        Some(section) => {
            section.body.push_str(line);
            section.body.push('\n');
        }
        None => intro.push(line.to_owned()),
    }
}

fn build_nodes(
    flat: &[FlatSection],
    index: &mut usize,
    parent_level: u8,
    slugs: &mut HashMap<String, usize>,
) -> Vec<ContextSection> {
    let mut nodes = Vec::new();
    while *index < flat.len() {
        let item = &flat[*index];
        if item.level <= parent_level {
            break;
        }
        *index += 1;
        let id = unique_slug(&item.heading, slugs);
        let mut node =
            ContextSection::new(SectionId::new(id), item.heading.as_str(), item.body.trim());
        let children = build_nodes(flat, index, item.level, slugs);
        node.set_children(children);
        nodes.push(node);
    }
    nodes
}

fn unique_slug(heading: &str, counts: &mut HashMap<String, usize>) -> String {
    let base = slugify(heading);
    let count = counts.entry(base.clone()).or_insert(0);
    *count += 1;
    if *count == 1 {
        base
    } else {
        format!("{base}-{}", *count)
    }
}

fn slugify(heading: &str) -> String {
    let mut slug = String::new();
    let mut pending_dash = false;
    for c in heading.chars() {
        if c.is_alphanumeric() {
            for lower in c.to_lowercase() {
                slug.push(lower);
            }
            pending_dash = false;
        } else if !slug.is_empty() && !pending_dash {
            slug.push('-');
            pending_dash = true;
        }
    }
    while slug.ends_with('-') {
        slug.pop();
    }
    if slug.is_empty() {
        "section".to_owned()
    } else {
        slug
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;

    #[test]
    fn nests_sections_by_heading_level() {
        let content = "# Top\n\nintro\n\n## Child\n\nchild body\n\n### Grandchild\n\ngrandchild body\n\n## Sibling\n\nsibling body\n";
        let parsed = parse_context(content, "Title");
        assert_eq!(parsed.title, "Top");
        assert_eq!(parsed.last_verified, None);
        assert_eq!(parsed.description, "intro");
        assert_eq!(parsed.sections.len(), 2);
        let child = &parsed.sections[0];
        assert_eq!(child.heading(), "Child");
        assert_eq!(child.children().len(), 1);
        assert_eq!(child.children()[0].heading(), "Grandchild");
        assert_eq!(parsed.sections[1].heading(), "Sibling");
    }

    #[test]
    fn ignores_headings_inside_fences() {
        let content = "# Top\n\n```\n# Not a heading\n```\n\n## Child\n\nbody\n";
        let parsed = parse_context(content, "Title");
        assert_eq!(parsed.title, "Top");
        assert_eq!(parsed.last_verified, None);
        assert_eq!(parsed.description, "```\n# Not a heading\n```");
        assert_eq!(parsed.sections.len(), 1);
        assert_eq!(parsed.sections[0].heading(), "Child");
    }

    #[test]
    fn no_headings_produces_description_only() {
        let parsed = parse_context("plain text", "Title");
        assert_eq!(parsed.title, "Title");
        assert_eq!(parsed.description, "plain text");
        assert!(parsed.sections.is_empty());
    }

    #[test]
    fn duplicate_headings_get_unique_ids() {
        let content = "# Title\n\n# Same\n\none\n\n# Same\n\ntwo\n";
        let parsed = parse_context(content, "Title");
        assert_eq!(parsed.sections[0].id(), &SectionId::new("same"));
        assert_eq!(parsed.sections[1].id(), &SectionId::new("same-2"));
    }

    #[test]
    fn first_h1_becomes_title_and_its_body_becomes_description() {
        let content = "# Real Title\n\nFirst paragraph\ncontinues here.\n\nSecond.\n";
        let parsed = parse_context(content, "Fallback");
        assert_eq!(parsed.title, "Real Title");
        assert_eq!(parsed.last_verified, None);
        assert_eq!(
            parsed.description,
            "First paragraph\ncontinues here.\n\nSecond."
        );
        assert!(parsed.sections.is_empty());
    }

    #[test]
    fn content_before_h1_and_h1_body_are_combined_in_description() {
        let content = "preamble\n\n# Title\n\nbody\n\n## Child\n\nchild body\n";
        let parsed = parse_context(content, "Fallback");
        assert_eq!(parsed.title, "Title");
        assert_eq!(parsed.description, "preamble\n\nbody");
        assert_eq!(parsed.sections.len(), 1);
        assert_eq!(parsed.sections[0].heading(), "Child");
    }

    #[test]
    fn extracts_last_verified_from_top_level_content() {
        let content = "# Title\n\nLast verified: 2026-08-16\n\nScope: docs.\n\n## Child\n\nbody\n";
        let parsed = parse_context(content, "Fallback");
        assert_eq!(parsed.title, "Title");
        assert_eq!(
            parsed.last_verified,
            Some(NaiveDate::from_ymd_opt(2026, 8, 16).expect("valid date"))
        );
        assert_eq!(parsed.description, "Scope: docs.");
        assert_eq!(parsed.sections.len(), 1);
    }

    #[test]
    fn invalid_last_verified_stays_in_description() {
        let content = "# Title\n\nLast verified: YYYY-MM-DD\n\nScope: docs.\n";
        let parsed = parse_context(content, "Fallback");
        assert_eq!(parsed.last_verified, None);
        assert_eq!(
            parsed.description,
            "Last verified: YYYY-MM-DD\n\nScope: docs."
        );
    }
}
