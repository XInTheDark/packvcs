//! Deterministic resolution of live ops over a manifest (SPEC §2.5).
//!
//! One deviation, recorded as issue A1: a conflict raised anywhere in an op's
//! causal past stays until an op explicitly resolves it. Otherwise a push made
//! on top of a conflict would silently discard both diverged commits.

mod align;
mod refs;
mod set;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::rc::Rc;
use std::sync::Arc;

use self::align::Verdict;
use self::refs::Entry;
pub use self::set::OpSet;
use crate::error::Result;
use crate::ids::{ContentId, Oid};
use crate::meta::policy::Policy;
use crate::meta::{Conflict, Op};
use crate::state::ancestry::Ancestry;

/// Refs and settings at one point.
#[derive(Clone, Debug, PartialEq)]
pub struct RefState {
    pub refs: BTreeMap<String, Oid>,
    pub conflicts: BTreeMap<String, Conflict>,
    pub head: String,
    pub policy: Policy,
}

#[derive(Clone, Debug)]
pub struct LiveOp {
    pub id: ContentId,
    pub op: Arc<Op>,
}

#[derive(Clone, Debug)]
pub struct Resolution {
    pub state: RefState,
    /// Conflict refs removed by an op in this evaluation.
    pub resolved: BTreeSet<String>,
    /// Atomic ops rejected as a whole.
    pub rejected: BTreeSet<ContentId>,
    pub warnings: Vec<String>,
}

#[derive(Debug)]
struct SetOutcome {
    state: RefState,
    /// Conflicts raised by leaf resolution here or in any causal subset.
    raised: BTreeMap<String, Conflict>,
    conflicted: OpSet,
    resolved: BTreeSet<String>,
}

struct Evaluator<'a> {
    base: &'a RefState,
    ancestry: &'a dyn Ancestry,
    ids: Vec<ContentId>,
    ops: Vec<Arc<Op>>,
    ancestors: Vec<OpSet>,
    rejected: OpSet,
    verdicts: Vec<Rc<Verdict>>,
    before: Vec<Rc<SetOutcome>>,
    memo: HashMap<OpSet, Rc<SetOutcome>>,
}

/// Evaluates `ops`, which must list every op after its live parents.
pub fn resolve(base: &RefState, ops: &[LiveOp], ancestry: &dyn Ancestry) -> Result<Resolution> {
    let mut evaluator = Evaluator::new(base, ops, ancestry);
    // Each round rejects at least one more op, so this ends.
    loop {
        let outcome = evaluator.run()?;
        let newly: Vec<usize> = outcome
            .conflicted
            .iter()
            .filter(|i| evaluator.ops[*i].atomic_group && !evaluator.rejected.contains(*i))
            .collect();
        if newly.is_empty() {
            return Ok(evaluator.report(&outcome));
        }
        newly.into_iter().for_each(|i| evaluator.rejected.insert(i));
    }
}

fn causal_pasts(ops: &[LiveOp]) -> Vec<OpSet> {
    let positions: HashMap<ContentId, usize> =
        ops.iter().enumerate().map(|(i, o)| (o.id, i)).collect();
    let mut pasts: Vec<OpSet> = Vec::with_capacity(ops.len());
    for (index, live) in ops.iter().enumerate() {
        let mut past = OpSet::empty(ops.len());
        for parent in &live.op.parent_ops {
            // Parents that are not live are already folded into the base.
            if let Some(&at) = positions.get(parent).filter(|&&at| at < index) {
                past.insert(at);
                past.union_with(&pasts[at]);
            }
        }
        pasts.push(past);
    }
    pasts
}

impl<'a> Evaluator<'a> {
    fn new(base: &'a RefState, ops: &[LiveOp], ancestry: &'a dyn Ancestry) -> Self {
        Evaluator {
            base,
            ancestry,
            ids: ops.iter().map(|o| o.id).collect(),
            ops: ops.iter().map(|o| o.op.clone()).collect(),
            ancestors: causal_pasts(ops),
            rejected: OpSet::empty(ops.len()),
            verdicts: Vec::new(),
            before: Vec::new(),
            memo: HashMap::new(),
        }
    }

    /// One round with the current rejections.
    fn run(&mut self) -> Result<Rc<SetOutcome>> {
        self.verdicts.clear();
        self.before.clear();
        self.memo.clear();
        for index in 0..self.ops.len() {
            let past = self.ancestors[index].clone();
            let before = self.evaluate(&past)?;
            let op = &self.ops[index];
            let verdict = if self.rejected.contains(index) {
                align::diverted_entirely(op)
            } else {
                align::judge(op, &before.state, self.ancestry)?
            };
            self.before.push(before);
            self.verdicts.push(Rc::new(verdict));
        }
        self.evaluate(&OpSet::full(self.ops.len()))
    }

    /// The state after the ops of `set`, which is closed under causal pasts.
    fn evaluate(&mut self, set: &OpSet) -> Result<Rc<SetOutcome>> {
        if let Some(known) = self.memo.get(set) {
            return Ok(known.clone());
        }
        let members: Vec<usize> = set.iter().collect();
        let mut outcome = self.inherit(&members);
        let verdicts: Vec<(usize, Rc<Verdict>)> = members
            .iter()
            .map(|&i| (i, self.verdicts[i].clone()))
            .collect();
        self.apply_refs(&verdicts, &mut outcome)?;
        self.apply_settings(&verdicts, &mut outcome)?;
        self.apply_conflicts(&verdicts, &mut outcome)?;
        let outcome = Rc::new(outcome);
        self.memo.insert(set.clone(), outcome.clone());
        Ok(outcome)
    }

    fn inherit(&self, members: &[usize]) -> SetOutcome {
        let mut outcome = SetOutcome {
            state: self.base.clone(),
            raised: BTreeMap::new(),
            conflicted: OpSet::empty(self.ops.len()),
            resolved: BTreeSet::new(),
        };
        for &index in members {
            let past = &self.before[index];
            outcome.raised.extend(past.raised.clone());
            outcome.conflicted.union_with(&past.conflicted);
        }
        outcome
    }

    fn common_past(&mut self, leaves: &[usize]) -> Result<Rc<SetOutcome>> {
        let mut common = self.ancestors[leaves[0]].clone();
        for &leaf in &leaves[1..] {
            common.intersect_with(&self.ancestors[leaf]);
        }
        self.evaluate(&common)
    }

    fn apply_refs(
        &mut self,
        verdicts: &[(usize, Rc<Verdict>)],
        outcome: &mut SetOutcome,
    ) -> Result<()> {
        for (name, entries) in by_ref(verdicts, |v| &v.aligned) {
            let decision = self.decide_ref(name, &entries)?;
            match decision.value {
                Some(oid) => outcome.state.refs.insert(name.to_string(), oid),
                None => outcome.state.refs.remove(name),
            };
            outcome.raised.extend(decision.raised);
            decision
                .conflicted
                .into_iter()
                .for_each(|i| outcome.conflicted.insert(i));
        }
        Ok(())
    }

    fn apply_settings(
        &mut self,
        verdicts: &[(usize, Rc<Verdict>)],
        outcome: &mut SetOutcome,
    ) -> Result<()> {
        let heads = collect(verdicts, |v| v.head.clone());
        if let Some(head) = self.decide_setting(&heads, outcome, |s| s.head.clone())? {
            outcome.state.head = head;
        }
        let policies = collect(verdicts, |v| v.policy.clone());
        if let Some(policy) = self.decide_setting(&policies, outcome, |s| s.policy.clone())? {
            outcome.state.policy = policy;
        }
        Ok(())
    }

    /// Concurrent differing settings keep the common value and mark the ops.
    fn decide_setting<T: Clone + PartialEq>(
        &mut self,
        entries: &[(usize, T)],
        outcome: &mut SetOutcome,
        read: impl Fn(&RefState) -> T,
    ) -> Result<Option<T>> {
        let indices: Vec<usize> = entries.iter().map(|(i, _)| *i).collect();
        let leaves = self.causal_leaves(&indices);
        let mut values = entries.iter().filter(|(i, _)| leaves.contains(i));
        let Some((_, first)) = values.next() else {
            return Ok(None);
        };
        if values.all(|(_, v)| v == first) {
            return Ok(Some(first.clone()));
        }
        let common = self.common_past(&leaves)?;
        leaves.iter().for_each(|&i| outcome.conflicted.insert(i));
        Ok(Some(read(&common.state)))
    }

    fn apply_conflicts(
        &self,
        verdicts: &[(usize, Rc<Verdict>)],
        outcome: &mut SetOutcome,
    ) -> Result<()> {
        let mut conflicts = self.base.conflicts.clone();
        conflicts.extend(outcome.raised.clone());
        for (name, entries) in by_ref(verdicts, |v| &v.diverted) {
            let current = outcome.state.refs.get(name).copied();
            self.preserve_diverted(name, &entries, current, &mut conflicts)?;
        }
        for (_, verdict) in verdicts {
            outcome.resolved.extend(verdict.resolved.iter().cloned());
        }
        conflicts.retain(|name, _| !outcome.resolved.contains(name));
        outcome.state.conflicts = conflicts;
        Ok(())
    }

    fn report(&self, outcome: &SetOutcome) -> Resolution {
        let mut warnings = Vec::new();
        for (index, verdict) in self.verdicts.iter().enumerate() {
            let op = self.ids[index].short();
            for change in verdict.diverted.iter().filter(|c| c.new.is_none()) {
                warnings.push(format!(
                    "delete of {} by op {op} was not applied because the ref had moved",
                    change.name
                ));
            }
            let settings = &self.ops[index];
            let changes_settings =
                settings.head_symref_update.is_some() || settings.policy_update.is_some();
            if changes_settings && outcome.conflicted.contains(index) {
                warnings.push(format!("op {op} made a concurrent HEAD or policy change"));
            }
        }
        Resolution {
            state: outcome.state.clone(),
            resolved: outcome.resolved.clone(),
            rejected: self.rejected.iter().map(|i| self.ids[i]).collect(),
            warnings,
        }
    }
}

/// Groups one kind of ref change by ref name.
fn by_ref<'v>(
    verdicts: &'v [(usize, Rc<Verdict>)],
    select: impl Fn(&'v Verdict) -> &'v Vec<align::RefChange>,
) -> BTreeMap<&'v str, Vec<Entry<'v>>> {
    let mut grouped: BTreeMap<&str, Vec<Entry<'v>>> = BTreeMap::new();
    for (index, verdict) in verdicts {
        for change in select(verdict) {
            grouped
                .entry(change.name.as_str())
                .or_default()
                .push((*index, change));
        }
    }
    grouped
}

fn collect<T>(
    verdicts: &[(usize, Rc<Verdict>)],
    select: impl Fn(&Verdict) -> Option<T>,
) -> Vec<(usize, T)> {
    verdicts
        .iter()
        .filter_map(|(i, v)| select(v).map(|value| (*i, value)))
        .collect()
}

#[cfg(test)]
mod tests;
