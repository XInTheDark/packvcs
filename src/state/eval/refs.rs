//! Resolving concurrent aligned updates and naming what diverged (SPEC §2.5.2).

use std::collections::{BTreeMap, BTreeSet};

use super::align::RefChange;
use super::{Evaluator, OpSet, RefState};
use crate::error::Result;
use crate::ids::{ContentId, Oid};
use crate::meta::refname::{ConflictOwner, conflict_ref};
use crate::meta::{Conflict, UpdateKind};
use crate::state::ancestry::antichain;

/// One op's change to the ref under consideration.
pub(super) type Entry<'v> = (usize, &'v RefChange);

pub(super) struct RefDecision {
    pub value: Option<Oid>,
    pub raised: BTreeMap<String, Conflict>,
    pub conflicted: Vec<usize>,
}

impl Evaluator<'_> {
    /// The members of `indices` that no other member causally follows. Linear
    /// in their number: pushes nobody compacts can pile up.
    pub(super) fn causal_leaves(&self, indices: &[usize]) -> Vec<usize> {
        let mut followed = OpSet::empty(self.ops.len());
        for &index in indices {
            followed.union_with(&self.ancestors[index]);
        }
        indices
            .iter()
            .copied()
            .filter(|i| !followed.contains(*i))
            .collect()
    }

    pub(super) fn decide_ref(&mut self, name: &str, entries: &[Entry<'_>]) -> Result<RefDecision> {
        let indices: Vec<usize> = entries.iter().map(|(i, _)| *i).collect();
        let leaves = self.causal_leaves(&indices);
        let changes: Vec<Entry<'_>> = entries
            .iter()
            .filter(|(i, _)| leaves.contains(i))
            .copied()
            .collect();
        let first = changes.first().and_then(|(_, c)| c.new);
        if changes.iter().all(|(_, c)| c.new == first) {
            return Ok(RefDecision {
                value: first,
                raised: BTreeMap::new(),
                conflicted: Vec::new(),
            });
        }
        let common = self.common_past(&leaves)?;
        self.merge_leaves(name, common.state.refs.get(name).copied(), &changes)
    }

    fn merge_leaves(
        &self,
        name: &str,
        base: Option<Oid>,
        leaves: &[Entry<'_>],
    ) -> Result<RefDecision> {
        let mut forward = Vec::new();
        let mut rewrites = BTreeSet::new();
        let mut deletes = false;
        for (_, change) in leaves {
            match change.new {
                None => deletes = true,
                Some(new) if self.is_forward(change.kind, base, new)? => forward.push(new),
                Some(new) => {
                    rewrites.insert(new);
                }
            }
        }
        let tips = antichain(forward, self.ancestry)?;
        if !deletes && rewrites.is_empty() && tips.len() == 1 {
            return Ok(RefDecision {
                value: tips.first().copied(),
                raised: BTreeMap::new(),
                conflicted: Vec::new(),
            });
        }
        rewrites.extend(tips);
        let mut raised = BTreeMap::new();
        for (index, change) in leaves {
            if let Some(new) = change
                .new
                .filter(|n| rewrites.contains(n) && Some(*n) != base)
            {
                self.preserve(name, new, self.ids[*index], &mut raised);
            }
        }
        Ok(RefDecision {
            value: base,
            raised,
            conflicted: leaves.iter().map(|(i, _)| *i).collect(),
        })
    }

    fn is_forward(&self, kind: UpdateKind, base: Option<Oid>, new: Oid) -> Result<bool> {
        if !matches!(
            kind,
            UpdateKind::FastForward | UpdateKind::Create | UpdateKind::Cas
        ) {
            return Ok(false);
        }
        match base {
            None => Ok(true),
            Some(base) => self.ancestry.is_ancestor(base, new),
        }
    }

    /// Names a conflict after the op that made it, so a later op can never
    /// rename it. A value the base manifest already preserves is not repeated.
    fn preserve(
        &self,
        target: &str,
        oid: Oid,
        op: ContentId,
        into: &mut BTreeMap<String, Conflict>,
    ) {
        if already_preserved(self.base, target, oid) {
            return;
        }
        let conflict = Conflict {
            target: target.to_string(),
            oid,
        };
        into.insert(conflict_ref(target, ConflictOwner::Op(op)), conflict);
    }

    /// Conflicts for stale updates to one ref. An older diverted value is left
    /// out only when a causally later one already contains it.
    pub(super) fn preserve_diverted(
        &self,
        name: &str,
        entries: &[Entry<'_>],
        current: Option<Oid>,
        into: &mut BTreeMap<String, Conflict>,
    ) -> Result<()> {
        for (index, change) in entries {
            let Some(oid) = change.new.filter(|n| Some(*n) != current) else {
                continue;
            };
            if !self.is_covered(*index, oid, entries)? {
                self.preserve(name, oid, self.ids[*index], into);
            }
        }
        Ok(())
    }

    fn is_covered(&self, index: usize, oid: Oid, entries: &[Entry<'_>]) -> Result<bool> {
        for (later, change) in entries {
            if let Some(newer) = change.new
                && self.ancestors[*later].contains(index)
                && self.ancestry.is_ancestor(oid, newer)?
            {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

fn already_preserved(base: &RefState, target: &str, oid: Oid) -> bool {
    base.conflicts
        .values()
        .any(|c| c.target == target && c.oid == oid)
}
