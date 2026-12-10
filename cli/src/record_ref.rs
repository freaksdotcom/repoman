//! Shared parsing for `KIND:ID` record references.

use anyhow::{anyhow, bail};
use repository_state_domain::{LinkDomain, RecordRef};

/// Parses a record reference such as `todo:t1`, `context:c1`, or `plan:p1`.
pub fn parse_record_ref(value: &str) -> anyhow::Result<RecordRef> {
    let (kind, id) = value
        .split_once(':')
        .ok_or_else(|| anyhow!("record ref must be KIND:ID, such as plan:p1 or todo:t1"))?;
    let domain = LinkDomain::from_text(kind).ok_or_else(|| {
        anyhow!("invalid record ref kind {kind:?}; expected todo, context, or plan")
    })?;
    if id.is_empty() {
        bail!("record ref ID must be non-empty");
    }
    Ok(RecordRef::new(domain, id))
}
