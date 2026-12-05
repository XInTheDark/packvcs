//! Deciding the fate of every object when `.pvk` packs are rolled up
//! (SPEC §2.8.B.4).

use std::collections::{BTreeMap, BTreeSet, HashSet};

use super::geometric::{Candidate, Rules, permille, select};
use super::reach::{Reached, Walker};
use crate::error::Result;
use crate::format::object::Storage;
use crate::format::pvk::ObjectRecord;
use crate::ids::Oid;
use crate::meta::FileRef;
use crate::repo::RepoView;
use crate::state::eval::LiveOp;

/// A pack together with its embedded index.
#[derive(Clone)]
pub(super) struct Indexed {
    pub file: FileRef,
    pub records: std::sync::Arc<Vec<ObjectRecord>>,
}

/// Where one object can be read from, in each representation.
#[derive(Clone, Copy, Default)]
pub(super) struct Copies {
    /// `(source position, record)` of a Git pack entry.
    pub git: Option<(usize, ObjectRecord)>,
    pub chunked: Option<(usize, ObjectRecord)>,
}

pub(super) struct ObjectPlan {
    /// Active packs that stay as they are.
    pub untouched: Vec<Indexed>,
    /// Active and op packs that the new pack replaces.
    pub retired: Vec<FileRef>,
    /// Packs objects are copied out of.
    pub sources: Vec<Indexed>,
    pub live: BTreeMap<Oid, Copies>,
    pub dead: BTreeMap<Oid, Copies>,
}

struct Packs {
    active: Vec<Indexed>,
    incoming: Vec<Indexed>,
    quarantine: Vec<Indexed>,
}

fn indexed<'a>(
    walker: &Walker<'_>,
    files: impl Iterator<Item = &'a FileRef>,
) -> Result<Vec<Indexed>> {
    let listing = Some(walker.objects.catalog.sources.listing.as_ref());
    let mut seen = BTreeSet::new();
    files
        .filter(|f| seen.insert(f.path.clone()))
        .map(|file| {
            Ok(Indexed {
                file: file.clone(),
                records: walker.objects.repo.pack_index(file, listing)?,
            })
        })
        .collect()
}

fn gather(walker: &Walker<'_>, view: &RepoView, folded: &[LiveOp]) -> Result<Packs> {
    let active: BTreeSet<&str> = view
        .effective
        .active_packs
        .iter()
        .map(|f| f.path.as_str())
        .collect();
    let incoming = folded
        .iter()
        .flat_map(|o| &o.op.packs)
        .filter(|f| !active.contains(f.path.as_str()));
    Ok(Packs {
        active: indexed(walker, view.effective.active_packs.iter())?,
        incoming: indexed(walker, incoming)?,
        quarantine: indexed(walker, walker.objects.catalog.sources.quarantine.iter())?,
    })
}

fn dead_permille(pack: &Indexed, reached: &Reached) -> u64 {
    let mut dead = 0u64;
    let mut total = 0u64;
    for record in pack.records.iter() {
        // A chunked blob weighs what it keeps alive in chunk packs (issue A5).
        let weight = match record.storage {
            Storage::CdcRecipe => record.resolved_size,
            _ => record.compressed_size,
        };
        total = total.saturating_add(weight);
        if !reached.contains_key(&record.oid) {
            dead = dead.saturating_add(weight);
        }
    }
    permille(dead, total)
}

fn choose(view: &RepoView, packs: &Packs, reached: &Reached, full: bool) -> BTreeSet<String> {
    let policy = &view.state().policy.repack;
    let candidates = packs
        .active
        .iter()
        .map(|p| Candidate {
            key: p.file.path.clone(),
            size: p.file.file_size,
            dead_permille: dead_permille(p, reached),
        })
        .collect();
    let rules = Rules {
        factor: policy.geometric_factor,
        max_size: policy.max_pack_size,
        dead_ratio_permille: policy.dead_ratio_permille,
        full,
    };
    let incoming = packs.incoming.iter().map(|p| p.file.file_size).sum();
    select(candidates, incoming, rules)
}

/// What remaining packs refer to must remain too, or active data would hold
/// links into quarantine (issue A5).
fn pinned_by(
    walker: &Walker<'_>,
    untouched: &[Indexed],
    reached: &Reached,
) -> Result<HashSet<Oid>> {
    let roots: Vec<Oid> = untouched
        .iter()
        .flat_map(|p| p.records.iter().map(|r| r.oid))
        .filter(|o| !reached.contains_key(o))
        .collect();
    let known: HashSet<Oid> = reached.keys().copied().collect();
    Ok(walker.walk(roots, &known)?.reached.into_keys().collect())
}

fn copies<'a>(sources: impl Iterator<Item = (usize, &'a Indexed)>) -> BTreeMap<Oid, Copies> {
    let mut found: BTreeMap<Oid, Copies> = BTreeMap::new();
    for (position, pack) in sources {
        for record in pack.records.iter() {
            let slot = found.entry(record.oid).or_default();
            let kept = match record.storage {
                Storage::CdcRecipe => &mut slot.chunked,
                _ => &mut slot.git,
            };
            kept.get_or_insert((position, *record));
        }
    }
    found
}

/// Plans the roll-up of `folded` ops into the effective manifest's packs.
pub(super) fn plan(
    walker: &Walker<'_>,
    view: &RepoView,
    folded: &[LiveOp],
    reached: &Reached,
    full: bool,
) -> Result<ObjectPlan> {
    let packs = gather(walker, view, folded)?;
    let selected = choose(view, &packs, reached, full);
    let (chosen, untouched): (Vec<Indexed>, Vec<Indexed>) = packs
        .active
        .into_iter()
        .partition(|p| selected.contains(&p.file.path));
    let pinned = pinned_by(walker, &untouched, reached)?;
    let keep = |oid: &Oid| reached.contains_key(oid) || pinned.contains(oid);
    let held: HashSet<Oid> = untouched
        .iter()
        .flat_map(|p| p.records.iter().map(|r| r.oid))
        .collect();
    let rolled = chosen.len() + packs.incoming.len();
    let sources: Vec<Indexed> = chosen
        .iter()
        .cloned()
        .chain(packs.incoming.iter().cloned())
        .chain(packs.quarantine.iter().cloned())
        .collect();
    let rewritable = copies(sources.iter().enumerate().take(rolled));
    let mut live = copies(sources.iter().enumerate());
    live.retain(|oid, _| keep(oid) && !held.contains(oid));
    let mut dead = rewritable.clone();
    dead.retain(|oid, _| !keep(oid) && !held.contains(oid));
    let rescue = live.keys().any(|oid| !rewritable.contains_key(oid));
    if packs.incoming.is_empty() && chosen.len() <= 1 && dead.is_empty() && !rescue {
        // Rewriting one pack unchanged would only churn.
        return Ok(ObjectPlan {
            untouched: untouched.into_iter().chain(chosen).collect(),
            retired: Vec::new(),
            sources: Vec::new(),
            live: BTreeMap::new(),
            dead: BTreeMap::new(),
        });
    }
    Ok(ObjectPlan {
        untouched,
        retired: sources[..rolled].iter().map(|p| p.file.clone()).collect(),
        sources,
        live,
        dead,
    })
}
