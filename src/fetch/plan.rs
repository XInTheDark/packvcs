//! Deciding which packs, quarantined objects and chunked blobs a fetch needs.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};

use crate::error::Result;
use crate::format::object::Storage;
use crate::format::pvk::ObjectRecord;
use crate::gitcli::{BatchReader, Git};
use crate::ids::Oid;
use crate::meta::FileRef;
use crate::objects::walk::walk;
use crate::repo::catalog::{Found, Origin};
use crate::repo::objects::RemoteObjects;
use crate::repo::{RepoView, Repository};

#[derive(Default)]
pub(super) struct Plan {
    /// Packs ingested whole.
    pub packs: Vec<FileRef>,
    /// Single objects taken from quarantine packs.
    pub extras: Vec<Found<ObjectRecord>>,
    /// Chunked blobs to reassemble.
    pub blobs: Vec<Found<ObjectRecord>>,
}

pub(super) struct Planner<'a> {
    pub repo: &'a Repository,
    pub view: &'a RepoView,
    pub objects: &'a RemoteObjects<'a>,
    pub local: &'a Git,
    pub strict: bool,
}

#[derive(Default)]
struct Needs {
    packs: BTreeMap<String, FileRef>,
    extras: BTreeMap<Oid, Found<ObjectRecord>>,
    blobs: BTreeMap<Oid, Found<ObjectRecord>>,
}

impl Needs {
    fn take(&mut self, found: Found<ObjectRecord>) {
        if found.origin != Origin::Quarantine {
            self.packs.insert(found.pack.path.clone(), found.pack);
        } else if found.record.storage == Storage::CdcRecipe {
            self.blobs.insert(found.record.oid, found);
        } else {
            self.extras.insert(found.record.oid, found);
        }
    }
}

impl Planner<'_> {
    pub fn plan(&self, wants: &[Oid]) -> Result<Plan> {
        let presence = RefCell::new(self.local.presence()?);
        let mut needs = Needs::default();
        if self.local.has_refs()? {
            self.incremental(wants, &presence, &mut needs)?;
        } else {
            self.everything(wants, &mut needs)?;
        }
        self.add_recipes(&presence, &mut needs)?;
        Ok(Plan {
            packs: needs.packs.into_values().collect(),
            extras: needs.extras.into_values().collect(),
            blobs: needs.blobs.into_values().collect(),
        })
    }

    /// Walks from the wanted objects, stopping at whatever is already local.
    fn incremental(
        &self,
        wants: &[Oid],
        presence: &RefCell<BatchReader>,
        needs: &mut Needs,
    ) -> Result<()> {
        self.collect(
            wants.to_vec(),
            |oid| Ok(presence.borrow_mut().info(oid)?.is_some()),
            needs,
        )?;
        if !self.strict {
            return Ok(());
        }
        // `index-pack --strict` also checks objects nothing points at, so what
        // the selected push packs refer to must come along too.
        let mut extra_roots = Vec::new();
        for op in &self.view.ops.live {
            if op
                .op
                .packs
                .iter()
                .any(|p| needs.packs.contains_key(&p.path))
            {
                extra_roots.extend(op.op.new_tips());
            }
        }
        self.collect(
            extra_roots,
            |oid| Ok(presence.borrow_mut().info(oid)?.is_some()),
            needs,
        )
    }

    /// An empty repository takes every current pack.
    fn everything(&self, wants: &[Oid], needs: &mut Needs) -> Result<()> {
        let live = self.view.ops.live.iter().flat_map(|o| &o.op.packs);
        for pack in self.view.effective.active_packs.iter().chain(live) {
            needs.packs.insert(pack.path.clone(), pack.clone());
        }
        let quarantine = !self.objects.catalog.sources.quarantine.is_empty();
        if !quarantine || self.view.ops.live.is_empty() {
            return Ok(());
        }
        // A pending push may lean on data that has since been quarantined.
        let base = &self.view.effective;
        let compacted = self.objects.commit_closure(
            base.refs
                .values()
                .copied()
                .chain(base.conflicts.values().map(|c| c.oid)),
        )?;
        let mut roots: Vec<Oid> = wants.to_vec();
        roots.extend(self.view.ops.live.iter().flat_map(|o| o.op.new_tips()));
        let mut found = Needs::default();
        self.collect(roots, |oid| Ok(compacted.contains(&oid)), &mut found)?;
        needs.extras.append(&mut found.extras);
        needs.blobs.append(&mut found.blobs);
        Ok(())
    }

    fn collect(
        &self,
        roots: Vec<Oid>,
        stop: impl FnMut(Oid) -> Result<bool>,
        needs: &mut Needs,
    ) -> Result<()> {
        let result = walk(self.objects, self.repo.format(), roots, stop)?;
        if let Some(oid) = result.missing.first() {
            self.repo
                .env
                .warn(format!("object {oid} is in no remote pack"));
        }
        for oid in result.reached.keys() {
            if let Some(found) = self.objects.locate(*oid)? {
                needs.take(found);
            }
        }
        Ok(())
    }

    /// Every chunked blob of a selected pack that is not already local.
    fn add_recipes(&self, presence: &RefCell<BatchReader>, needs: &mut Needs) -> Result<()> {
        let listing = Some(self.objects.catalog.sources.listing.as_ref());
        let mut wanted: BTreeSet<Oid> = BTreeSet::new();
        for pack in needs.packs.values() {
            for record in self.repo.pack_index(pack, listing)?.iter() {
                if record.storage != Storage::CdcRecipe || !wanted.insert(record.oid) {
                    continue;
                }
                if presence.borrow_mut().info(record.oid)?.is_none() {
                    needs.blobs.entry(record.oid).or_insert_with(|| Found {
                        pack: pack.clone(),
                        record: *record,
                        origin: Origin::Active,
                    });
                }
            }
        }
        Ok(())
    }
}
