//! Three-way merge of refs and settings across concurrent manifests.

use std::collections::{BTreeMap, BTreeSet};

use super::Tip;
use crate::error::Result;
use crate::ids::Oid;
use crate::meta::refname::{ConflictOwner, conflict_ref};
use crate::meta::{Conflict, Manifest};
use crate::state::ancestry::{Ancestry, antichain};

/// Fills the merged manifest's refs, head, policy and conflicts. `ancestors` is
/// the maximal common ancestors, or `None` if any of them has been swept.
pub fn merge_values(
    merged: &mut Manifest,
    tips: &[Tip<'_>],
    ancestors: Option<&[&Manifest]>,
    ancestry: &dyn Ancestry,
) -> Result<Vec<String>> {
    let ancestors = ancestors.filter(|a| !a.is_empty());
    let mut warnings = Vec::new();
    let mut raised = BTreeMap::new();
    let names: BTreeSet<&String> = tips.iter().flat_map(|t| t.manifest.refs.keys()).collect();
    let mut refs = BTreeMap::new();
    for name in names {
        let merger = RefMerger {
            name,
            tips,
            base: ancestors.and_then(|a| agreed(a, |m| m.refs.get(name).copied())),
            ancestry,
        };
        if let Some(oid) = merger.merge(&mut raised)? {
            refs.insert(name.clone(), oid);
        }
    }
    merged.refs = refs;
    merged.head_symref = setting(tips, ancestors, "HEAD", &mut warnings, |m| {
        m.head_symref.clone()
    });
    merged.policy = setting(tips, ancestors, "policy", &mut warnings, |m| {
        m.policy.clone()
    });
    merged.conflicts = combine_conflicts(tips, &merged.resolved_conflicts, raised);
    Ok(warnings)
}

/// The value all common ancestors share, if they do.
fn agreed<T: PartialEq>(ancestors: &[&Manifest], read: impl Fn(&Manifest) -> T) -> Option<T> {
    let mut values = ancestors.iter().map(|m| read(m));
    let first = values.next()?;
    values.all(|v| v == first).then_some(first)
}

struct RefMerger<'a> {
    name: &'a str,
    /// Ordered by `(seq, id)`.
    tips: &'a [Tip<'a>],
    /// `None` when there is no agreed common value.
    base: Option<Option<Oid>>,
    ancestry: &'a dyn Ancestry,
}

impl RefMerger<'_> {
    fn value(&self, tip: &Tip<'_>) -> Option<Oid> {
        tip.manifest.refs.get(self.name).copied()
    }

    fn merge(&self, raised: &mut BTreeMap<String, Conflict>) -> Result<Option<Oid>> {
        let highest = self.value(&self.tips[self.tips.len() - 1]);
        if self.tips.iter().all(|t| self.value(t) == highest) {
            return Ok(highest);
        }
        match self.base {
            Some(base) => self.three_way(base, raised),
            None => self.ranked(highest, raised),
        }
    }

    fn three_way(
        &self,
        base: Option<Oid>,
        raised: &mut BTreeMap<String, Conflict>,
    ) -> Result<Option<Oid>> {
        let changed: Vec<(&Tip<'_>, Option<Oid>)> = self
            .tips
            .iter()
            .map(|t| (t, self.value(t)))
            .filter(|(_, v)| *v != base)
            .collect();
        let Some(&(_, first)) = changed.first() else {
            return Ok(base);
        };
        if changed.iter().all(|(_, v)| *v == first) {
            return Ok(first);
        }
        let mut preserved: BTreeSet<Oid> = changed.iter().filter_map(|(_, v)| *v).collect();
        if self.all_forward(base, &changed)? {
            let heads = antichain(preserved.iter().copied(), self.ancestry)?;
            if let [only] = heads[..] {
                return Ok(Some(only));
            }
            preserved = heads.into_iter().collect();
        }
        for (tip, value) in changed {
            if let Some(oid) = value.filter(|v| preserved.contains(v)) {
                self.preserve(tip, oid, raised);
            }
        }
        Ok(base)
    }

    fn all_forward(&self, base: Option<Oid>, changed: &[(&Tip<'_>, Option<Oid>)]) -> Result<bool> {
        for (_, value) in changed {
            let Some(oid) = value else {
                return Ok(false);
            };
            if let Some(base) = base
                && !self.ancestry.is_ancestor(base, *oid)?
            {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Without a usable common ancestor the highest-ranked tip stays canonical.
    fn ranked(
        &self,
        highest: Option<Oid>,
        raised: &mut BTreeMap<String, Conflict>,
    ) -> Result<Option<Oid>> {
        for tip in self.tips {
            let Some(oid) = self.value(tip).filter(|v| Some(*v) != highest) else {
                continue;
            };
            let contained = match highest {
                Some(winner) => self.ancestry.is_ancestor(oid, winner)?,
                None => false,
            };
            if !contained {
                self.preserve(tip, oid, raised);
            }
        }
        Ok(highest)
    }

    fn preserve(&self, tip: &Tip<'_>, oid: Oid, raised: &mut BTreeMap<String, Conflict>) {
        let known = self
            .tips
            .iter()
            .flat_map(|t| t.manifest.conflicts.values())
            .any(|c| c.target == self.name && c.oid == oid);
        if !known {
            let conflict = Conflict {
                target: self.name.to_string(),
                oid,
            };
            raised.insert(
                conflict_ref(self.name, ConflictOwner::Manifest(tip.id)),
                conflict,
            );
        }
    }
}

fn setting<T: Clone + PartialEq>(
    tips: &[Tip<'_>],
    ancestors: Option<&[&Manifest]>,
    what: &str,
    warnings: &mut Vec<String>,
    read: impl Fn(&Manifest) -> T,
) -> T {
    let highest = read(tips[tips.len() - 1].manifest);
    if tips.iter().all(|t| read(t.manifest) == highest) {
        return highest;
    }
    if let Some(base) = ancestors.and_then(|a| agreed(a, &read)) {
        let mut changed = tips.iter().map(|t| read(t.manifest)).filter(|v| *v != base);
        if let Some(first) = changed.next()
            && changed.all(|v| v == first)
        {
            return first;
        }
    }
    warnings.push(format!(
        "concurrent manifests disagree about the {what}; using the highest-ranked one"
    ));
    highest
}

fn combine_conflicts(
    tips: &[Tip<'_>],
    resolved: &BTreeMap<String, u64>,
    raised: BTreeMap<String, Conflict>,
) -> BTreeMap<String, Conflict> {
    let mut conflicts: BTreeMap<String, Conflict> = tips
        .iter()
        .flat_map(|t| t.manifest.conflicts.clone())
        .collect();
    conflicts.extend(raised);
    conflicts.retain(|name, _| !resolved.contains_key(name));
    conflicts
}
