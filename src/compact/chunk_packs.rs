//! Rolling up `.pvc` chunk packs on their own geometric schedule.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::Arc;

use super::geometric::{Candidate, Rules, permille, select};
use super::reach::Walker;
use super::write_objects::NewPack;
use crate::error::{Result, corrupt};
use crate::format::envelope::{ContainerKind, section};
use crate::format::object::Storage;
use crate::format::pvc::ChunkRecord;
use crate::format::pvk::decode_recipes;
use crate::ids::ContentId;
use crate::meta::FileRef;
use crate::pack::chunks::ChunkPackBuilder;
use crate::repo::RepoView;
use crate::repo::catalog::{ChunkCatalog, Found, Origin, Sources};
use crate::repo::chunks::Chunks;
use crate::state::eval::LiveOp;

#[derive(Clone)]
struct IndexedChunks {
    file: FileRef,
    records: Arc<Vec<ChunkRecord>>,
}

pub(super) struct NewChunkPack {
    pub file: FileRef,
    pub records: Vec<ChunkRecord>,
}

#[derive(Default)]
pub(super) struct ChunkResult {
    /// Active chunk packs after the roll-up, excluding the new one.
    pub untouched: Vec<FileRef>,
    pub retired: Vec<FileRef>,
    pub live: Option<NewChunkPack>,
    pub dead: Option<NewChunkPack>,
}

/// Chunks needed by every recipe that stays in an active pack.
pub(super) fn referenced_chunks(
    walker: &Walker<'_>,
    untouched: &[FileRef],
    new_pack: Option<&NewPack>,
) -> Result<BTreeSet<ContentId>> {
    let repo = walker.objects.repo;
    let listing = Some(walker.objects.catalog.sources.listing.as_ref());
    let mut needed = BTreeSet::new();
    for pack in untouched {
        let records = repo.pack_index(pack, listing)?;
        if records.iter().any(|r| r.storage == Storage::CdcRecipe) {
            let bytes = repo.section(pack, section::CDC_RECIPES, listing)?;
            for recipe in decode_recipes(&bytes, repo.format())? {
                needed.extend(recipe.chunks.iter().map(|c| c.id));
            }
        }
    }
    for recipe in new_pack.into_iter().flat_map(|p| &p.recipes) {
        needed.extend(recipe.chunks.iter().map(|c| c.id));
    }
    Ok(needed)
}

fn recipe_chunks(pack: Option<&NewPack>) -> BTreeSet<ContentId> {
    pack.into_iter()
        .flat_map(|p| &p.recipes)
        .flat_map(|r| r.chunks.iter().map(|c| c.id))
        .collect()
}

fn unique_incoming(view: &RepoView, folded: &[LiveOp]) -> Vec<FileRef> {
    let own: BTreeSet<&str> = view
        .effective
        .active_chunk_packs
        .iter()
        .map(|f| f.path.as_str())
        .collect();
    let mut seen = BTreeSet::new();
    folded
        .iter()
        .flat_map(|o| &o.op.chunk_packs)
        .filter(|f| !own.contains(f.path.as_str()) && seen.insert(f.path.as_str()))
        .cloned()
        .collect()
}

fn indexed<'a>(
    walker: &Walker<'_>,
    files: impl Iterator<Item = &'a FileRef>,
) -> Result<Vec<IndexedChunks>> {
    let listing = Some(walker.chunks.sources.listing.as_ref());
    let mut seen = BTreeSet::new();
    files
        .filter(|f| seen.insert(f.path.clone()))
        .map(|file| {
            Ok(IndexedChunks {
                file: file.clone(),
                records: walker.objects.repo.chunk_pack_index(file, listing)?,
            })
        })
        .collect()
}

struct Plan {
    untouched: Vec<FileRef>,
    retired: Vec<FileRef>,
    sources: Vec<IndexedChunks>,
    live: BTreeMap<ContentId, (usize, ChunkRecord)>,
    dead: BTreeMap<ContentId, (usize, ChunkRecord)>,
}

fn candidates(active: &[IndexedChunks], needed: &BTreeSet<ContentId>) -> Vec<Candidate> {
    active
        .iter()
        .map(|pack| {
            let total = pack.records.iter().map(|r| r.compressed_size).sum();
            let dead = pack
                .records
                .iter()
                .filter(|r| !needed.contains(&r.id))
                .map(|r| r.compressed_size)
                .sum();
            Candidate {
                key: pack.file.path.clone(),
                size: pack.file.file_size,
                dead_permille: permille(dead, total),
            }
        })
        .collect()
}

fn first_copies(sources: &[IndexedChunks]) -> BTreeMap<ContentId, (usize, ChunkRecord)> {
    let mut found = BTreeMap::new();
    for (position, pack) in sources.iter().enumerate() {
        for record in pack.records.iter() {
            found.entry(record.id).or_insert((position, *record));
        }
    }
    found
}

fn plan(
    walker: &Walker<'_>,
    view: &RepoView,
    folded: &[LiveOp],
    needed: &BTreeSet<ContentId>,
    full: bool,
) -> Result<Plan> {
    let active = indexed(walker, view.effective.active_chunk_packs.iter())?;
    let incoming_files = unique_incoming(view, folded);
    let incoming = indexed(walker, incoming_files.iter())?;
    let quarantine = indexed(walker, walker.chunks.sources.quarantine.iter())?;
    let policy = &view.state().policy.repack;
    let rules = Rules {
        factor: policy.geometric_factor,
        max_size: policy.max_chunk_pack_size,
        dead_ratio_permille: policy.dead_ratio_permille,
        full,
    };
    let added = incoming.iter().map(|p| p.file.file_size).sum();
    let selected = select(candidates(&active, needed), added, rules);
    let (chosen, untouched): (Vec<IndexedChunks>, Vec<IndexedChunks>) = active
        .into_iter()
        .partition(|p| selected.contains(&p.file.path));
    assign(chosen, untouched, incoming, quarantine, needed)
}

fn assign(
    chosen: Vec<IndexedChunks>,
    untouched: Vec<IndexedChunks>,
    incoming: Vec<IndexedChunks>,
    quarantine: Vec<IndexedChunks>,
    needed: &BTreeSet<ContentId>,
) -> Result<Plan> {
    let held: HashSet<ContentId> = untouched
        .iter()
        .flat_map(|p| p.records.iter().map(|r| r.id))
        .collect();
    let rolled = chosen.len() + incoming.len();
    let incoming_count = incoming.len();
    let chosen_count = chosen.len();
    let sources: Vec<IndexedChunks> = chosen
        .into_iter()
        .chain(incoming)
        .chain(quarantine)
        .collect();
    let rewritable = first_copies(&sources[..rolled]);
    let mut live = first_copies(&sources);
    live.retain(|id, _| needed.contains(id) && !held.contains(id));
    if let Some(lost) = needed
        .iter()
        .find(|id| !held.contains(id) && !live.contains_key(id))
    {
        return corrupt(format!("chunk {lost} is needed but stored nowhere"));
    }
    let mut dead = rewritable.clone();
    dead.retain(|id, _| !needed.contains(id) && !held.contains(id));
    let rescue = live.keys().any(|id| !rewritable.contains_key(id));
    let untouched_files: Vec<FileRef> = untouched.into_iter().map(|p| p.file).collect();
    if incoming_count == 0 && chosen_count <= 1 && dead.is_empty() && !rescue {
        let kept = sources.into_iter().take(chosen_count).map(|p| p.file);
        return Ok(Plan {
            untouched: untouched_files.into_iter().chain(kept).collect(),
            retired: Vec::new(),
            sources: Vec::new(),
            live: BTreeMap::new(),
            dead: BTreeMap::new(),
        });
    }
    Ok(Plan {
        untouched: untouched_files,
        retired: sources[..rolled].iter().map(|p| p.file.clone()).collect(),
        sources,
        live,
        dead,
    })
}

/// Plans a monotonic chunk roll-up without opening untouched `.pvk` or `.pvc`
/// files: every chunk in `chosen` stays live (preserving untouched recipes),
/// and any chunk needed by `new_live` is copied from `incoming` or rescued
/// from quarantine.
fn plan_incremental(
    walker: &Walker<'_>,
    view: &RepoView,
    folded: &[LiveOp],
    new_live: Option<&NewPack>,
    new_dead: Option<&NewPack>,
) -> Result<Plan> {
    let incoming_files = unique_incoming(view, folded);
    let needed_new = recipe_chunks(new_live);
    let dead_new = recipe_chunks(new_dead);

    let policy = &view.state().policy.repack;
    let candidates = view
        .effective
        .active_chunk_packs
        .iter()
        .map(|file| Candidate {
            key: file.path.clone(),
            size: file.file_size,
            dead_permille: 0,
        })
        .collect();
    let rules = Rules {
        factor: policy.geometric_factor,
        max_size: policy.max_chunk_pack_size,
        dead_ratio_permille: policy.dead_ratio_permille,
        full: false,
    };
    let added: u64 = incoming_files.iter().map(|f| f.file_size).sum();
    let selected = select(candidates, added, rules);
    let (chosen_files, untouched_files): (Vec<FileRef>, Vec<FileRef>) = view
        .effective
        .active_chunk_packs
        .iter()
        .cloned()
        .partition(|f| selected.contains(&f.path));

    if incoming_files.is_empty()
        && chosen_files.len() <= 1
        && needed_new.is_empty()
        && dead_new.is_empty()
    {
        return Ok(Plan {
            untouched: view.effective.active_chunk_packs.clone(),
            retired: Vec::new(),
            sources: Vec::new(),
            live: BTreeMap::new(),
            dead: BTreeMap::new(),
        });
    }

    let repo = walker.objects.repo;
    let listing = walker.chunks.sources.listing.clone();
    let untouched = ChunkCatalog::new(Sources::active_chunks(
        &view.effective.chunk_index_layers,
        &untouched_files,
        listing.clone(),
    ));

    repo.download_all(chosen_files.iter().chain(&incoming_files), Some(&listing))?;
    let chosen = indexed(walker, chosen_files.iter())?;
    let incoming = indexed(walker, incoming_files.iter())?;

    let chosen_count = chosen.len();
    let rolled = chosen_count + incoming.len();
    let mut sources: Vec<IndexedChunks> = chosen.into_iter().chain(incoming).collect();
    let rewritable = first_copies(&sources[..rolled]);

    // Only touch quarantine chunk packs when a new or rescued recipe needs a
    // chunk that neither untouched nor rolled packs hold.
    let mut need_quarantine = false;
    for id in &needed_new {
        if !rewritable.contains_key(id) && untouched.locate_active(repo, *id)?.is_none() {
            need_quarantine = true;
            break;
        }
    }
    if need_quarantine {
        let qfiles = &walker.chunks.sources.quarantine;
        repo.download_all(qfiles.iter(), Some(&listing))?;
        sources.extend(indexed(walker, qfiles.iter())?);
    }
    let all = first_copies(&sources);

    let chosen_ids: HashSet<ContentId> = sources[..chosen_count]
        .iter()
        .flat_map(|p| p.records.iter().map(|r| r.id))
        .collect();

    let mut live = BTreeMap::new();
    for (&id, &entry) in &all {
        if (chosen_ids.contains(&id) || needed_new.contains(&id))
            && untouched.locate_active(repo, id)?.is_none()
        {
            live.insert(id, entry);
        }
    }
    for id in &needed_new {
        if !live.contains_key(id) && untouched.locate_active(repo, *id)?.is_none() {
            return corrupt(format!("chunk {id} is needed but stored nowhere"));
        }
    }

    let mut dead = BTreeMap::new();
    for id in &dead_new {
        if !live.contains_key(id)
            && untouched.locate_active(repo, *id)?.is_none()
            && let Some(&entry) = rewritable.get(id)
        {
            dead.insert(*id, entry);
        }
    }

    let rescue = live.keys().any(|id| !rewritable.contains_key(id));
    if incoming_files.is_empty() && chosen_count <= 1 && dead.is_empty() && !rescue {
        return Ok(Plan {
            untouched: view.effective.active_chunk_packs.clone(),
            retired: Vec::new(),
            sources: Vec::new(),
            live: BTreeMap::new(),
            dead: BTreeMap::new(),
        });
    }
    Ok(Plan {
        untouched: untouched_files,
        retired: sources[..rolled].iter().map(|p| p.file.clone()).collect(),
        sources,
        live,
        dead,
    })
}

fn build(
    walker: &Walker<'_>,
    sources: &[IndexedChunks],
    chunks: &BTreeMap<ContentId, (usize, ChunkRecord)>,
) -> Result<Option<NewChunkPack>> {
    if chunks.is_empty() {
        return Ok(None);
    }
    let repo = walker.objects.repo;
    let listing = Some(walker.chunks.sources.listing.as_ref());
    // Nearly all of each source is copied, so download it whole up front.
    let used: BTreeSet<usize> = chunks.values().map(|c| c.0).collect();
    repo.download_all(used.iter().map(|&at| &sources[at].file), listing)?;
    for at in used {
        repo.container(&sources[at].file, listing)?;
    }
    let stored = Chunks::new(repo, walker.chunks);
    let mut builder =
        ChunkPackBuilder::new(repo.cache.staging(), repo.format(), repo.env.random()?)?;
    // In source order, which keeps the chunks of one file together.
    let mut ordered: Vec<(usize, ChunkRecord)> = chunks.values().copied().collect();
    ordered.sort_by_key(|(at, record)| (*at, record.data_offset));
    for (at, record) in ordered {
        let found = Found {
            pack: sources[at].file.clone(),
            record,
            origin: Origin::Active,
        };
        builder.copy(&record, &stored.payload(&found)?)?;
    }
    let Some((container, records)) = builder.finish()? else {
        return Ok(None);
    };
    let file = repo.upload_container(ContainerKind::ChunkPack, container)?;
    Ok(Some(NewChunkPack { file, records }))
}

pub(super) fn repack(
    walker: &Walker<'_>,
    view: &RepoView,
    folded: &[LiveOp],
    needed: &BTreeSet<ContentId>,
    full: bool,
) -> Result<ChunkResult> {
    let plan = plan(walker, view, folded, needed, full)?;
    Ok(ChunkResult {
        live: build(walker, &plan.sources, &plan.live)?,
        dead: build(walker, &plan.sources, &plan.dead)?,
        untouched: plan.untouched,
        retired: plan.retired,
    })
}

pub(super) fn repack_incremental(
    walker: &Walker<'_>,
    view: &RepoView,
    folded: &[LiveOp],
    new_live: Option<&NewPack>,
    new_dead: Option<&NewPack>,
) -> Result<ChunkResult> {
    let plan = plan_incremental(walker, view, folded, new_live, new_dead)?;
    Ok(ChunkResult {
        live: build(walker, &plan.sources, &plan.live)?,
        dead: build(walker, &plan.sources, &plan.dead)?,
        untouched: plan.untouched,
        retired: plan.retired,
    })
}
