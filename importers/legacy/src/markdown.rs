use std::collections::HashMap;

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

/// Returns the first ATX H1 outside fenced code blocks.
pub fn derive_title(content: &str) -> Option<String> {
    let mut in_fence = false;
    for line in content.lines() {
        if is_fence(line) {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        if let Some((1, heading)) = atx_heading(line)
            && !heading.is_empty()
        {
            return Some(heading);
        }
    }
    None
}

/// Returns the first non-heading paragraph, collapsed and capped at 500 chars.
pub fn derive_description(content: &str) -> String {
    let mut in_fence = false;
    let mut paragraph = Vec::new();
    for line in content.lines() {
        if is_fence(line) {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        if atx_heading(line).is_some() {
            continue;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            if !paragraph.is_empty() {
                break;
            }
            continue;
        }
        paragraph.push(trimmed);
    }
    paragraph.join(" ").chars().take(500).collect()
}

/// Parses legacy Markdown into a nested section tree.
///
/// Headings become sections, heading depth becomes nesting, and content before
/// the first heading becomes an `intro` section. With no headings, the whole
/// content becomes a single `content` section.
pub fn parse_sections(content: &str, default_title: &str) -> Vec<ContextSection> {
    let (intro, flat) = parse_flat(content);
    if flat.is_empty() {
        return vec![ContextSection::new(
            SectionId::new("content"),
            default_title,
            content.trim(),
        )];
    }

    let mut slugs = HashMap::new();
    let mut roots = Vec::new();
    if !intro.trim().is_empty() {
        roots.push(ContextSection::new(
            SectionId::new("intro"),
            default_title,
            intro.trim(),
        ));
    }
    let mut index = 0;
    roots.extend(build_nodes(&flat, &mut index, 0, &mut slugs));
    roots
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

    #[test]
    fn nests_sections_by_heading_level() {
        let content = "# Top\n\nintro\n\n## Child\n\nchild body\n\n### Grandchild\n\ngrandchild body\n\n## Sibling\n\nsibling body\n";
        let sections = parse_sections(content, "Title");
        assert_eq!(sections.len(), 1);
        let top = &sections[0];
        assert_eq!(top.heading(), "Top");
        assert_eq!(top.children().len(), 2);
        let child = &top.children()[0];
        assert_eq!(child.heading(), "Child");
        assert_eq!(child.children().len(), 1);
        assert_eq!(child.children()[0].heading(), "Grandchild");
        assert_eq!(top.children()[1].heading(), "Sibling");
    }

    #[test]
    fn ignores_headings_inside_fences() {
        let content = "# Top\n\n```\n# Not a heading\n```\n\n## Child\n\nbody\n";
        let sections = parse_sections(content, "Title");
        assert_eq!(sections[0].children().len(), 1);
    }

    #[test]
    fn no_headings_produces_content_section() {
        let sections = parse_sections("plain text", "Title");
        assert_eq!(sections.len(), 1);
        assert_eq!(sections[0].id(), &SectionId::new("content"));
        assert_eq!(sections[0].heading(), "Title");
        assert_eq!(sections[0].description(), "plain text");
    }

    #[test]
    fn duplicate_headings_get_unique_ids() {
        let content = "# Same\n\none\n\n# Same\n\ntwo\n";
        let sections = parse_sections(content, "Title");
        assert_eq!(sections[0].id(), &SectionId::new("same"));
        assert_eq!(sections[1].id(), &SectionId::new("same-2"));
    }

    #[test]
    fn derives_title_and_description() {
        let content = "# Real Title\n\nFirst paragraph\ncontinues here.\n\nSecond.\n";
        assert_eq!(derive_title(content).as_deref(), Some("Real Title"));
        assert_eq!(
            derive_description(content),
            "First paragraph continues here."
        );
    }
}
