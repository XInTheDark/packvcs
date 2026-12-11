//! Everything reachable must exist, and current data must not lean on data that
//! is waiting to be deleted.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::Write;

use super::Report;
use super::load::{ChunkFile, PackFile, Stored};
use crate::error::{Result, corrupt};
use crate::format::envelope::section;
use crate::format::object::{ObjectType, Storage};
use crate::format::pvc::ChunkRecord;
use crate::format::pvk::{CdcRecipe, ObjectRecord};
use crate::ids::{ContentId, Oid};
use crate::meta::FileRef;
use crate::objects::resolver::{Resolver, within};
use crate::objects::walk::{ObjectProvider, walk};
use crate::repo::chunks::decode_chunk;
use crate::repo::{RepoView, Repository};

/// The objects and chunks held by a chosen set of files.
struct Holdings<'a> {
    repo: &'a Repository,
    objects: HashMap<Oid, (&'a PackFile, ObjectRecord)>,
    chunks: HashMap<ContentId, (&'a ChunkFile, ChunkRecord)>,
    resolver: Resolver,
}

impl<'a> Holdings<'a> {
    fn new<'f>(
        repo: &'a Repository,
        stored: &'a Stored,
        files: impl Iterator<Item = &'f FileRef>,
    ) -> Self {
        let mut held = Holdings {
            repo,
            objects: HashMap::new(),
            chunks: HashMap::new(),
            resolver: Resolver::default(),
        };
        for file in files {
            if let Some(pack) = stored.packs.get(&file.path) {
                for record in &pack.records {
                    held.objects.entry(record.oid).or_insert((pack, *record));
                }
            }
            if let Some(pack) = stored.chunk_packs.get(&file.path) {
                for record in &pack.records {
                    held.chunks.entry(record.id).or_insert((pack, *record));
                }
            }
        }
        held
    }

    fn recipe(&self, oid: Oid) -> Option<&'a CdcRecipe> {
        let (pack, record) = self.objects.get(&oid)?;
        if record.storage != Storage::CdcRecipe {
            return None;
        }
        let at = pack
            .recipes
            .binary_search_by(|r| r.blob_oid.cmp(&oid))
            .ok()?;
        Some(&pack.recipes[at])
    }

    fn lacking_chunks(&self, recipe: &CdcRecipe) -> usize {
        recipe
            .chunks
            .iter()
            .filter(|c| !self.chunks.contains_key(&c.id))
            .count()
    }
}

impl ObjectProvider for Holdings<'_> {
    fn object_type(&self, oid: Oid) -> Result<Option<ObjectType>> {
        Ok(self.objects.get(&oid).map(|(_, r)| r.object_type))
    }

    fn read(&self, oid: Oid) -> Result<Vec<u8>> {
        let Some((pack, record)) = self.objects.get(&oid) else {
            return corrupt(format!("{oid} is not held"));
        };
        let data = pack.container.slice(section::GIT_PACK)?;
        let value = self.resolver.resolve(
            pack.file.id()?,
            within(data),
            record.data_offset,
            self.repo.format(),
        )?;
        Ok(value.1.clone())
    }
}

fn require_closed(held: &Holdings<'_>, roots: Vec<Oid>, what: &str, report: &mut Report) {
    let reached = match walk(held, held.repo.format(), roots, |_| Ok(false)) {
        Ok(found) => found,
        Err(e) => return report.problem(format!("{what}: cannot walk objects: {e}")),
    };
    for oid in &reached.missing {
        report.problem(format!("{what}: object {oid} is missing"));
    }
    for oid in reached.reached.keys() {
        let lacking = held.recipe(*oid).map_or(0, |r| held.lacking_chunks(r));
        if lacking > 0 {
            report.problem(format!("{what}: blob {oid} lacks {lacking} chunks"));
        }
    }
}

/// Current refs must be served by active files alone, and so must every link of
/// every object in an active pack (issue A5).
fn active(repo: &Repository, view: &RepoView, stored: &Stored, report: &mut Report) {
    let m = &view.effective;
    let held = Holdings::new(
        repo,
        stored,
        m.active_packs.iter().chain(&m.active_chunk_packs),
    );
    let tips = m.refs.values().chain(m.conflicts.values().map(|c| &c.oid));
    for oid in tips {
        if !held.objects.contains_key(oid) {
            report.problem(format!("ref target {oid} is not in an active pack"));
        }
    }
    let roots: Vec<Oid> = held
        .objects
        .keys()
        .copied()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    require_closed(&held, roots, "active data", report);
}

fn reassemble(held: &Holdings<'_>, recipe: &CdcRecipe) -> Result<()> {
    let mut hasher = gix_hash::hasher(recipe.blob_oid.format().kind());
    hasher.update(format!("blob {}\0", recipe.resolved_size).as_bytes());
    let mut sink = HashSink(hasher);
    for chunk in &recipe.chunks {
        let (pack, record) = &held.chunks[&chunk.id];
        let data = pack.container.slice(section::CHUNK_DATA)?;
        let start = record.data_offset as usize;
        let Some(stored) = data.get(start..start.saturating_add(record.compressed_size as usize))
        else {
            return corrupt(format!("chunk {} lies outside the data", chunk.id));
        };
        sink.write_all(&decode_chunk(record, stored)?)?;
    }
    let found = sink
        .0
        .try_finalize()
        .map_err(|e| crate::Error::Integrity(e.to_string()))?;
    if Oid::from(found) != recipe.blob_oid {
        return corrupt("chunks do not reassemble into the blob");
    }
    Ok(())
}

struct HashSink(gix_hash::Hasher);

impl Write for HashSink {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.update(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// The state readers see, including live ops, must be complete; every chunked
/// blob that can be rebuilt must rebuild exactly.
fn resolved(repo: &Repository, view: &RepoView, stored: &Stored, report: &mut Report) {
    let paths: Vec<&FileRef> = stored
        .packs
        .values()
        .map(|p| &p.file)
        .chain(stored.chunk_packs.values().map(|p| &p.file))
        .collect();
    let held = Holdings::new(repo, stored, paths.into_iter());
    let state = view.state();
    let tips = state
        .refs
        .values()
        .copied()
        .chain(state.conflicts.values().map(|c| c.oid))
        .collect();
    require_closed(&held, tips, "resolved refs", report);
    let recipes: BTreeMap<Oid, &CdcRecipe> = stored
        .packs
        .values()
        .flat_map(|p| &p.recipes)
        .map(|r| (r.blob_oid, r))
        .collect();
    for (oid, recipe) in recipes {
        if held.lacking_chunks(recipe) == 0
            && let Err(e) = reassemble(&held, recipe)
        {
            report.problem(format!("blob {oid}: {e}"));
        }
    }
}

pub(super) fn check(repo: &Repository, view: &RepoView, stored: &Stored, report: &mut Report) {
    active(repo, view, stored, report);
    resolved(repo, view, stored, report);
}
