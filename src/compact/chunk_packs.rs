//! Rolling up `.pvc` chunk packs on their own geometric schedule.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::Arc;

use super::geometric::{Candidate, Rules, permille, select};
use super::plan_objects::Indexed;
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
use crate::repo::catalog::{Found, Origin};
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
    untouched: &[Indexed],
    new_pack: Option<&NewPack>,
) -> Result<BTreeSet<ContentId>> {
    let repo = walker.objects.repo;
    let listing = Some(walker.objects.catalog.sources.listing.as_ref());
    let mut needed = BTreeSet::new();
    for pack in untouched {
        if pack.records.iter().any(|r| r.storage == Storage::CdcRecipe) {
            let bytes = repo.section(&pack.file, section::CDC_RECIPES, listing)?;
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
    untouched: Vec<IndexedChunks>,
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
    let own: BTreeSet<&str> = active.iter().map(|p| p.file.path.as_str()).collect();
    let incoming = folded
        .iter()
        .flat_map(|o| &o.op.chunk_packs)
        .filter(|f| !own.contains(f.path.as_str()));
    let incoming = indexed(walker, incoming)?;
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
    if incoming_count == 0 && chosen_count <= 1 && dead.is_empty() && !rescue {
        let kept = sources.into_iter().take(chosen_count);
        return Ok(Plan {
            untouched: untouched.into_iter().chain(kept).collect(),
            retired: Vec::new(),
            sources: Vec::new(),
            live: BTreeMap::new(),
            dead: BTreeMap::new(),
        });
    }
    Ok(Plan {
        untouched,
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
    for at in chunks.values().map(|c| c.0).collect::<BTreeSet<_>>() {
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
        untouched: plan.untouched.into_iter().map(|p| p.file).collect(),
        retired: plan.retired,
    })
}
