//! Compaction: fold live ops into a new manifest (SPEC §2.8.B).

use std::collections::{BTreeMap, BTreeSet, HashSet};

use super::chunk_packs::{ChunkResult, referenced_chunks, repack, repack_incremental};
use super::collect::collect;
use super::expiry::{drop_expired, live_set, mark_orphans};
use super::index_layers::{chunk_layers, history_layers, object_layers};
use super::lease::LeaseKeeper;
use super::plan_objects::{ObjectPlan, plan, plan_incremental};
use super::reach::{Reached, Walker};
use super::successor::{
    commit, new_edges, replace_layers, successor, sweep, sweep_leases, tombstone,
};
use super::write_objects::{ObjectWriter, Written};
use super::{Options, Report};
use crate::error::{Result, corrupt};
use crate::ids::{ContentId, Oid};
use crate::meta::layout::op_path;
use crate::meta::{FileRef, Manifest, QuarantineEntry, QuarantinedOp, TombstoneKind, UpdateKind};
use crate::repo::catalog::{ObjectCatalog, Sources};
use crate::repo::objects::RemoteObjects;
use crate::repo::{RepoView, Repository};
use crate::state::eval::{self, LiveOp, RefState, Resolution};

/// The decisions taken before anything is written.
struct Folding {
    ops: Vec<LiveOp>,
    /// Ops to quarantine in this manifest.
    lost: BTreeSet<ContentId>,
    resolution: Resolution,
    reached: Reached,
    /// True when no ref or conflict went backwards, so untouched packs need
    /// neither walking nor dead-object pruning.
    incremental: bool,
    used_quarantine: bool,
}

fn roots(state: &RefState) -> impl Iterator<Item = Oid> + '_ {
    state
        .refs
        .values()
        .copied()
        .chain(state.conflicts.values().map(|c| c.oid))
}

fn base_state(view: &RepoView) -> RefState {
    let m = &view.effective;
    RefState {
        refs: m.refs.clone(),
        conflicts: m.conflicts.clone(),
        head: m.head_symref.clone(),
        policy: m.policy.clone(),
    }
}

fn unlisted_quarantined(view: &RepoView) -> BTreeSet<ContentId> {
    let listed: BTreeSet<ContentId> = view
        .effective
        .quarantined_ops
        .iter()
        .map(|q| q.op_id)
        .collect();
    view.ops.quarantined.difference(&listed).copied().collect()
}

/// Checks whether every ref and conflict of the effective manifest is still
/// reachable from the resolved state without walking untouched packs.
fn can_fold_incrementally(
    walker: &Walker<'_>,
    view: &RepoView,
    active: &ObjectCatalog,
    options: &Options,
) -> Result<bool> {
    if options.full || view.manifests.tips.len() != 1 {
        return Ok(false);
    }
    if view.state().policy.repack.dead_ratio_permille
        < view.effective.policy.repack.dead_ratio_permille
    {
        return Ok(false);
    }
    for live in &view.ops.live {
        if !live.op.conflict_resolutions.is_empty() {
            return Ok(false);
        }
        let monotonic = live.op.updates.iter().all(|u| {
            u.new_oid.is_some() && matches!(u.kind, UpdateKind::FastForward | UpdateKind::Create)
        });
        if !monotonic {
            return Ok(false);
        }
    }
    let resolved = &view.resolution.state;
    for (name, old) in &view.effective.conflicts {
        if resolved.conflicts.get(name) != Some(old) {
            return Ok(false);
        }
    }
    for (name, &old_oid) in &view.effective.refs {
        let Some(&new_oid) = resolved.refs.get(name) else {
            return Ok(false);
        };
        if !walker.advances_within_new(active, old_oid, new_oid)? {
            return Ok(false);
        }
    }
    Ok(true)
}

fn decide_full(repo: &Repository, walker: &Walker<'_>, view: &RepoView) -> Result<Folding> {
    download_active_packs(repo, view)?;
    let base = base_state(view);
    // Usually nothing is lost, and then one walk of the resolved state covers
    // nearly all that the checks of the manifest and the ops have to see.
    let mut outcome = walker.walk(roots(&view.resolution.state), &HashSet::new())?;
    let known = match outcome.complete {
        true => outcome.reached.keys().copied().collect(),
        false => HashSet::new(),
    };
    let (ops, mut lost) = walker.check_ops(roots(&base), &view.ops.live, known)?;
    let mut resolution = view.resolution.clone();
    if !lost.is_empty() {
        for id in &lost {
            walker.objects.repo.env.warn(format!(
                "quarantining push {}: data it needs no longer exists",
                id.short()
            ));
        }
        resolution = eval::resolve(&base, &ops, walker.objects)?;
        outcome = walker.walk(roots(&resolution.state), &HashSet::new())?;
    }
    if !outcome.complete {
        return corrupt("resolved refs reach missing objects");
    }
    lost.extend(unlisted_quarantined(view));
    Ok(Folding {
        ops,
        lost,
        resolution,
        reached: outcome.reached,
        incremental: false,
        used_quarantine: outcome.used_quarantine,
    })
}

fn decide(
    repo: &Repository,
    walker: &Walker<'_>,
    view: &RepoView,
    options: &Options,
) -> Result<Folding> {
    let active = ObjectCatalog::new(Sources::active_objects(
        &view.effective.pack_index_layers,
        &view.effective.active_packs,
        view.listing.clone(),
    ));
    if can_fold_incrementally(walker, view, &active, options)? {
        let checked = walker.check_ops_incremental(&view.ops.live, &active)?;
        if checked.bad.is_empty() {
            return Ok(Folding {
                ops: checked.good,
                lost: unlisted_quarantined(view),
                resolution: view.resolution.clone(),
                reached: checked.reached,
                incremental: true,
                used_quarantine: checked.used_quarantine,
            });
        }
    }
    decide_full(repo, walker, view)
}

struct Repacked {
    objects: ObjectPlan,
    written: Written,
    chunks: ChunkResult,
}

fn rewrite(
    walker: &Walker<'_>,
    view: &RepoView,
    folding: &Folding,
    full: bool,
) -> Result<Repacked> {
    let objects = if folding.incremental {
        plan_incremental(
            walker,
            view,
            &folding.ops,
            &folding.reached,
            folding.used_quarantine,
        )?
    } else {
        plan(walker, view, &folding.ops, &folding.reached, full)?
    };
    let policy = &folding.resolution.state.policy.repack;
    let written = ObjectWriter {
        walker,
        sources: &objects.sources,
        reached: &folding.reached,
        hint_sources: if folding.incremental {
            objects.chosen_count
        } else {
            0
        },
        window: policy.compact_delta_window,
        depth: policy.compact_delta_depth,
        memory: policy.window_memory_bytes,
    }
    .write(&objects)?;
    let chunks = if folding.incremental {
        repack_incremental(
            walker,
            view,
            &folding.ops,
            written.live.as_ref(),
            written.dead.as_ref(),
        )?
    } else {
        let needed = referenced_chunks(walker, &objects.untouched, written.live.as_ref())?;
        repack(walker, view, &folding.ops, &needed, full)?
    };
    Ok(Repacked {
        objects,
        written,
        chunks,
    })
}

fn nothing_to_fold(view: &RepoView, folding: &Folding, repacked: &Repacked) -> bool {
    view.ops.live.is_empty()
        && folding.lost.is_empty()
        && repacked.objects.retired.is_empty()
        && repacked.written.live.is_none()
        && repacked.written.dead.is_none()
        && repacked.chunks.retired.is_empty()
        && repacked.chunks.live.is_none()
        && repacked.chunks.dead.is_none()
}

/// Fetches index layers and incoming op files together so incremental
/// compaction avoids downloading untouched active packs.
fn download_incremental_inputs(repo: &Repository, view: &RepoView) -> Result<()> {
    let m = &view.effective;
    let listing = Some(view.listing.as_ref());
    let layers = m.pack_index_layers.iter().chain(&m.chunk_index_layers);
    repo.download_all(layers, listing)?;
    let incoming = view.ops.live.iter().flat_map(|o| o.op.files());
    repo.download_small(incoming, listing)
}

/// Full reachability reads every small active pack, so fetch them in parallel.
fn download_active_packs(repo: &Repository, view: &RepoView) -> Result<()> {
    repo.download_small(&view.effective.active_packs, Some(view.listing.as_ref()))
}

pub(super) fn fold(
    repo: &Repository,
    view: &RepoView,
    lease: &LeaseKeeper<'_>,
    options: &Options,
) -> Result<Report> {
    download_incremental_inputs(repo, view)?;
    let catalog = view.object_catalog();
    let chunk_catalog = view.chunk_catalog();
    let objects = RemoteObjects::new(repo, &catalog);
    let walker = Walker {
        objects: &objects,
        chunks: &chunk_catalog,
    };
    let folding = decide(repo, &walker, view, options)?;
    lease.ensure_held()?;
    let repacked = rewrite(&walker, view, &folding, options.full)?;
    if nothing_to_fold(view, &folding, &repacked) {
        return collect(repo, view, lease);
    }
    lease.ensure_held()?;
    let next = assemble(repo, view, &folding, &repacked)?;
    finish(repo, view, lease, folding, next)
}

fn finish(
    repo: &Repository,
    view: &RepoView,
    lease: &LeaseKeeper<'_>,
    folding: Folding,
    mut next: Manifest,
) -> Result<Report> {
    let now = next.created_at;
    let expired = drop_expired(&mut next, now, &BTreeSet::new());
    let live = live_set(&next, &[]);
    mark_orphans(&mut next, &view.snapshot.listing, &live, &expired, now);
    let (id, committed) = commit(repo, lease, next)?;
    let deleted = sweep(repo, lease, &committed, &[], &expired)?;
    sweep_leases(repo)?;
    Ok(Report {
        manifest: Some(id),
        folded: folding.ops.len(),
        quarantined: folding.lost.into_iter().collect(),
        orphans: committed.orphan_candidates.len(),
        deleted,
    })
}

fn assemble(
    repo: &Repository,
    view: &RepoView,
    folding: &Folding,
    repacked: &Repacked,
) -> Result<Manifest> {
    let mut next = successor(repo, view);
    apply_state(&mut next, &folding.resolution);
    install_packs(&mut next, repacked);
    let live = repacked.written.live.as_ref();
    let pidx = object_layers(repo, view, &next.active_packs, live)?;
    let live_chunks = repacked.chunks.live.as_ref();
    let cidx = chunk_layers(repo, view, &next.active_chunk_packs, live_chunks)?;
    let hdag = history_layers(repo, view, new_edges(view, &folding.ops))?;
    replace_layers(&mut next, |m| &mut m.pack_index_layers, pidx);
    replace_layers(&mut next, |m| &mut m.chunk_index_layers, cidx);
    replace_layers(&mut next, |m| &mut m.history_dag_layers, hdag);
    record_ops(&mut next, view, folding);
    Ok(next)
}

fn apply_state(next: &mut Manifest, resolution: &Resolution) {
    let now = next.created_at;
    next.refs = resolution.state.refs.clone();
    next.conflicts = resolution.state.conflicts.clone();
    next.head_symref = resolution.state.head.clone();
    next.policy = resolution.state.policy.clone();
    for name in &resolution.resolved {
        next.resolved_conflicts.insert(name.clone(), now);
    }
    // Old entries only matter against forks younger than the manifest grace.
    let grace = next.policy.gc.manifest_grace_seconds;
    next.resolved_conflicts
        .retain(|_, at| now.saturating_sub(*at) <= grace);
}

fn install_packs(next: &mut Manifest, repacked: &Repacked) {
    let now = next.created_at;
    next.active_packs = repacked
        .objects
        .untouched
        .iter()
        .cloned()
        .chain(repacked.written.live.iter().map(|p| p.file.clone()))
        .collect();
    next.active_chunk_packs = repacked
        .chunks
        .untouched
        .iter()
        .cloned()
        .chain(repacked.chunks.live.iter().map(|p| p.file.clone()))
        .collect();
    let dead: Vec<FileRef> = repacked
        .written
        .dead
        .iter()
        .map(|p| p.file.clone())
        .chain(repacked.chunks.dead.iter().map(|p| p.file.clone()))
        .collect();
    for file in dead {
        next.quarantine_packs.retain(|q| q.file.path != file.path);
        next.quarantine_packs.push(QuarantineEntry {
            file,
            quarantined_at: now,
        });
    }
    let active: BTreeSet<String> = next
        .active_packs
        .iter()
        .chain(&next.active_chunk_packs)
        .map(|f| f.path.clone())
        .collect();
    next.quarantine_packs
        .retain(|q| !active.contains(&q.file.path));
    for file in repacked
        .objects
        .retired
        .iter()
        .chain(&repacked.chunks.retired)
    {
        tombstone(next, file.path.clone(), TombstoneKind::File, now);
    }
}

fn record_ops(next: &mut Manifest, view: &RepoView, folding: &Folding) {
    let now = next.created_at;
    for id in &folding.lost {
        let Some(op) = view.snapshot.ops.get(id) else {
            continue;
        };
        next.quarantined_ops.push(QuarantinedOp {
            op_id: *id,
            packs: op.packs.iter().map(|f| f.path.clone()).collect(),
            chunk_packs: op.chunk_packs.iter().map(|f| f.path.clone()).collect(),
            quarantined_at: now,
        });
    }
    let previous: BTreeSet<ContentId> = view.effective.op_frontier.iter().copied().collect();
    let mut covered = previous.clone();
    covered.extend(folding.ops.iter().map(|o| o.id));
    let frontier = view.history.ops.antichain(&covered);
    for id in covered.difference(&frontier) {
        tombstone(next, op_path(*id), TombstoneKind::Op, now);
    }
    next.op_frontier = frontier.into_iter().collect();
    let folded_files: BTreeMap<&str, ()> = folding
        .ops
        .iter()
        .flat_map(|o| o.op.files())
        .map(|f| (f.path.as_str(), ()))
        .collect();
    for path in folded_files.into_keys() {
        tombstone(next, path.to_string(), TombstoneKind::File, now);
    }
}
