//! Deciding what a fetch installs. A complete clone takes the current packs as
//! they are; everything else takes exactly the objects it lacks.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};

use super::FetchRequest;
use super::select::{Root, Selector};
use super::shallow::{self, Cut, Deepen};
use crate::error::{Error, Result};
use crate::format::object::Storage;
use crate::format::pvk::ObjectRecord;
use crate::gitcli::{BatchReader, Git};
use crate::ids::Oid;
use crate::meta::FileRef;
use crate::objects::walk::{ObjectProvider, walk};
use crate::repo::catalog::{Found, Origin};
use crate::repo::objects::RemoteObjects;
use crate::repo::{RepoView, Repository};

#[derive(Default)]
pub(super) struct Plan {
    /// Packs ingested whole.
    pub packs: Vec<FileRef>,
    /// Objects taken one at a time, chunked blobs among them.
    pub objects: Vec<Found<ObjectRecord>>,
    /// The shallow boundaries afterwards, if the fetch moves them.
    pub shallow: Option<BTreeSet<Oid>>,
}

pub(super) struct Planner<'a> {
    pub repo: &'a Repository,
    pub view: &'a RepoView,
    pub objects: &'a RemoteObjects<'a>,
    pub local: &'a Git,
    pub presence: &'a RefCell<BatchReader>,
    pub request: &'a FetchRequest,
}

impl Planner<'_> {
    pub fn plan(&self) -> Result<Plan> {
        let held = shallow::read(self.local)?;
        let request = self.request;
        let complete = held.is_empty()
            && request.deepen.is_none()
            && request.filter.is_none()
            && !self.local.has_refs()?;
        if complete {
            self.everything()
        } else {
            self.selected(&held)
        }
    }

    /// An empty repository takes every current pack.
    fn everything(&self) -> Result<Plan> {
        let mut packs: BTreeMap<String, FileRef> = BTreeMap::new();
        let live = self.view.ops.live.iter().flat_map(|o| &o.op.packs);
        for pack in self.view.effective.active_packs.iter().chain(live) {
            packs.insert(pack.path.clone(), pack.clone());
        }
        // All of them are wanted whole, so their indexes need no ranged reads.
        // Chunked files will be looked up in the chunk index.
        let chunk_layers = &self.view.effective.chunk_index_layers;
        let listing = Some(self.view.listing.as_ref());
        self.repo
            .download_all(packs.values().chain(chunk_layers), listing)?;
        let mut objects: BTreeMap<Oid, Found<ObjectRecord>> = BTreeMap::new();
        self.add_recipes(packs.values(), &mut objects)?;
        self.add_quarantined(&mut objects)?;
        Ok(Plan {
            packs: packs.into_values().collect(),
            objects: objects.into_values().collect(),
            shallow: None,
        })
    }

    /// Every chunked blob of a selected pack.
    fn add_recipes<'p>(
        &self,
        packs: impl Iterator<Item = &'p FileRef>,
        objects: &mut BTreeMap<Oid, Found<ObjectRecord>>,
    ) -> Result<()> {
        let listing = Some(self.objects.catalog.sources.listing.as_ref());
        for pack in packs {
            for record in self.repo.pack_index(pack, listing)?.iter() {
                if record.storage == Storage::CdcRecipe
                    && self.presence.borrow_mut().info(record.oid)?.is_none()
                {
                    objects.entry(record.oid).or_insert_with(|| Found {
                        pack: pack.clone(),
                        record: *record,
                        origin: Origin::Active,
                    });
                }
            }
        }
        Ok(())
    }

    /// A pending push may lean on data that has since been quarantined.
    fn add_quarantined(&self, objects: &mut BTreeMap<Oid, Found<ObjectRecord>>) -> Result<()> {
        let quarantine = &self.objects.catalog.sources.quarantine;
        if quarantine.is_empty() || self.view.ops.live.is_empty() {
            return Ok(());
        }
        let base = &self.view.effective;
        let compacted = self.objects.commit_closure(
            base.refs
                .values()
                .copied()
                .chain(base.conflicts.values().map(|c| c.oid)),
        )?;
        let mut roots = self.request.wants.clone();
        roots.extend(self.view.ops.live.iter().flat_map(|o| o.op.new_tips()));
        let reached = walk(self.objects, self.repo.format(), roots, |oid| {
            Ok(compacted.contains(&oid))
        })?;
        for oid in reached.reached.keys() {
            if let Some(found) = self.objects.locate(*oid)?
                && found.origin == Origin::Quarantine
            {
                objects.insert(*oid, found);
            }
        }
        Ok(())
    }

    /// Walks from the wanted objects, stopping at whatever is already local
    /// and, in a shallow fetch, at the boundaries.
    fn selected(&self, held: &BTreeSet<Oid>) -> Result<Plan> {
        // Lookups will want most index layers; fetch them together.
        let layers = self.view.effective.pack_index_layers.iter();
        let layers = layers.chain(&self.view.effective.chunk_index_layers);
        self.repo
            .download_all(layers, Some(self.view.listing.as_ref()))?;
        let deepen = &self.request.deepen;
        let cut = match deepen.is_none() {
            true => None,
            false => Some(self.cut(deepen, held)?),
        };
        let boundary = cut.as_ref().map(|c| c.boundary.clone());
        let filter = self.request.filter;
        let mut selector = Selector::new(
            self.objects,
            self.presence,
            filter,
            boundary.unwrap_or_default(),
        );
        if let Some(cut) = &cut {
            // Deepening reaches below commits the repository already holds,
            // which a walk from the wants would not enter.
            selector.take(cut.commits.iter().map(|&oid| Root { oid, wanted: false }))?;
        }
        let wants = self.request.wants.iter();
        selector.take(wants.map(|&oid| Root { oid, wanted: true }))?;
        let shallow = cut
            .map(|cut| shallow::updated(held, &cut))
            .filter(|next| next != held);
        Ok(Plan {
            packs: Vec::new(),
            objects: selector.finish(),
            shallow,
        })
    }

    fn cut(&self, deepen: &Deepen, held: &BTreeSet<Oid>) -> Result<Cut> {
        if let Some(depth) = deepen.depth {
            let (starts, levels) = match deepen.relative {
                // Past each boundary the remote has, which is on level one.
                true => (self.commits(held.iter().copied())?, u64::from(depth) + 1),
                false => (self.tips()?, u64::from(depth)),
            };
            return shallow::by_depth(self.objects, &starts, levels);
        }
        let since = deepen
            .since
            .as_deref()
            .map(|date| self.local.parse_date(date))
            .transpose()?;
        let excluded = deepen
            .exclude
            .iter()
            .map(|name| self.remote_ref(name))
            .collect::<Result<Vec<_>>>()?;
        let cut = shallow::by_rule(self.objects, &self.tips()?, since, &excluded)?;
        if cut.commits.is_empty() {
            return Err(Error::Usage(
                "no commits are recent enough or outside what was excluded".into(),
            ));
        }
        Ok(cut)
    }

    /// The commits the wants lead to.
    fn tips(&self) -> Result<Vec<Oid>> {
        let mut peeled = Vec::new();
        for &oid in &self.request.wants {
            peeled.push(self.objects.peel(oid)?);
        }
        self.commits(peeled)
    }

    fn commits(&self, oids: impl IntoIterator<Item = Oid>) -> Result<Vec<Oid>> {
        let mut found = Vec::new();
        for oid in oids {
            let held = self.objects.object_type(oid)?.is_some();
            if held && self.objects.commit(oid)?.is_some() {
                found.push(oid);
            }
        }
        Ok(found)
    }

    /// A ref named as `--shallow-exclude` allows, such as `v1` or `main`.
    fn remote_ref(&self, name: &str) -> Result<Oid> {
        let refs = &self.view.state().refs;
        [
            name.to_string(),
            format!("refs/{name}"),
            format!("refs/tags/{name}"),
            format!("refs/heads/{name}"),
        ]
        .iter()
        .find_map(|candidate| refs.get(candidate).copied())
        .ok_or_else(|| Error::Usage(format!("the remote has no ref `{name}` to exclude")))
    }
}
