//! Finding objects and chunks across the packs one view can see.
//!
//! Search order: index layers over active packs, packs of live ops, active
//! packs no layer covers (merged state), then quarantine (issue A4).

use std::collections::BTreeSet;
use std::sync::Arc;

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

/// Defines the lookup shared by object and chunk catalogs.
macro_rules! catalog {
    ($name:ident, $key:ty, $record:ty, $layer:ident, $embedded:ident, $field:ident) => {
        pub struct $name {
            pub sources: Sources,
        }

        impl $name {
            pub fn new(sources: Sources) -> Self {
                $name { sources }
            }

            /// Searches index layers of active packs, without opening any pack.
            fn in_layers(
                &self,
                repo: &Repository,
                key: $key,
                covered: &mut BTreeSet<String>,
            ) -> Result<Option<Found<$record>>> {
                let listing = Some(self.sources.listing.as_ref());
                for file in &self.sources.layers {
                    let layer = repo.$layer(file, listing)?;
                    let active = |id: ContentId| {
                        self.sources
                            .active
                            .iter()
                            .find(|p| p.id().is_ok_and(|own| own == id))
                    };
                    // A layer lists each id once, so it only stands in for its
                    // packs' own indexes while all of them are active.
                    let stands_in: Option<Vec<String>> = layer
                        .packs
                        .iter()
                        .map(|p| active(p.id).map(|f| f.path.clone()))
                        .collect();
                    covered.extend(stands_in.into_iter().flatten());
                    let hit = layer.find(key);
                    if let Some((pack, record)) = hit.and_then(|(p, r)| Some((active(p.id)?, r))) {
                        return Ok(Some(Found {
                            pack: pack.clone(),
                            record: *record,
                            origin: Origin::Active,
                        }));
                    }
                }
                Ok(None)
            }

            fn in_packs<'a>(
                &self,
                repo: &Repository,
                key: $key,
                packs: impl Iterator<Item = &'a FileRef>,
                origin: Origin,
            ) -> Result<Option<Found<$record>>> {
                for pack in packs {
                    let records = repo.$embedded(pack, Some(self.sources.listing.as_ref()))?;
                    if let Ok(at) = records.binary_search_by(|r| r.$field.cmp(&key)) {
                        return Ok(Some(Found {
                            pack: pack.clone(),
                            record: records[at],
                            origin,
                        }));
                    }
                }
                Ok(None)
            }

            /// Looks only in active packs: the set a push may deduplicate against.
            pub fn locate_active(
                &self,
                repo: &Repository,
                key: $key,
            ) -> Result<Option<Found<$record>>> {
                let mut covered = BTreeSet::new();
                if let Some(found) = self.in_layers(repo, key, &mut covered)? {
                    return Ok(Some(found));
                }
                let uncovered = self
                    .sources
                    .active
                    .iter()
                    .filter(|p| !covered.contains(&p.path));
                self.in_packs(repo, key, uncovered, Origin::Active)
            }

            pub fn locate(&self, repo: &Repository, key: $key) -> Result<Option<Found<$record>>> {
                let mut covered = BTreeSet::new();
                if let Some(found) = self.in_layers(repo, key, &mut covered)? {
                    return Ok(Some(found));
                }
                let live = self.sources.live_ops.iter();
                if let Some(found) = self.in_packs(repo, key, live, Origin::LiveOp)? {
                    return Ok(Some(found));
                }
                let uncovered = self
                    .sources
                    .active
                    .iter()
                    .filter(|p| !covered.contains(&p.path));
                if let Some(found) = self.in_packs(repo, key, uncovered, Origin::Active)? {
                    return Ok(Some(found));
                }
                let quarantine = self.sources.quarantine.iter();
                self.in_packs(repo, key, quarantine, Origin::Quarantine)
            }
        }
    };
}

catalog!(
    ObjectCatalog,
    Oid,
    ObjectRecord,
    object_layer,
    pack_index,
    oid
);
catalog!(
    ChunkCatalog,
    ContentId,
    ChunkRecord,
    chunk_layer,
    chunk_pack_index,
    id
);
