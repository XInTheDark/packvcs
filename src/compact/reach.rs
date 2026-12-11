//! Reachability over every pack a view can see, and the closure check on live
//! ops (SPEC §2.8.B.2, §2.8.B.3).

use std::collections::{BTreeMap, BTreeSet, HashSet};

use crate::error::{Result, corrupt};
use crate::format::object::{ObjectType, Storage};
use crate::ids::{ContentId, Oid};
use crate::objects::walk::walk;
use crate::repo::catalog::ChunkCatalog;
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
}

impl Walker<'_> {
    pub fn walk(
        &self,
        roots: impl IntoIterator<Item = Oid>,
        known: &HashSet<Oid>,
    ) -> Result<Outcome> {
        let format = self.objects.repo.format();
        let result = walk(self.objects, format, roots, |o| Ok(known.contains(&o)))?;
        let mut complete = result.missing.is_empty();
        for oid in result.reached.keys() {
            complete = complete && self.has_chunks(*oid)?;
        }
        Ok(Outcome {
            reached: result.reached,
            complete,
        })
    }

    fn has_chunks(&self, oid: Oid) -> Result<bool> {
        let Some(found) = self.objects.locate(oid)? else {
            return Ok(false);
        };
        if found.record.storage != Storage::CdcRecipe {
            return Ok(true);
        }
        for chunk in self.objects.recipe(&found)?.chunks {
            if self.chunks.locate(self.objects.repo, chunk.id)?.is_none() {
                return Ok(false);
            }
        }
        Ok(true)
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
}
