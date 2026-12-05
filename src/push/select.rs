//! Choosing the objects to send and routing large blobs (SPEC §2.6.2, §3.4).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use crate::cdc::route::{Route, by_rules};
use crate::cdc::sample::is_text;
use crate::error::{Error, Result};
use crate::format::object::ObjectType;
use crate::gitcli::{AttributeSet, Git, Occurrence};
use crate::ids::Oid;
use crate::meta::{CdcConfig, UpdateKind};
use crate::objects::links::commit_info;
use crate::repo::RepoView;
use crate::repo::Repository;
use crate::repo::objects::RemoteObjects;

#[derive(Debug, Default)]
pub struct Selection {
    /// Objects for `git pack-objects`, with path hints.
    pub git_objects: Vec<(Oid, Vec<u8>)>,
    pub largest_git: u64,
    /// Blobs to be chunked, with their sizes.
    pub chunked: Vec<(Oid, u64)>,
}

/// Values the remote certainly keeps: refs and conflicts of the effective
/// manifest that no live op deletes or rewrites.
fn retained_tips(view: &RepoView) -> Vec<Oid> {
    let mut disturbed = BTreeSet::new();
    for live in &view.ops.live {
        for update in &live.op.updates {
            if matches!(
                update.kind,
                UpdateKind::Force | UpdateKind::Cas | UpdateKind::Delete
            ) {
                disturbed.insert(update.name.as_str());
            }
        }
        disturbed.extend(live.op.conflict_resolutions.iter().map(|r| r.name.as_str()));
    }
    let refs = view.effective.refs.iter().map(|(n, o)| (n, *o));
    let conflicts = view.effective.conflicts.iter().map(|(n, c)| (n, c.oid));
    refs.chain(conflicts)
        .filter(|(name, _)| !disturbed.contains(name.as_str()))
        .map(|(_, oid)| oid)
        .collect()
}

fn present(local: &Git, oids: Vec<Oid>) -> Result<Vec<Oid>> {
    let known = local.object_infos(&oids)?;
    Ok(oids.into_iter().filter(|o| known.contains_key(o)).collect())
}

pub(super) fn select(
    repo: &Repository,
    local: &Git,
    view: &RepoView,
    tips: &[Oid],
    shallow: bool,
) -> Result<Selection> {
    let excluded = present(local, retained_tips(view))?;
    let listed = local.objects_between(tips, &excluded)?;
    let oids: Vec<Oid> = listed.iter().map(|(o, _)| *o).collect();
    let infos = local.object_infos(&oids)?;
    if infos.len() != oids.iter().collect::<HashSet<_>>().len() {
        return Err(Error::Rejected(
            "the local repository is missing objects this push needs".into(),
        ));
    }
    if shallow {
        refuse_missing_history(repo, local, view, &oids, &infos)?;
    }
    let config = &repo.config.cdc;
    let large: HashSet<Oid> = oids
        .iter()
        .filter(|o| {
            let info = infos[*o];
            info.object_type == ObjectType::Blob && info.size >= config.min_blob_size
        })
        .copied()
        .collect();
    let routes = route_large(local, tips, &excluded, &large, &infos, config)?;
    let mut selection = Selection::default();
    for (oid, hint) in listed {
        let size = infos[&oid].size;
        if routes.get(&oid) == Some(&Route::Chunked) {
            selection.chunked.push((oid, size));
        } else {
            selection.largest_git = selection.largest_git.max(size);
            selection.git_objects.push((oid, hint));
        }
    }
    Ok(selection)
}

/// A shallow clone may only push history whose cut-off parents are already
/// stored remotely; anything else would leave the repository incomplete.
fn refuse_missing_history(
    repo: &Repository,
    local: &Git,
    view: &RepoView,
    oids: &[Oid],
    infos: &HashMap<Oid, crate::gitcli::ObjectInfo>,
) -> Result<()> {
    let catalog = view.object_catalog();
    let remote = RemoteObjects::new(repo, &catalog);
    let sent: HashSet<&Oid> = oids.iter().collect();
    let mut reader = local.batch_reader()?;
    for oid in oids {
        if infos[oid].object_type != ObjectType::Commit {
            continue;
        }
        for parent in commit_info(&reader.read(*oid)?, repo.format())?.parents {
            if !sent.contains(&parent)
                && local.object_infos(&[parent])?.is_empty()
                && remote.locate(parent)?.is_none()
            {
                return Err(Error::Rejected(
                    "shallow update not allowed: the remote lacks history this clone cut off"
                        .into(),
                ));
            }
        }
    }
    Ok(())
}

fn route_large(
    local: &Git,
    tips: &[Oid],
    excluded: &[Oid],
    large: &HashSet<Oid>,
    infos: &HashMap<Oid, crate::gitcli::ObjectInfo>,
    config: &CdcConfig,
) -> Result<HashMap<Oid, Route>> {
    if large.is_empty() {
        return Ok(HashMap::new());
    }
    let occurrences =
        local.blob_occurrences(&commits(local, tips)?, &commits(local, excluded)?, large)?;
    let attributes = attributes_of(local, &occurrences)?;
    let mut routes = HashMap::new();
    let mut undecided = Vec::new();
    for &blob in large {
        let sets: Vec<&AttributeSet> = attributes.get(&blob).into_iter().flatten().collect();
        match by_rules(infos[&blob].size, config, &sets) {
            Some(route) => {
                routes.insert(blob, route);
            }
            None => undecided.push(blob),
        }
    }
    if !undecided.is_empty() {
        let mut reader = local.batch_reader()?;
        for blob in undecided {
            let text = reader.stream(blob, |info, content| is_text(content, info.size))?;
            routes.insert(blob, if text { Route::GitPack } else { Route::Chunked });
        }
    }
    Ok(routes)
}

/// Peels to commits, dropping tags of trees and blobs.
fn commits(local: &Git, oids: &[Oid]) -> Result<Vec<Oid>> {
    let mut found = Vec::new();
    for &oid in oids {
        found.extend(local.peel_to_commit(oid)?);
    }
    Ok(found)
}

/// The attributes of each blob at every place it is introduced.
fn attributes_of(
    local: &Git,
    occurrences: &[Occurrence],
) -> Result<HashMap<Oid, Vec<AttributeSet>>> {
    let mut by_commit: BTreeMap<Oid, Vec<&Occurrence>> = BTreeMap::new();
    for occurrence in occurrences {
        by_commit
            .entry(occurrence.commit)
            .or_default()
            .push(occurrence);
    }
    let mut found: HashMap<Oid, Vec<AttributeSet>> = HashMap::new();
    for (commit, here) in by_commit {
        let paths: Vec<&[u8]> = here.iter().map(|o| o.path.as_slice()).collect();
        let sets = local.attributes_at(commit, &paths)?;
        for occurrence in here {
            if let Some(set) = sets.get(&occurrence.path) {
                found.entry(occurrence.blob).or_default().push(set.clone());
            }
        }
    }
    Ok(found)
}
