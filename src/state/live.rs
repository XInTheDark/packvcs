//! Which ops still apply on top of the effective manifest (SPEC §2.4).

use std::collections::{BTreeMap, BTreeSet};

use super::eval::LiveOp;
use super::graph::Dag;
use super::manifests::ManifestView;
use super::snapshot::Snapshot;
use crate::ids::ContentId;
use crate::meta::{Manifest, Op};

#[derive(Clone, Debug, Default)]
pub struct OpView {
    /// Ops already folded into the effective manifest.
    pub superseded: BTreeSet<ContentId>,
    /// Quarantined ops and everything built on them.
    pub quarantined: BTreeSet<ContentId>,
    /// Waiting for a file, manifest or parent that is not visible yet.
    pub pending: BTreeSet<ContentId>,
    /// `O_live`, each op after its parents.
    pub live: Vec<LiveOp>,
}

/// The op DAG: history layers plus every listed op.
pub fn declare_listed(snapshot: &Snapshot, dag: &mut Dag) {
    for (id, op) in &snapshot.ops {
        dag.insert(*id, op.dag_height, &op.parent_ops);
    }
}

pub fn classify(
    snapshot: &Snapshot,
    manifests: &ManifestView,
    effective: &Manifest,
    ops: &Dag,
) -> OpView {
    let superseded = ops.closure(&effective.op_frontier);
    let order = topological(&snapshot.ops);
    let quarantined = quarantine_closure(snapshot, effective, &order);
    let mut pending = BTreeSet::new();
    let mut live = Vec::new();
    for id in order {
        if superseded.contains(&id) || quarantined.contains(&id) {
            continue;
        }
        let op = &snapshot.ops[&id];
        let waiting = is_directly_pending(op, snapshot, manifests, &superseded)
            || op.parent_ops.iter().any(|p| pending.contains(p));
        if waiting {
            pending.insert(id);
        } else {
            live.push(LiveOp { id, op: op.clone() });
        }
    }
    OpView {
        superseded,
        quarantined,
        pending,
        live,
    }
}

fn quarantine_closure(
    snapshot: &Snapshot,
    effective: &Manifest,
    order: &[ContentId],
) -> BTreeSet<ContentId> {
    let listed: BTreeSet<ContentId> = effective.quarantined_ops.iter().map(|q| q.op_id).collect();
    let mut closure = BTreeSet::new();
    for id in order {
        let op = &snapshot.ops[id];
        let tainted = listed.contains(id)
            || op
                .parent_ops
                .iter()
                .any(|p| listed.contains(p) || closure.contains(p));
        if tainted {
            closure.insert(*id);
        }
    }
    closure
}

fn is_directly_pending(
    op: &Op,
    snapshot: &Snapshot,
    manifests: &ManifestView,
    superseded: &BTreeSet<ContentId>,
) -> bool {
    let missing_file = op.files().any(|f| !snapshot.listing.is_available(f));
    let missing_base = op
        .base_manifests
        .iter()
        .any(|m| !manifests.visible.contains(m) && !manifests.superseded.contains(m));
    let missing_parent = op
        .parent_ops
        .iter()
        .any(|p| !snapshot.ops.contains_key(p) && !superseded.contains(p));
    missing_file || missing_base || missing_parent
}

/// Parents before children, lowest id first among the ready ones.
pub fn topological(ops: &BTreeMap<ContentId, std::sync::Arc<Op>>) -> Vec<ContentId> {
    let mut waiting: BTreeMap<ContentId, usize> = BTreeMap::new();
    let mut children: BTreeMap<ContentId, Vec<ContentId>> = BTreeMap::new();
    for (id, op) in ops {
        let known: BTreeSet<_> = op
            .parent_ops
            .iter()
            .filter(|p| ops.contains_key(p))
            .collect();
        waiting.insert(*id, known.len());
        for parent in known {
            children.entry(*parent).or_default().push(*id);
        }
    }
    let mut ready: BTreeSet<ContentId> = waiting
        .iter()
        .filter(|(_, count)| **count == 0)
        .map(|(id, _)| *id)
        .collect();
    let mut order = Vec::with_capacity(ops.len());
    while let Some(id) = ready.pop_first() {
        order.push(id);
        for child in children.get(&id).into_iter().flatten() {
            if let Some(count) = waiting.get_mut(child) {
                *count -= 1;
                if *count == 0 {
                    ready.insert(*child);
                }
            }
        }
    }
    order
}

#[cfg(test)]
mod tests;
