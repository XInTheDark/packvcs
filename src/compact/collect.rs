//! Garbage collection without folding: safe to run on its own.

use std::collections::BTreeSet;

use super::Report;
use super::expiry::{drop_expired, live_set, mark_orphans};
use super::index_layers::history_layers;
use super::lease::LeaseKeeper;
use super::successor::{commit, new_edges, replace_layers, successor, sweep, sweep_leases};
use crate::error::Result;
use crate::meta::Manifest;
use crate::repo::catalog::Origin;
use crate::repo::objects::RemoteObjects;
use crate::repo::{RepoView, Repository};

/// Quarantine files that unfolded live ops still depend on (issue A3).
fn needed_quarantine(repo: &Repository, view: &RepoView) -> Result<BTreeSet<String>> {
    let mut needed = BTreeSet::new();
    if view.ops.live.is_empty() || view.effective.quarantine_packs.is_empty() {
        return Ok(needed);
    }
    let catalog = view.object_catalog();
    let chunks = view.chunk_catalog();
    let objects = RemoteObjects::new(repo, &catalog);
    let base = &view.effective;
    let compacted = objects.commit_closure(
        base.refs
            .values()
            .copied()
            .chain(base.conflicts.values().map(|c| c.oid)),
    )?;
    let tips = view.ops.live.iter().flat_map(|o| o.op.new_tips());
    let reached =
        crate::objects::walk::walk(
            &objects,
            repo.format(),
            tips,
            |o| Ok(compacted.contains(&o)),
        )?;
    for oid in reached.reached.keys() {
        let Some(found) = objects.locate(*oid)? else {
            continue;
        };
        if found.record.storage == crate::format::object::Storage::CdcRecipe {
            for chunk in objects.recipe(&found)?.chunks {
                if let Some(held) = chunks.locate(repo, chunk.id)?
                    && held.origin == Origin::Quarantine
                {
                    needed.insert(held.pack.path);
                }
            }
        }
        if found.origin == Origin::Quarantine {
            needed.insert(found.pack.path);
        }
    }
    Ok(needed)
}

fn orphan_paths(manifest: &Manifest) -> BTreeSet<&str> {
    manifest
        .orphan_candidates
        .iter()
        .map(|o| o.path.as_str())
        .collect()
}

/// Expires, marks and sweeps. Writes a manifest only if something changed or
/// concurrent manifests need sealing.
pub(super) fn collect(
    repo: &Repository,
    view: &RepoView,
    lease: &LeaseKeeper<'_>,
) -> Result<Report> {
    let mut next = successor(repo, view);
    let deferred = needed_quarantine(repo, view)?;
    let expired = drop_expired(&mut next, repo.env.now(), &deferred);
    let live = live_set(&next, &view.ops.live);
    let now = next.created_at;
    mark_orphans(&mut next, &view.snapshot.listing, &live, &expired, now);
    let changed = !expired.is_empty()
        || view.manifests.tips.len() > 1
        || orphan_paths(&next) != orphan_paths(&view.effective);
    if !changed {
        sweep_leases(repo)?;
        return Ok(Report {
            orphans: next.orphan_candidates.len(),
            ..Report::default()
        });
    }
    let history = history_layers(repo, view, new_edges(view, &[]))?;
    replace_layers(&mut next, |m| &mut m.history_dag_layers, history);
    let (id, committed) = commit(repo, lease, next)?;
    let deleted = sweep(repo, lease, &committed, &view.ops.live, &expired)?;
    sweep_leases(repo)?;
    Ok(Report {
        manifest: Some(id),
        orphans: committed.orphan_candidates.len(),
        deleted,
        ..Report::default()
    })
}
