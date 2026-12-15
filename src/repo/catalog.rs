//! Finding objects and chunks across the packs one view can see.
//!
//! Search order: index layers over active packs, packs of live ops, active
//! packs no layer covers (merged state), then quarantine (issue A4).
//!
//! A walk looks up every object it meets, so whatever follows from the file
//! lists alone is worked out once.

use std::cell::OnceCell;
use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use super::index::Layer;
use super::remote::Repository;
use crate::error::Result;
use crate::format::envelope::ContainerKind;
use crate::format::pvc::ChunkRecord;
use crate::format::pvk::ObjectRecord;
use crate::ids::{ContentId, Oid};
use crate::meta::{FileRef, Manifest};
use crate::state::eval::LiveOp;
use crate::state::snapshot::Listing;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    Active,
    LiveOp,
    Quarantine,
}

#[derive(Clone, Debug)]
pub struct Found<R> {
    pub pack: FileRef,
    pub record: R,
    pub origin: Origin,
}

/// The files holding objects (or chunks) of one view.
#[derive(Clone, Debug, Default)]
pub struct Sources {
    pub layers: Vec<FileRef>,
    pub active: Vec<FileRef>,
    pub live_ops: Vec<FileRef>,
    pub quarantine: Vec<FileRef>,
    pub listing: Arc<Listing>,
}

impl Sources {
    pub fn objects(manifest: &Manifest, live: &[LiveOp], listing: Arc<Listing>) -> Sources {
        Sources {
            layers: manifest.pack_index_layers.clone(),
            active: manifest.active_packs.clone(),
            live_ops: unique(live.iter().rev().flat_map(|o| &o.op.packs)),
            quarantine: quarantined(manifest, ContainerKind::Pack),
            listing,
        }
    }

    pub fn chunks(manifest: &Manifest, live: &[LiveOp], listing: Arc<Listing>) -> Sources {
        Sources {
            layers: manifest.chunk_index_layers.clone(),
            active: manifest.active_chunk_packs.clone(),
            live_ops: unique(live.iter().rev().flat_map(|o| &o.op.chunk_packs)),
            quarantine: quarantined(manifest, ContainerKind::ChunkPack),
            listing,
        }
    }

    /// Only the chosen active object packs and the index layers that may cover them.
    pub fn active_objects(
        layers: &[FileRef],
        active: &[FileRef],
        listing: Arc<Listing>,
    ) -> Sources {
        Sources {
            layers: layers.to_vec(),
            active: active.to_vec(),
            live_ops: Vec::new(),
            quarantine: Vec::new(),
            listing,
        }
    }

    /// Only the chosen active chunk packs and the index layers that may cover them.
    pub fn active_chunks(layers: &[FileRef], active: &[FileRef], listing: Arc<Listing>) -> Sources {
        Sources {
            layers: layers.to_vec(),
            active: active.to_vec(),
            live_ops: Vec::new(),
            quarantine: Vec::new(),
            listing,
        }
    }
}

/// Each file once, in the order first seen. Live ops are given newest first: a
/// lookup then opens older packs only for what newer ones do not hold.
fn unique<'a>(files: impl Iterator<Item = &'a FileRef>) -> Vec<FileRef> {
    let mut seen = BTreeSet::new();
    files.filter(|f| seen.insert(*f)).cloned().collect()
}

fn quarantined(manifest: &Manifest, kind: ContainerKind) -> Vec<FileRef> {
    manifest
        .quarantine_packs
        .iter()
        .filter(|q| q.file.kind() == Some(kind))
        .map(|q| q.file.clone())
        .collect()
}

/// What object and chunk index records have in common.
pub trait IndexRecord: Copy {
    type Key: Copy + Ord;

    fn key(&self) -> Self::Key;

    /// The index embedded in one pack, sorted by key.
    fn pack_index(repo: &Repository, file: &FileRef, listing: &Listing) -> Result<Arc<Vec<Self>>>;

    /// One index over several packs.
    fn layer(repo: &Repository, file: &FileRef, listing: &Listing) -> Result<Arc<Layer<Self>>>;
}

impl IndexRecord for ObjectRecord {
    type Key = Oid;

    fn key(&self) -> Oid {
        self.oid
    }

    fn pack_index(repo: &Repository, file: &FileRef, listing: &Listing) -> Result<Arc<Vec<Self>>> {
        repo.pack_index(file, Some(listing))
    }

    fn layer(repo: &Repository, file: &FileRef, listing: &Listing) -> Result<Arc<Layer<Self>>> {
        repo.object_layer(file, Some(listing))
    }
}

impl IndexRecord for ChunkRecord {
    type Key = ContentId;

    fn key(&self) -> ContentId {
        self.id
    }

    fn pack_index(repo: &Repository, file: &FileRef, listing: &Listing) -> Result<Arc<Vec<Self>>> {
        repo.chunk_pack_index(file, Some(listing))
    }

    fn layer(repo: &Repository, file: &FileRef, listing: &Listing) -> Result<Arc<Layer<Self>>> {
        repo.chunk_layer(file, Some(listing))
    }
}

struct Pack<R> {
    file: FileRef,
    index: OnceCell<Arc<Vec<R>>>,
}

impl<R: IndexRecord> Pack<R> {
    fn all(files: &[FileRef]) -> Vec<Pack<R>> {
        files
            .iter()
            .map(|file| Pack {
                file: file.clone(),
                index: OnceCell::new(),
            })
            .collect()
    }

    fn find(
        &self,
        repo: &Repository,
        key: R::Key,
        listing: &Listing,
        origin: Origin,
    ) -> Result<Option<Found<R>>> {
        let index = match self.index.get() {
            Some(index) => index,
            None => {
                let loaded = R::pack_index(repo, &self.file, listing)?;
                self.index.get_or_init(|| loaded)
            }
        };
        let hit = index.binary_search_by(|r| r.key().cmp(&key)).ok();
        Ok(hit.map(|at| Found {
            pack: self.file.clone(),
            record: index[at],
            origin,
        }))
    }
}

struct OpenLayer<R> {
    layer: Arc<Layer<R>>,
    /// For each pack of the layer's table, its position among the active packs.
    slots: Vec<Option<usize>>,
}

pub struct Catalog<R> {
    pub sources: Sources,
    active: Vec<Pack<R>>,
    live: Vec<Pack<R>>,
    quarantine: Vec<Pack<R>>,
    layers: Vec<OnceCell<OpenLayer<R>>>,
    active_ids: HashMap<ContentId, usize>,
    /// Which active packs a layer indexes on their behalf.
    covered: OnceCell<Vec<bool>>,
}

pub type ObjectCatalog = Catalog<ObjectRecord>;
pub type ChunkCatalog = Catalog<ChunkRecord>;

impl<R: IndexRecord> Catalog<R> {
    pub fn new(sources: Sources) -> Self {
        let active_ids = sources
            .active
            .iter()
            .enumerate()
            .filter_map(|(at, file)| Some((file.id().ok()?, at)))
            .collect();
        Catalog {
            active: Pack::all(&sources.active),
            live: Pack::all(&sources.live_ops),
            quarantine: Pack::all(&sources.quarantine),
            layers: sources.layers.iter().map(|_| OnceCell::new()).collect(),
            active_ids,
            covered: OnceCell::new(),
            sources,
        }
    }

    pub fn locate(&self, repo: &Repository, key: R::Key) -> Result<Option<Found<R>>> {
        if let Some(found) = self.locate_kept(repo, key)? {
            return Ok(Some(found));
        }
        for pack in &self.quarantine {
            if let Some(found) = pack.find(repo, key, &self.sources.listing, Origin::Quarantine)? {
                return Ok(Some(found));
            }
        }
        Ok(None)
    }

    /// Looks only in compacted active packs, using index layers first so
    /// covered packs are never opened.
    pub fn locate_active(&self, repo: &Repository, key: R::Key) -> Result<Option<Found<R>>> {
        if let Some(found) = self.in_layers(repo, key)? {
            return Ok(Some(found));
        }
        let listing = &self.sources.listing;
        let covered = self.covered(repo)?;
        for (pack, _) in self.active.iter().zip(covered).filter(|(_, c)| !**c) {
            if let Some(found) = pack.find(repo, key, listing, Origin::Active)? {
                return Ok(Some(found));
            }
        }
        Ok(None)
    }

    /// Looks only in what is not waiting to be deleted: compacted packs and the
    /// packs of live ops.
    pub fn locate_kept(&self, repo: &Repository, key: R::Key) -> Result<Option<Found<R>>> {
        if let Some(found) = self.in_layers(repo, key)? {
            return Ok(Some(found));
        }
        let listing = &self.sources.listing;
        for pack in &self.live {
            if let Some(found) = pack.find(repo, key, listing, Origin::LiveOp)? {
                return Ok(Some(found));
            }
        }
        let covered = self.covered(repo)?;
        for (pack, _) in self.active.iter().zip(covered).filter(|(_, c)| !**c) {
            if let Some(found) = pack.find(repo, key, listing, Origin::Active)? {
                return Ok(Some(found));
            }
        }
        Ok(None)
    }

    fn layer(&self, repo: &Repository, at: usize) -> Result<&OpenLayer<R>> {
        if let Some(open) = self.layers[at].get() {
            return Ok(open);
        }
        let layer = R::layer(repo, &self.sources.layers[at], &self.sources.listing)?;
        let slots = layer
            .packs
            .iter()
            .map(|p| self.active_ids.get(&p.id).copied())
            .collect();
        Ok(self.layers[at].get_or_init(|| OpenLayer { layer, slots }))
    }

    /// Searches index layers of active packs, without opening any pack.
    fn in_layers(&self, repo: &Repository, key: R::Key) -> Result<Option<Found<R>>> {
        for at in 0..self.layers.len() {
            let open = self.layer(repo, at)?;
            if let Some((slot, record)) = open.layer.find(key)
                && let Some(active) = open.slots[slot]
            {
                return Ok(Some(Found {
                    pack: self.active[active].file.clone(),
                    record: *record,
                    origin: Origin::Active,
                }));
            }
        }
        Ok(None)
    }

    fn covered(&self, repo: &Repository) -> Result<&[bool]> {
        if let Some(known) = self.covered.get() {
            return Ok(known);
        }
        let mut covered = vec![false; self.active.len()];
        for at in 0..self.layers.len() {
            let slots = &self.layer(repo, at)?.slots;
            // A layer lists each id once, so it only stands in for its packs'
            // own indexes while all of them are active.
            if slots.iter().all(Option::is_some) {
                slots.iter().flatten().for_each(|&i| covered[i] = true);
            }
        }
        Ok(self.covered.get_or_init(|| covered))
    }
}
