//! Combining the file lists of concurrent manifests: anything either side keeps
//! alive stays alive (SPEC §2.3.5).

use std::collections::{BTreeMap, BTreeSet};

use super::Tip;
use crate::meta::{FileRef, Manifest, OrphanCandidate, QuarantineEntry, QuarantinedOp, Tombstone};
use crate::state::graph::Dag;

/// A manifest holding the union of the tips' files. Its refs, head, policy and
/// conflicts are left for [`super::merge_values`].
pub fn merge_files(tips: &[Tip<'_>], ops: &Dag) -> Manifest {
    let mut merged = tips[tips.len() - 1].manifest.clone();
    merged.seq = tips.iter().map(|t| t.manifest.seq).max().unwrap_or(0);
    merged.created_at = tips
        .iter()
        .map(|t| t.manifest.created_at)
        .max()
        .unwrap_or(0);
    merged.parent_manifests = tips
        .iter()
        .map(|t| t.id)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    merged.active_packs = union_files(tips, |m| &m.active_packs);
    merged.active_chunk_packs = union_files(tips, |m| &m.active_chunk_packs);
    merged.pack_index_layers = union_layers(tips, |m| &m.pack_index_layers);
    merged.chunk_index_layers = union_layers(tips, |m| &m.chunk_index_layers);
    merged.history_dag_layers = union_layers(tips, |m| &m.history_dag_layers);
    merged.quarantine_packs = union_quarantine(tips, &merged);
    merged.quarantined_ops = union_quarantined_ops(tips);
    let frontier = tips
        .iter()
        .flat_map(|t| t.manifest.op_frontier.iter().copied())
        .collect();
    merged.op_frontier = ops.antichain(&frontier).into_iter().collect();
    for tip in tips {
        for (name, at) in &tip.manifest.resolved_conflicts {
            let slot = merged.resolved_conflicts.entry(name.clone()).or_insert(*at);
            *slot = (*slot).max(*at);
        }
    }
    let kept = merged.referenced_paths();
    merged.tombstones = union_tombstones(tips, &kept);
    merged.orphan_candidates = union_orphans(tips, &kept);
    merged
}

fn union_files(tips: &[Tip<'_>], list: impl Fn(&Manifest) -> &Vec<FileRef>) -> Vec<FileRef> {
    let mut by_path = BTreeMap::new();
    for tip in tips {
        for file in list(tip.manifest) {
            by_path.insert(file.path.clone(), file.clone());
        }
    }
    by_path.into_values().collect()
}

/// Layers ordered newest owner first, the order readers search them in.
fn union_layers(tips: &[Tip<'_>], list: impl Fn(&Manifest) -> &Vec<FileRef>) -> Vec<FileRef> {
    let mut owners: BTreeMap<&str, (u64, &FileRef)> = BTreeMap::new();
    for tip in tips {
        for file in list(tip.manifest) {
            let slot = owners.entry(&file.path).or_insert((tip.manifest.seq, file));
            slot.0 = slot.0.max(tip.manifest.seq);
        }
    }
    let mut layers: Vec<(u64, &FileRef)> = owners.into_values().collect();
    layers.sort_by(|a, b| (b.0, &b.1.path).cmp(&(a.0, &a.1.path)));
    layers.into_iter().map(|(_, f)| f.clone()).collect()
}

fn union_quarantine(tips: &[Tip<'_>], merged: &Manifest) -> Vec<QuarantineEntry> {
    let active: BTreeSet<&str> = merged
        .active_packs
        .iter()
        .chain(&merged.active_chunk_packs)
        .map(|f| f.path.as_str())
        .collect();
    let mut by_path: BTreeMap<String, QuarantineEntry> = BTreeMap::new();
    for entry in tips.iter().flat_map(|t| &t.manifest.quarantine_packs) {
        if active.contains(entry.file.path.as_str()) {
            continue;
        }
        let slot = by_path
            .entry(entry.file.path.clone())
            .or_insert_with(|| entry.clone());
        slot.quarantined_at = slot.quarantined_at.max(entry.quarantined_at);
    }
    by_path.into_values().collect()
}

fn union_quarantined_ops(tips: &[Tip<'_>]) -> Vec<QuarantinedOp> {
    let mut by_id: BTreeMap<_, QuarantinedOp> = BTreeMap::new();
    for entry in tips.iter().flat_map(|t| &t.manifest.quarantined_ops) {
        let slot = by_id.entry(entry.op_id).or_insert_with(|| entry.clone());
        slot.quarantined_at = slot.quarantined_at.max(entry.quarantined_at);
    }
    by_id.into_values().collect()
}

fn union_tombstones(tips: &[Tip<'_>], kept: &BTreeSet<String>) -> Vec<Tombstone> {
    let mut by_path: BTreeMap<&str, Tombstone> = BTreeMap::new();
    for entry in tips.iter().flat_map(|t| &t.manifest.tombstones) {
        if kept.contains(&entry.path) {
            continue;
        }
        let slot = by_path.entry(&entry.path).or_insert_with(|| entry.clone());
        slot.tombstoned_at = slot.tombstoned_at.max(entry.tombstoned_at);
    }
    by_path.into_values().collect()
}

fn union_orphans(tips: &[Tip<'_>], kept: &BTreeSet<String>) -> Vec<OrphanCandidate> {
    let mut by_path: BTreeMap<&str, OrphanCandidate> = BTreeMap::new();
    for entry in tips.iter().flat_map(|t| &t.manifest.orphan_candidates) {
        if kept.contains(&entry.path) {
            continue;
        }
        let slot = by_path.entry(&entry.path).or_insert_with(|| entry.clone());
        slot.first_seen_at = slot.first_seen_at.max(entry.first_seen_at);
    }
    by_path.into_values().collect()
}
