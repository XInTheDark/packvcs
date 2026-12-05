//! Decoded indexes: pack-embedded ones and the `pidx`/`cidx`/`hdag` layers.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use super::remote::Repository;
use crate::error::{Result, corrupt};
use crate::format::envelope::section;
use crate::format::hdag::{HistoryEdges, decode_edges};
use crate::format::layer::{
    Located, PackEntry, PackKind, decode_chunk_layer, decode_object_layer, decode_pack_table,
};
use crate::format::pvc::{ChunkRecord, decode_chunk_index};
use crate::format::pvk::{ObjectRecord, decode_object_index};
use crate::ids::{ContentId, Oid};
use crate::meta::FileRef;
use crate::state::snapshot::Listing;

/// One layer over several packs.
pub struct Layer<R> {
    pub packs: Vec<PackEntry>,
    /// Sorted by record id.
    pub records: Vec<Located<R>>,
}

impl Layer<ObjectRecord> {
    pub fn find(&self, oid: Oid) -> Option<(&PackEntry, &ObjectRecord)> {
        let at = self
            .records
            .binary_search_by(|r| r.record.oid.cmp(&oid))
            .ok()?;
        let found = &self.records[at];
        Some((&self.packs[found.pack as usize], &found.record))
    }
}

impl Layer<ChunkRecord> {
    pub fn find(&self, id: ContentId) -> Option<(&PackEntry, &ChunkRecord)> {
        let at = self
            .records
            .binary_search_by(|r| r.record.id.cmp(&id))
            .ok()?;
        let found = &self.records[at];
        Some((&self.packs[found.pack as usize], &found.record))
    }
}

type Memo<T> = Mutex<HashMap<ContentId, Arc<T>>>;

/// Decoded forms of immutable files, remembered for the session.
#[derive(Default)]
pub(super) struct DecodedCache {
    packs: Memo<Vec<ObjectRecord>>,
    chunk_packs: Memo<Vec<ChunkRecord>>,
    object_layers: Memo<Layer<ObjectRecord>>,
    chunk_layers: Memo<Layer<ChunkRecord>>,
}

fn memoized<T>(memo: &Memo<T>, id: ContentId, load: impl FnOnce() -> Result<T>) -> Result<Arc<T>> {
    if let Some(found) = memo.lock().unwrap_or_else(|e| e.into_inner()).get(&id) {
        return Ok(found.clone());
    }
    let value = Arc::new(load()?);
    memo.lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(id, value.clone());
    Ok(value)
}

impl Repository {
    /// The object index embedded in a `.pvk`, sorted by id.
    pub fn pack_index(
        &self,
        file: &FileRef,
        listing: Option<&Listing>,
    ) -> Result<Arc<Vec<ObjectRecord>>> {
        memoized(&self.decoded.packs, file.id()?, || {
            let bytes = self.section(file, section::PACK_OBJECT_INDEX, listing)?;
            decode_object_index(&bytes, self.format())
        })
    }

    /// The chunk index embedded in a `.pvc`, sorted by id.
    pub fn chunk_pack_index(
        &self,
        file: &FileRef,
        listing: Option<&Listing>,
    ) -> Result<Arc<Vec<ChunkRecord>>> {
        memoized(&self.decoded.chunk_packs, file.id()?, || {
            let bytes = self.section(file, section::CHUNK_INDEX, listing)?;
            decode_chunk_index(&bytes)
        })
    }

    pub fn object_layer(
        &self,
        file: &FileRef,
        listing: Option<&Listing>,
    ) -> Result<Arc<Layer<ObjectRecord>>> {
        memoized(&self.decoded.object_layers, file.id()?, || {
            let container = self.container(file, listing)?;
            let table = container.section(section::LAYER_PACK_TABLE)?;
            let packs = decode_pack_table(&table, PackKind::Objects)?;
            let data = container.section(section::LAYER_OBJECT_INDEX)?;
            let records = decode_object_layer(&data, self.format(), packs.len())?;
            Ok(Layer { packs, records })
        })
    }

    pub fn chunk_layer(
        &self,
        file: &FileRef,
        listing: Option<&Listing>,
    ) -> Result<Arc<Layer<ChunkRecord>>> {
        memoized(&self.decoded.chunk_layers, file.id()?, || {
            let container = self.container(file, listing)?;
            let table = container.section(section::LAYER_PACK_TABLE)?;
            let packs = decode_pack_table(&table, PackKind::Chunks)?;
            let data = container.section(section::LAYER_CHUNK_INDEX)?;
            let records = decode_chunk_layer(&data, packs.len())?;
            Ok(Layer { packs, records })
        })
    }

    pub fn history_layer(&self, file: &FileRef, listing: Option<&Listing>) -> Result<HistoryEdges> {
        if file.kind() != Some(crate::format::envelope::ContainerKind::DagLayer) {
            return corrupt(format!("{} is not a history layer", file.path));
        }
        let container = self.container(file, listing)?;
        Ok(HistoryEdges {
            ops: decode_edges(&container.section(section::LAYER_OP_DAG)?)?,
            manifests: decode_edges(&container.section(section::LAYER_MANIFEST_DAG)?)?,
        })
    }
}
