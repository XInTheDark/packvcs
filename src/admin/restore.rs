//! Bringing back history that only quarantine still holds (issue C10).

use std::collections::{BTreeMap, HashSet};

use crate::compact::reach::Walker;
use crate::error::{Error, Result, corrupt};
use crate::format::envelope::{ContainerKind, section};
use crate::format::pvk::{CommitParents, decode_commit_parents};
use crate::ids::{ContentId, Oid};
use crate::meta::refname::{PRIVATE_PREFIX, is_valid_ref};
use crate::meta::{RefUpdate, UpdateKind};
use crate::objects::walk::ObjectProvider;
use crate::push::{Draft, submit};
use crate::repo::objects::RemoteObjects;
use crate::repo::{Guard, RepoView, Repository};
use crate::state::eval::RefState;

/// The tip of a line of history that no ref reaches any more.
#[derive(Clone, Debug)]
pub struct Restorable {
    pub oid: Oid,
    pub committer_time: i64,
    pub summary: String,
    /// When its data was set aside; it is purged after the retention period.
    pub quarantined_at: u64,
}

fn tips(state: &RefState) -> impl Iterator<Item = Oid> + '_ {
    state
        .refs
        .values()
        .copied()
        .chain(state.conflicts.values().map(|c| c.oid))
}

/// Commits held in quarantine, with when each was set aside.
fn quarantined(repo: &Repository, view: &RepoView) -> Result<BTreeMap<Oid, (CommitParents, u64)>> {
    let mut found = BTreeMap::new();
    for entry in &view.effective.quarantine_packs {
        if entry.file.kind() != Some(ContainerKind::Pack) {
            continue;
        }
        let bytes = repo.section(&entry.file, section::COMMIT_PARENTS, Some(&view.listing))?;
        for commit in decode_commit_parents(&bytes, repo.format())? {
            found.insert(commit.oid, (commit, entry.quarantined_at));
        }
    }
    Ok(found)
}

fn summary(objects: &RemoteObjects<'_>, oid: Oid) -> Result<String> {
    let data = objects.read(oid)?;
    let text = String::from_utf8_lossy(&data);
    let message = text.split_once("\n\n").map_or("", |(_, body)| body);
    Ok(message.lines().next().unwrap_or("").to_string())
}

/// Newest first.
pub fn restorable(repo: &Repository) -> Result<Vec<Restorable>> {
    let view = repo.view(Guard::Reader)?;
    let catalog = view.object_catalog();
    let objects = RemoteObjects::new(repo, &catalog);
    let current = objects.commit_closure(tips(view.state()))?;
    let mut lost = quarantined(repo, &view)?;
    lost.retain(|oid, _| !current.contains(oid));
    let inner: HashSet<Oid> = lost
        .values()
        .flat_map(|(c, _)| c.parents.iter().copied())
        .collect();
    let mut found = Vec::new();
    for (oid, (commit, quarantined_at)) in &lost {
        if !inner.contains(oid) {
            found.push(Restorable {
                oid: *oid,
                committer_time: commit.committer_time,
                summary: summary(&objects, *oid)?,
                quarantined_at: *quarantined_at,
            });
        }
    }
    found.sort_by_key(|r| std::cmp::Reverse((r.committer_time, r.oid)));
    Ok(found)
}

/// Creates `target` at `oid` if everything it needs still exists. The next
/// compaction moves its data back out of quarantine.
pub fn restore(repo: &Repository, oid: Oid, target: &str) -> Result<ContentId> {
    if !is_valid_ref(target) || target.starts_with(PRIVATE_PREFIX) {
        return Err(Error::Usage(format!(
            "`{target}` is not a ref that can be created"
        )));
    }
    let view = repo.view(Guard::Reader)?;
    if view.state().refs.contains_key(target) {
        return Err(Error::Usage(format!("`{target}` already exists")));
    }
    let catalog = view.object_catalog();
    let chunks = view.chunk_catalog();
    let objects = RemoteObjects::new(repo, &catalog);
    let walker = Walker {
        objects: &objects,
        chunks: &chunks,
    };
    if objects.locate(oid)?.is_none() {
        return Err(Error::Usage(format!(
            "{oid} is not stored in this repository"
        )));
    }
    if !walker.walk([oid], &HashSet::new())?.complete {
        return corrupt(format!(
            "{oid} cannot be restored: part of its data is gone"
        ));
    }
    let draft = Draft {
        updates: vec![RefUpdate {
            name: target.to_string(),
            old_oid: None,
            new_oid: Some(oid),
            kind: UpdateKind::Create,
            lease_oid: None,
        }],
        ..Draft::default()
    };
    submit(repo, &view, draft)
}
