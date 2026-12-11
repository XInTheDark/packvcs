//! Building, committing and sweeping behind the next manifest.

use std::collections::BTreeSet;

use super::authority::all_leases;
use super::expiry::live_set;
use super::index_layers::Layers;
use super::lease::LeaseKeeper;
use crate::backend::parallel;
use crate::error::Result;
use crate::format::hdag::{Edge, HistoryEdges};
use crate::ids::ContentId;
use crate::meta::layout::manifest_path;
use crate::meta::{Manifest, Tombstone, TombstoneKind};
use crate::repo::{RepoView, Repository};
use crate::state::eval::LiveOp;

/// Expired leases are removed this long after they lapse.
const LEASE_LINGER: u64 = 3_600;

pub(super) fn tombstone(next: &mut Manifest, path: String, kind: TombstoneKind, now: u64) {
    if !next.tombstones.iter().any(|t| t.path == path) {
        next.tombstones.push(Tombstone {
            path,
            kind,
            tombstoned_at: now,
        });
    }
}

/// The effective manifest as a child of the current tips, which it dooms.
pub(super) fn successor(repo: &Repository, view: &RepoView) -> Manifest {
    let now = repo.env.now();
    let mut next = view.effective.clone();
    next.seq = view.effective.seq + 1;
    next.created_at = now;
    next.created_by = repo.env.client_id.clone();
    let mut parents = view.manifests.tips.clone();
    parents.sort();
    next.parent_manifests = parents;
    for id in &view.manifests.tips {
        let seq = view.snapshot.manifests[id].seq;
        tombstone(
            &mut next,
            manifest_path(seq, *id),
            TombstoneKind::Manifest,
            now,
        );
    }
    next
}

/// The history edges the next manifest adds: its parents' and the folded ops'.
pub(super) fn new_edges(view: &RepoView, folded: &[LiveOp]) -> HistoryEdges {
    let manifests = view
        .manifests
        .tips
        .iter()
        .map(|id| {
            let m = &view.snapshot.manifests[id];
            Edge {
                id: *id,
                rank: m.seq,
                parents: m.parent_manifests.clone(),
            }
        })
        .collect();
    let ops = folded
        .iter()
        .map(|o| Edge {
            id: o.id,
            rank: o.op.dag_height,
            parents: o.op.parent_ops.clone(),
        })
        .collect();
    HistoryEdges { ops, manifests }
}

pub(super) fn replace_layers(
    next: &mut Manifest,
    slot: fn(&mut Manifest) -> &mut Vec<crate::meta::FileRef>,
    layers: Layers,
) {
    let now = next.created_at;
    *slot(next) = layers.kept;
    for file in layers.dropped {
        tombstone(next, file.path, TombstoneKind::File, now);
    }
}

/// Uploads the manifest, which makes it current, and records it locally.
pub(super) fn commit(
    repo: &Repository,
    lease: &LeaseKeeper<'_>,
    mut next: Manifest,
) -> Result<(ContentId, Manifest)> {
    let kept = next.referenced_paths();
    next.tombstones.retain(|t| !kept.contains(&t.path));
    next.orphan_candidates.retain(|o| !kept.contains(&o.path));
    next.validate()?;
    let bytes = next.encode()?;
    let id = ContentId::of(&bytes);
    lease.ensure_held()?;
    repo.upload_bytes(&manifest_path(next.seq, id), &bytes)?;
    repo.record_written(id)?;
    Ok((id, next))
}

/// Pass 2: only after the manifest is durably in place.
pub(super) fn sweep(
    repo: &Repository,
    lease: &LeaseKeeper<'_>,
    committed: &Manifest,
    unfolded: &[LiveOp],
    expired: &BTreeSet<String>,
) -> Result<Vec<String>> {
    if expired.is_empty() {
        return Ok(Vec::new());
    }
    lease.ensure_held()?;
    let live = live_set(committed, unfolded);
    let doomed: Vec<String> = expired.difference(&live).cloned().collect();
    let backend = repo.backend();
    parallel::each(backend.parallelism(), &doomed, |path| backend.delete(path))?;
    Ok(doomed)
}

pub(super) fn sweep_leases(repo: &Repository) -> Result<()> {
    let now = repo.env.now();
    for lease in all_leases(repo)? {
        if lease.expires.saturating_add(LEASE_LINGER) < now {
            repo.backend().delete(&lease.path())?;
        }
    }
    Ok(())
}
