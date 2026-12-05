//! The causal lease check: how one op fares against the state it should have
//! seen (SPEC §2.5.1).

use super::RefState;
use crate::error::Result;
use crate::ids::Oid;
use crate::meta::policy::Policy;
use crate::meta::{Op, RefUpdate, UpdateKind};
use crate::state::ancestry::Ancestry;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fit {
    Aligned,
    /// Already true; nothing to apply and nothing to preserve.
    Satisfied,
    Stale,
}

#[derive(Clone, Debug)]
pub(super) struct RefChange {
    pub name: String,
    pub new: Option<Oid>,
    pub kind: UpdateKind,
}

/// The effect one op has. It depends only on the op and its causal past.
#[derive(Clone, Debug, Default)]
pub(super) struct Verdict {
    pub aligned: Vec<RefChange>,
    pub diverted: Vec<RefChange>,
    pub resolved: Vec<String>,
    pub head: Option<String>,
    pub policy: Option<Policy>,
}

fn change(update: &RefUpdate) -> RefChange {
    RefChange {
        name: update.name.clone(),
        new: update.new_oid,
        kind: update.kind,
    }
}

/// The verdict of an op whose atomic group failed: every value is preserved
/// aside and nothing else happens.
pub(super) fn diverted_entirely(op: &Op) -> Verdict {
    Verdict {
        diverted: op.updates.iter().map(change).collect(),
        ..Verdict::default()
    }
}

pub(super) fn judge(op: &Op, before: &RefState, ancestry: &dyn Ancestry) -> Result<Verdict> {
    let mut verdict = Verdict::default();
    let mut stale = false;
    for update in &op.updates {
        match fit_update(update, before, ancestry)? {
            Fit::Aligned => verdict.aligned.push(change(update)),
            Fit::Satisfied => {}
            Fit::Stale => {
                stale = true;
                verdict.diverted.push(change(update));
            }
        }
    }
    for resolution in &op.conflict_resolutions {
        let present = before.conflicts.get(&resolution.name);
        if present.is_some_and(|c| c.oid == resolution.oid) {
            verdict.resolved.push(resolution.name.clone());
        } else {
            stale = true;
        }
    }
    stale |= judge_settings(op, before, &mut verdict)?;
    if op.atomic_group && stale {
        return Ok(diverted_entirely(op));
    }
    Ok(verdict)
}

/// Fills in head and policy; returns whether either was stale.
fn judge_settings(op: &Op, before: &RefState, verdict: &mut Verdict) -> Result<bool> {
    let mut stale = false;
    if let Some(head) = &op.head_symref_update {
        if head.old_target == before.head {
            verdict.head = Some(head.new_target.clone());
        } else {
            stale |= head.new_target != before.head;
        }
    }
    if let Some(update) = &op.policy_update {
        if update.old_policy_hash == before.policy.hash()? {
            verdict.policy = Some(update.policy.clone());
        } else {
            stale |= update.policy != before.policy;
        }
    }
    Ok(stale)
}

fn fit_update(update: &RefUpdate, before: &RefState, ancestry: &dyn Ancestry) -> Result<Fit> {
    let current = before.refs.get(&update.name).copied();
    if update.new_oid == current {
        return Ok(Fit::Satisfied);
    }
    let leased = update.kind != UpdateKind::Cas || update.lease_oid == current;
    if update.old_oid == current && leased {
        return Ok(Fit::Aligned);
    }
    // A stale fast-forward still applies if it is strictly ahead of what is
    // there now, whatever order the two were compacted in.
    let forward = matches!(update.kind, UpdateKind::FastForward | UpdateKind::Create);
    let (true, Some(base), Some(new)) = (forward, current, update.new_oid) else {
        return Ok(Fit::Stale);
    };
    if ancestry.is_ancestor(new, base)? {
        Ok(Fit::Satisfied)
    } else if ancestry.is_ancestor(base, new)? {
        Ok(Fit::Aligned)
    } else {
        Ok(Fit::Stale)
    }
}
