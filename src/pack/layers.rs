//! Building `pidx`, `cidx` and `hdag` index layers.

use std::path::Path;

use crate::error::Result;
use crate::format::envelope::{ContainerKind, section};
use crate::format::hdag::{HistoryEdges, encode_edges};
use crate::format::layer::{
    Located, PackEntry, PackKind, encode_chunk_layer, encode_object_layer, encode_pack_table,
};
use crate::format::pvc::ChunkRecord;
use crate::format::pvk::ObjectRecord;
use crate::format::writer::{BuiltContainer, ContainerWriter};
use crate::ids::ObjectFormat;
use crate::meta::FileRef;

/// Layers carry no writer salt: they are only written by a compaction whose own
/// manifest protects them.
const NO_NONCE: [u8; 16] = [0; 16];

fn pack_entry(file: &FileRef) -> Result<PackEntry> {
    Ok(PackEntry {
        id: file.id()?,
        file_size: file.file_size,
        footer_hash: file.footer_blake3,
    })
}

fn write(
    staging: &Path,
    format: ObjectFormat,
    kind: ContainerKind,
    sections: &[(u32, Vec<u8>)],
) -> Result<BuiltContainer> {
    let mut writer = ContainerWriter::new(staging, kind, format, NO_NONCE)?;
    for (id, bytes) in sections {
        writer.section(*id, bytes)?;
    }
    writer.finish()
}

fn flatten<R: Copy>(packs: &[(FileRef, Vec<R>)]) -> (Vec<Located<R>>, Vec<PackEntry>, Result<()>) {
    let mut records = Vec::new();
    let mut table = Vec::new();
    let mut status = Ok(());
    for (position, (file, held)) in packs.iter().enumerate() {
        match pack_entry(file) {
            Ok(entry) => table.push(entry),
            Err(e) => status = Err(e),
        }
        records.extend(held.iter().map(|&record| Located {
            pack: position as u32,
            record,
        }));
    }
    (records, table, status)
}

pub fn object_layer(
    staging: &Path,
    format: ObjectFormat,
    packs: &[(FileRef, Vec<ObjectRecord>)],
) -> Result<BuiltContainer> {
    let (mut records, table, status) = flatten(packs);
    status?;
    let sections = [
        (
            section::LAYER_PACK_TABLE,
            encode_pack_table(&table, PackKind::Objects),
        ),
        (
            section::LAYER_OBJECT_INDEX,
            encode_object_layer(&mut records),
        ),
    ];
    write(staging, format, ContainerKind::ObjectLayer, &sections)
}

pub fn chunk_layer(
    staging: &Path,
    format: ObjectFormat,
    packs: &[(FileRef, Vec<ChunkRecord>)],
) -> Result<BuiltContainer> {
    let (mut records, table, status) = flatten(packs);
    status?;
    let sections = [
        (
            section::LAYER_PACK_TABLE,
            encode_pack_table(&table, PackKind::Chunks),
        ),
        (section::LAYER_CHUNK_INDEX, encode_chunk_layer(&mut records)),
    ];
    write(staging, format, ContainerKind::ChunkLayer, &sections)
}

pub fn history_layer(
    staging: &Path,
    format: ObjectFormat,
    edges: &HistoryEdges,
) -> Result<BuiltContainer> {
    let sections = [
        (section::LAYER_OP_DAG, encode_edges(&edges.ops)),
        (section::LAYER_MANIFEST_DAG, encode_edges(&edges.manifests)),
    ];
    write(staging, format, ContainerKind::DagLayer, &sections)
}
