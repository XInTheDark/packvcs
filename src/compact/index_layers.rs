//! Maintaining `pidx`, `cidx` and the append-only history layers.

use std::collections::BTreeSet;

use super::chunk_packs::NewChunkPack;
use super::geometric::rollup;
use super::write_objects::NewPack;
use crate::error::Result;
use crate::format::envelope::ContainerKind;
use crate::format::hdag::HistoryEdges;
use crate::ids::ContentId;
use crate::meta::FileRef;
use crate::pack::layers;
use crate::repo::{RepoView, Repository};

pub(super) struct Layers {
    pub kept: Vec<FileRef>,
    pub dropped: Vec<FileRef>,
}

/// Keeps every layer whose packs are all still active and not yet covered, and
/// indexes the remaining active packs in one new layer.
fn reconcile(
    existing: &[FileRef],
    active: &[FileRef],
    packs_of: impl Fn(&FileRef) -> Result<Vec<ContentId>>,
    index: impl FnOnce(&[FileRef]) -> Result<FileRef>,
) -> Result<Layers> {
    let ids = active
        .iter()
        .map(FileRef::id)
        .collect::<Result<BTreeSet<_>>>()?;
    let mut covered = BTreeSet::new();
    let mut layers = Layers {
        kept: Vec::new(),
        dropped: Vec::new(),
    };
    for layer in existing {
        let packs = packs_of(layer)?;
        if packs
            .iter()
            .all(|p| ids.contains(p) && !covered.contains(p))
        {
            covered.extend(packs);
            layers.kept.push(layer.clone());
        } else {
            layers.dropped.push(layer.clone());
        }
    }
    let mut uncovered = Vec::new();
    for pack in active {
        if !covered.contains(&pack.id()?) {
            uncovered.push(pack.clone());
        }
    }
    if !uncovered.is_empty() {
        layers.kept.push(index(&uncovered)?);
    }
    Ok(layers)
}

pub(super) fn object_layers(
    repo: &Repository,
    view: &RepoView,
    active: &[FileRef],
    new: Option<&NewPack>,
) -> Result<Layers> {
    let listing = Some(view.listing.as_ref());
    reconcile(
        &view.effective.pack_index_layers,
        active,
        |layer| {
            Ok(repo
                .object_layer(layer, listing)?
                .packs
                .iter()
                .map(|p| p.id)
                .collect())
        },
        |uncovered| {
            let mut contents = Vec::new();
            for pack in uncovered {
                let records = match new.filter(|n| n.file.path == pack.path) {
                    Some(new) => new.records.clone(),
                    None => repo.pack_index(pack, listing)?.to_vec(),
                };
                contents.push((pack.clone(), records));
            }
            let built = layers::object_layer(repo.cache.staging(), repo.format(), &contents)?;
            repo.upload_container(ContainerKind::ObjectLayer, built)
        },
    )
}

pub(super) fn chunk_layers(
    repo: &Repository,
    view: &RepoView,
    active: &[FileRef],
    new: Option<&NewChunkPack>,
) -> Result<Layers> {
    let listing = Some(view.listing.as_ref());
    reconcile(
        &view.effective.chunk_index_layers,
        active,
        |layer| {
            Ok(repo
                .chunk_layer(layer, listing)?
                .packs
                .iter()
                .map(|p| p.id)
                .collect())
        },
        |uncovered| {
            let mut contents = Vec::new();
            for pack in uncovered {
                let records = match new.filter(|n| n.file.path == pack.path) {
                    Some(new) => new.records.clone(),
                    None => repo.chunk_pack_index(pack, listing)?.to_vec(),
                };
                contents.push((pack.clone(), records));
            }
            let built = layers::chunk_layer(repo.cache.staging(), repo.format(), &contents)?;
            repo.upload_container(ContainerKind::ChunkLayer, built)
        },
    )
}

/// Appends new history edges, merging the smallest layers geometrically by entry
/// count. Every historical edge is carried forward.
pub(super) fn history_layers(
    repo: &Repository,
    view: &RepoView,
    mut added: HistoryEdges,
) -> Result<Layers> {
    added.normalize();
    let mut existing = Vec::new();
    for file in &view.effective.history_dag_layers {
        let edges = repo.history_layer(file, Some(view.listing.as_ref()))?;
        existing.push((edges, file.clone()));
    }
    existing.sort_by(|a, b| a.0.len().cmp(&b.0.len()).then_with(|| a.1.cmp(&b.1)));
    let sizes: Vec<u64> = existing.iter().map(|(e, _)| e.len() as u64).collect();
    let factor = view.state().policy.repack.geometric_factor;
    let cut = rollup(&sizes, added.len() as u64, factor);
    let mut dropped = Vec::with_capacity(cut);
    for (edges, file) in existing.drain(..cut) {
        added.merge(edges);
        dropped.push(file);
    }
    let mut kept: Vec<FileRef> = existing.into_iter().map(|(_, f)| f).collect();
    if !added.is_empty() {
        let built = layers::history_layer(repo.cache.staging(), repo.format(), &added)?;
        kept.push(repo.upload_container(ContainerKind::DagLayer, built)?);
    }
    Ok(Layers { kept, dropped })
}
