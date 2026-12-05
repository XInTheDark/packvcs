//! Two-pass orphan GC and expiry (SPEC §2.8.C). Pure bookkeeping on the next
//! manifest.

use std::collections::{BTreeMap, BTreeSet};

use crate::meta::layout::{SWEPT_DIRS, is_sweepable, op_path};
use crate::meta::{Manifest, OrphanCandidate, TombstoneKind};
use crate::state::eval::LiveOp;
use crate::state::snapshot::Listing;

fn older_than(now: u64, since: u64, grace: u64) -> bool {
    now.saturating_sub(since) >= grace
}

/// Removes everything whose grace has run out from `next` and returns the paths
/// to delete once `next` is committed. Quarantine files in `deferred` are kept:
/// an unfolded op still needs them (issue A3).
pub(super) fn drop_expired(
    next: &mut Manifest,
    now: u64,
    deferred: &BTreeSet<String>,
) -> BTreeSet<String> {
    let gc = next.policy.gc.clone();
    let dead = next
        .policy
        .retention
        .dead_data_seconds
        .max(gc.orphan_grace_seconds);
    let mut expired = BTreeSet::new();
    next.quarantine_packs.retain(|q| {
        let gone = older_than(now, q.quarantined_at, dead) && !deferred.contains(&q.file.path);
        if gone {
            expired.insert(q.file.path.clone());
        }
        !gone
    });
    next.quarantined_ops.retain(|q| {
        let gone = older_than(now, q.quarantined_at, dead);
        if gone {
            expired.extend(q.paths().filter(|p| !deferred.contains(p)));
        }
        !gone
    });
    let frontier: BTreeSet<String> = next.op_frontier.iter().map(|id| op_path(*id)).collect();
    next.tombstones.retain(|t| {
        let grace = match t.kind {
            TombstoneKind::File => gc.tombstone_grace_seconds,
            TombstoneKind::Manifest => gc.manifest_grace_seconds,
            TombstoneKind::Op => gc.op_grace_seconds,
        };
        let gone = older_than(now, t.tombstoned_at, grace) && !frontier.contains(&t.path);
        if gone {
            expired.insert(t.path.clone());
        }
        !gone
    });
    next.orphan_candidates.retain(|o| {
        let gone = older_than(now, o.first_seen_at, gc.orphan_grace_seconds);
        if gone {
            expired.insert(o.path.clone());
        }
        !gone
    });
    expired
}

/// `LiveSet(M_new)`: nothing in it may be deleted.
pub(super) fn live_set(next: &Manifest, unfolded: &[LiveOp]) -> BTreeSet<String> {
    let mut live = next.referenced_paths();
    for op in unfolded {
        live.insert(op_path(op.id));
        live.extend(op.op.files().map(|f| f.path.clone()));
    }
    live.extend(next.tombstones.iter().map(|t| t.path.clone()));
    live
}

/// Pass 1: remembers every unreferenced file and when it was first seen.
pub(super) fn mark_orphans(
    next: &mut Manifest,
    listing: &Listing,
    protected: &BTreeSet<String>,
    expired: &BTreeSet<String>,
    now: u64,
) {
    let known: BTreeMap<&str, u64> = next
        .orphan_candidates
        .iter()
        .map(|o| (o.path.as_str(), o.first_seen_at))
        .collect();
    let found: Vec<OrphanCandidate> = SWEPT_DIRS
        .iter()
        .flat_map(|dir| listing.paths_in(dir))
        .filter(|path| is_sweepable(path) && !protected.contains(*path) && !expired.contains(*path))
        .map(|path| OrphanCandidate {
            path: path.to_string(),
            first_seen_at: known.get(path).copied().unwrap_or(now),
        })
        .collect();
    next.orphan_candidates = found;
}

#[cfg(test)]
mod tests;
