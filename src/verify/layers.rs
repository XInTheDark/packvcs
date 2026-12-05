//! `pidx` and `cidx` layers must agree with the packs they index.

use std::collections::{BTreeMap, BTreeSet};

use super::Report;
use super::load::Stored;
use crate::error::{Result, corrupt};
use crate::format::envelope::{ContainerKind, section};
use crate::format::layer::{
    PackEntry, PackKind, decode_chunk_layer, decode_object_layer, decode_pack_table,
};
use crate::format::reader::Container;
use crate::meta::FileRef;
use crate::meta::layout::container_path;
use crate::repo::{RepoView, Repository};

/// A pack's own records as `key -> encoded tail`.
type Records = BTreeMap<Vec<u8>, Vec<u8>>;

/// One record of a layer: which pack of its table, and where within it.
struct Row {
    pack: u32,
    key: Vec<u8>,
    tail: Vec<u8>,
}

fn own_records(stored: &Stored, path: &str) -> Option<(FileRef, Records)> {
    if let Some(pack) = stored.packs.get(path) {
        let records = pack.records.iter().map(|r| {
            let mut tail = Vec::new();
            r.encode_tail(&mut tail);
            (r.oid.as_bytes().to_vec(), tail)
        });
        return Some((pack.file.clone(), records.collect()));
    }
    let pack = stored.chunk_packs.get(path)?;
    let records = pack.records.iter().map(|r| {
        let mut tail = Vec::new();
        r.encode_tail(&mut tail);
        (r.id.0.to_vec(), tail)
    });
    Some((pack.file.clone(), records.collect()))
}

fn layer_records(
    repo: &Repository,
    container: &Container,
    kind: PackKind,
) -> Result<(Vec<PackEntry>, Vec<Row>)> {
    let packs = decode_pack_table(&container.section(section::LAYER_PACK_TABLE)?, kind)?;
    let rows = match kind {
        PackKind::Objects => {
            let data = container.section(section::LAYER_OBJECT_INDEX)?;
            decode_object_layer(&data, repo.format(), packs.len())?
                .into_iter()
                .map(|l| {
                    let mut tail = Vec::new();
                    l.record.encode_tail(&mut tail);
                    let key = l.record.oid.as_bytes().to_vec();
                    Row {
                        pack: l.pack,
                        key,
                        tail,
                    }
                })
                .collect()
        }
        PackKind::Chunks => {
            let data = container.section(section::LAYER_CHUNK_INDEX)?;
            decode_chunk_layer(&data, packs.len())?
                .into_iter()
                .map(|l| {
                    let mut tail = Vec::new();
                    l.record.encode_tail(&mut tail);
                    let key = l.record.id.0.to_vec();
                    Row {
                        pack: l.pack,
                        key,
                        tail,
                    }
                })
                .collect()
        }
    };
    Ok((packs, rows))
}

fn one(
    repo: &Repository,
    stored: &Stored,
    container: &Container,
    kind: PackKind,
    active: &BTreeSet<&str>,
) -> Result<()> {
    let (packs, rows) = layer_records(repo, container, kind)?;
    let container_kind = match kind {
        PackKind::Objects => ContainerKind::Pack,
        PackKind::Chunks => ContainerKind::ChunkPack,
    };
    let mut indexed = Vec::new();
    for entry in &packs {
        let path = container_path(container_kind, entry.id);
        // A retired pack may linger in a layer merged from a forked manifest.
        let own = own_records(stored, &path).filter(|_| active.contains(path.as_str()));
        if let Some((file, _)) = &own
            && (file.file_size, file.footer_blake3) != (entry.file_size, entry.footer_hash)
        {
            return corrupt(format!("layer misdescribes {path}"));
        }
        indexed.push(own);
    }
    for Row { pack, key, tail } in &rows {
        if let Some((file, records)) = &indexed[*pack as usize]
            && records.get(key) != Some(tail)
        {
            return corrupt(format!("layer disagrees with the index of {}", file.path));
        }
    }
    // Complete only if every pack is active: then it replaces their indexes.
    if indexed.iter().all(Option::is_some) {
        let listed: BTreeSet<&Vec<u8>> = rows.iter().map(|r| &r.key).collect();
        for (file, records) in indexed.iter().flatten() {
            if !records.keys().all(|k| listed.contains(k)) {
                return corrupt(format!("layer omits records of {}", file.path));
            }
        }
    }
    Ok(())
}

pub(super) fn check(repo: &Repository, view: &RepoView, stored: &Stored, report: &mut Report) {
    let m = &view.effective;
    let sets = [
        (&m.pack_index_layers, &m.active_packs, PackKind::Objects),
        (
            &m.chunk_index_layers,
            &m.active_chunk_packs,
            PackKind::Chunks,
        ),
    ];
    for (layers, active, kind) in sets {
        let active: BTreeSet<&str> = active.iter().map(|f| f.path.as_str()).collect();
        for layer in layers {
            let Some(container) = stored.layers.get(&layer.path) else {
                continue;
            };
            if let Err(e) = one(repo, stored, container, kind, &active) {
                report.problem(format!("{}: {e}", layer.path));
            }
        }
    }
}
