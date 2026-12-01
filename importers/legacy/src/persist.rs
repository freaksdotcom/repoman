//! Writes a mapped archive into the native SQLite store.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use repository_state_domain::{LinkDomain, RepositoryKey, Revision};
use repository_state_store::{ImportChange, ImportSnapshot, ImportSummary};
use repository_state_store_sqlite::SqliteStore;
use serde::Serialize;

use crate::archive::ImportedArchive;
use crate::error::ImportError;

/// Result of writing one archive to the native store.
#[derive(Debug, Serialize)]
pub struct ImportReport {
    /// Database path that received the import.
    pub database: PathBuf,
    /// Insert and skip counts for the batch.
    pub summary: ImportSummary,
}

/// Opens `database` and writes every archive snapshot and change row.
pub(crate) fn write_archive(
    archive: &ImportedArchive,
    database: &Path,
) -> Result<ImportReport, ImportError> {
    let mut store = SqliteStore::open(database, "legacy-importer@localhost")?;
    let summary = write_archive_to_store(archive, &mut store)?;
    Ok(ImportReport {
        database: database.to_path_buf(),
        summary,
    })
}

/// Writes archive snapshots and changes through an existing store.
pub(crate) fn write_archive_to_store(
    archive: &ImportedArchive,
    store: &mut SqliteStore,
) -> Result<ImportSummary, ImportError> {
    let repositories: BTreeMap<&str, RepositoryKey> = archive
        .repositories
        .iter()
        .map(|key| (key.as_str(), RepositoryKey::new(key)))
        .collect();

    let mut snapshots = Vec::new();
    for record in &archive.todos {
        snapshots.push(ImportSnapshot::Todo {
            repository: repository(&repositories, &record.repository_key)?,
            record: &record.record,
        });
    }
    for record in &archive.plans {
        snapshots.push(ImportSnapshot::Plan {
            repository: repository(&repositories, &record.repository_key)?,
            record: &record.record,
        });
    }
    for record in &archive.contexts {
        snapshots.push(ImportSnapshot::Context {
            repository: repository(&repositories, &record.repository_key)?,
            record: &record.record,
        });
    }
    for record in &archive.links {
        snapshots.push(ImportSnapshot::Link {
            repository: repository(&repositories, &record.repository_key)?,
            record: &record.record,
        });
    }

    let mut changes = Vec::with_capacity(archive.changes.len());
    for change in &archive.changes {
        let domain = LinkDomain::from_text(&change.domain).ok_or_else(|| {
            ImportError::invalid(
                &change.legacy_event_id,
                format!("unknown change domain {:?}", change.domain),
            )
        })?;
        let revision = Revision::new(change.record_revision).ok_or_else(|| {
            ImportError::invalid(
                &change.legacy_event_id,
                format!("invalid change revision {}", change.record_revision),
            )
        })?;
        changes.push(ImportChange {
            repository: repository(&repositories, &change.repository_key)?,
            domain,
            record_id: &change.record_id,
            revision,
            action: &change.action,
            actor: &change.actor,
            occurred_at: change.occurred_at,
        });
    }

    Ok(store.import(snapshots, changes)?)
}

fn repository<'a>(
    repositories: &'a BTreeMap<&str, RepositoryKey>,
    key: &str,
) -> Result<&'a RepositoryKey, ImportError> {
    repositories
        .get(key)
        .ok_or_else(|| ImportError::MissingRepository {
            key: key.to_owned(),
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{DateTime, Utc};
    use repository_state_domain::{
        ChangeAction, Link, LinkDomain, LinkId, LinkType, PlanId, RecordRef, Status, Todo, TodoId,
    };
    use repository_state_store::RecordStore;

    use crate::archive::{ImportedChange, ImportedRecord};

    fn at(seconds: i64) -> DateTime<Utc> {
        DateTime::from_timestamp(seconds, 0).expect("valid timestamp")
    }

    #[test]
    fn writes_archive_records_and_changes() {
        let at = at(0);
        let archive = ImportedArchive {
            source: "test".to_owned(),
            filter: vec!["todo".to_owned()],
            event_count: 1,
            todo_events: 1,
            plan_events: 0,
            context_events: 0,
            other_events: 0,
            repositories: vec!["repo1".to_owned()],
            changes: vec![ImportedChange {
                change_id: 1,
                repository_key: "repo1".to_owned(),
                domain: "todo".to_owned(),
                record_id: "t1".to_owned(),
                record_revision: 1,
                action: ChangeAction::Create,
                actor: "legacy-agent".to_owned(),
                occurred_at: at,
                legacy_event_id: "e1".to_owned(),
            }],
            todos: vec![ImportedRecord {
                repository_key: "repo1".to_owned(),
                current: true,
                original: None,
                record: Todo::new(TodoId::new("t1"), "Title", at),
            }],
            plans: Vec::new(),
            contexts: Vec::new(),
            links: vec![ImportedRecord {
                repository_key: "repo1".to_owned(),
                current: true,
                original: None,
                record: {
                    let repository = RepositoryKey::new("repo1");
                    let source = RecordRef::plan(&PlanId::new("p1"));
                    let target = RecordRef::todo(&TodoId::new("t1"));
                    Link {
                        link_id: LinkId::derive(
                            &repository,
                            &source,
                            &target,
                            LinkType::References,
                        ),
                        revision: Revision::FIRST,
                        status: Status::Active,
                        source: source.clone(),
                        target: target.clone(),
                        link_type: LinkType::References,
                        created_at: at,
                        updated_at: at,
                        started_at: Some(at),
                        completed_at: None,
                    }
                },
            }],
        };
        let mut store = SqliteStore::open_in_memory("test@host").expect("store opens");

        let summary = write_archive_to_store(&archive, &mut store).expect("import succeeds");

        assert_eq!(summary.repositories, 1);
        assert_eq!(summary.snapshots, 2);
        assert_eq!(summary.changes, 1);
        let stored = store
            .todo(&RepositoryKey::new("repo1"), &TodoId::new("t1"))
            .expect("read succeeds")
            .expect("todo exists");
        assert_eq!(stored.meta.title, "Title");
        assert_eq!(
            store
                .links_from(
                    &RepositoryKey::new("repo1"),
                    &RecordRef::new(LinkDomain::Plan, "p1"),
                )
                .expect("link read succeeds")
                .len(),
            1
        );
    }
}
