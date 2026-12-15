//! Reachability over every pack a view can see, and the closure check on live
//! ops (SPEC §2.8.B.2, §2.8.B.3).

use std::collections::{BTreeMap, BTreeSet, HashSet, VecDeque};

use crate::error::{Result, corrupt};
use crate::format::object::{ObjectType, Storage};
use crate::ids::{ContentId, Oid};
use crate::objects::links::tag_target;
use crate::objects::walk::walk;
use crate::repo::catalog::{ChunkCatalog, ObjectCatalog, Origin};
use crate::repo::objects::RemoteObjects;
use crate::state::eval::LiveOp;

/// Reached objects with their types and a file name where known.
pub(crate) type Reached = BTreeMap<Oid, (ObjectType, Option<Vec<u8>>)>;

pub(crate) struct Walker<'a> {
    pub objects: &'a RemoteObjects<'a>,
    pub chunks: &'a ChunkCatalog,
}

pub(crate) struct Outcome {
    pub reached: Reached,
    /// Whether every object, and every chunk of every chunked blob, exists.
    pub complete: bool,
    /// Whether any reached object (not counting chunks) came from quarantine.
    pub used_quarantine: bool,
}

pub(crate) struct IncrementalOps {
    pub good: Vec<LiveOp>,
    pub bad: BTreeSet<ContentId>,
    pub reached: Reached,
    pub used_quarantine: bool,
}

impl Walker<'_> {
    pub fn walk(
        &self,
        roots: impl IntoIterator<Item = Oid>,
        known: &HashSet<Oid>,
    ) -> Result<Outcome> {
        self.walk_until(roots, |o| Ok(known.contains(&o)))
    }

    pub fn walk_until(
        &self,
        roots: impl IntoIterator<Item = Oid>,
        stop: impl FnMut(Oid) -> Result<bool>,
    ) -> Result<Outcome> {
        let format = self.objects.repo.format();
        let result = walk(self.objects, format, roots, stop)?;
        let mut complete = result.missing.is_empty();
        let mut used_quarantine = false;
        for oid in result.reached.keys() {
            let (ok, quarantined) = self.check_object(*oid)?;
            complete = complete && ok;
            used_quarantine |= quarantined;
        }
        Ok(Outcome {
            reached: result.reached,
            complete,
            used_quarantine,
        })
    }

    fn check_object(&self, oid: Oid) -> Result<(bool, bool)> {
        let Some(found) = self.objects.locate(oid)? else {
            return Ok((false, false));
        };
        let quarantined = found.origin == Origin::Quarantine;
        if found.record.storage != Storage::CdcRecipe {
            return Ok((true, quarantined));
        }
        for chunk in self.objects.recipe(&found)?.chunks {
            if self.chunks.locate(self.objects.repo, chunk.id)?.is_none() {
                return Ok((false, quarantined));
            }
        }
        Ok((true, quarantined))
    }

    /// Splits live ops into those whose data is all present and those that, or
    /// whose ancestors, refer to something lost. `known` holds objects already
    /// walked to the end and found complete.
    pub fn check_ops(
        &self,
        base: impl IntoIterator<Item = Oid>,
        live: &[LiveOp],
        mut known: HashSet<Oid>,
    ) -> Result<(Vec<LiveOp>, BTreeSet<ContentId>)> {
        let settled = self.walk(base, &known)?;
        if !settled.complete {
            return corrupt(
                "objects of the current manifest are missing; run `packvcs verify` for details",
            );
        }
        known.extend(settled.reached.into_keys());
        let mut good = Vec::new();
        let mut bad = BTreeSet::new();
        for op in live {
            if op.op.parent_ops.iter().any(|p| bad.contains(p)) {
                bad.insert(op.id);
                continue;
            }
            let outcome = self.walk(op.op.new_tips(), &known)?;
            if outcome.complete {
                known.extend(outcome.reached.into_keys());
                good.push(op.clone());
            } else {
                bad.insert(op.id);
            }
        }
        Ok((good, bad))
    }

    /// Closure-checks `live` ops without walking into `active` packs, relying
    /// on the active-closure invariant (issue A5) that every object in an
    /// active pack already has its full object and chunk closure in active
    /// packs.
    pub fn check_ops_incremental(
        &self,
        live: &[LiveOp],
        active: &ObjectCatalog,
    ) -> Result<IncrementalOps> {
        let repo = self.objects.repo;
        let mut known = HashSet::new();
        let mut reached = Reached::new();
        let mut good = Vec::new();
        let mut bad = BTreeSet::new();
        let mut used_quarantine = false;
        for op in live {
            if op.op.parent_ops.iter().any(|p| bad.contains(p)) {
                bad.insert(op.id);
                continue;
            }
            let outcome = self.walk_until(op.op.new_tips(), |oid| {
                Ok(known.contains(&oid) || active.locate_active(repo, oid)?.is_some())
            })?;
            if outcome.complete {
                used_quarantine |= outcome.used_quarantine;
                for (oid, info) in outcome.reached {
                    known.insert(oid);
                    reached
                        .entry(oid)
                        .and_modify(|existing| {
                            if existing.1.is_none() {
                                existing.1 = info.1.clone();
                            }
                        })
                        .or_insert(info);
                }
                good.push(op.clone());
            } else {
                bad.insert(op.id);
            }
        }
        Ok(IncrementalOps {
            good,
            bad,
            reached,
            used_quarantine,
        })
    }

    /// Returns `true` if `old_oid` is reachable from `new_oid` through objects
    /// outside `active` (stopping at the active-pack frontier without reading
    /// old history). Does not peel `old_oid`, so replacing an annotated tag
    /// returns `false` and triggers a full walk to quarantine the old tag.
    pub fn advances_within_new(
        &self,
        active: &ObjectCatalog,
        old_oid: Oid,
        new_oid: Oid,
    ) -> Result<bool> {
        if old_oid == new_oid {
            return Ok(true);
        }
        let repo = self.objects.repo;
        let mut queue = VecDeque::from([new_oid]);
        let mut seen = HashSet::new();
        while let Some(cur) = queue.pop_front() {
            if cur == old_oid {
                return Ok(true);
            }
            if !seen.insert(cur) {
                continue;
            }
            if active.locate_active(repo, cur)?.is_some() {
                continue;
            }
            let Some(found) = self.objects.locate(cur)? else {
                return Ok(false);
            };
            match found.record.object_type {
                ObjectType::Commit => {
                    let Some(commit) = self.objects.commit(cur)? else {
                        return Ok(false);
                    };
                    queue.extend(commit.parents.iter().copied());
                }
                ObjectType::Tag => {
                    let (_, data) = self.objects.read_stored(&found)?;
                    queue.push_back(tag_target(&data, repo.format())?);
                }
                _ => {}
            }
        }
        Ok(false)
    }
}
