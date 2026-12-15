//! Writing the new live pack and the quarantine pack of dead objects.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::Write;

use super::plan_objects::{Copies, Indexed, ObjectPlan};
use super::reach::{Reached, Walker};
use crate::error::{Context, Result};
use crate::format::envelope::{ContainerKind, section};
use crate::format::object::{ObjectType, Storage};
use crate::format::pvk::{CdcRecipe, ObjectRecord};
use crate::gitcli::{Git, Incoming, PackOptions};
use crate::ids::Oid;
use crate::meta::FileRef;
use crate::objects::links::links;
use crate::objects::resolver::{Resolver, within};
use crate::pack::objects::build_pack;
use crate::repo::catalog::{Found, Origin};

pub(super) struct NewPack {
    pub file: FileRef,
    pub records: Vec<ObjectRecord>,
    pub recipes: Vec<CdcRecipe>,
}

pub(super) struct Written {
    pub live: Option<NewPack>,
    pub dead: Option<NewPack>,
}

/// The representation chosen for one object.
enum Pick {
    Git(usize, ObjectRecord),
    Chunked(usize, ObjectRecord),
}

/// Where an entry of source pack `source` goes in the new one: by kind, then
/// newest source first, keeping the order that source had.
fn place(record: &ObjectRecord, source: usize) -> (u8, Reverse<usize>, u64) {
    let rank = record.object_type.pack_rank();
    (rank, Reverse(source), record.data_offset)
}

/// A Git object while a delta pass can handle it, a recipe beyond that.
fn pick(copies: Copies, ceiling: u64) -> Option<Pick> {
    match (copies.git, copies.chunked) {
        (Some((at, git)), Some((other, chunked))) => Some(if git.resolved_size <= ceiling {
            Pick::Git(at, git)
        } else {
            Pick::Chunked(other, chunked)
        }),
        (Some((at, record)), None) => Some(Pick::Git(at, record)),
        (None, Some((at, record))) => Some(Pick::Chunked(at, record)),
        (None, None) => None,
    }
}

struct Contents {
    git: Vec<(Oid, Vec<u8>)>,
    largest: u64,
    /// Source packs holding the chosen Git copies.
    used: BTreeSet<usize>,
    recipes: Vec<CdcRecipe>,
}

pub(super) struct ObjectWriter<'a> {
    pub walker: &'a Walker<'a>,
    pub sources: &'a [Indexed],
    pub reached: &'a Reached,
    /// How many leading `sources` are chosen active packs whose trees were not
    /// walked during incremental compaction and should still supply path hints
    /// for delta clustering.
    pub hint_sources: usize,
    pub window: u64,
    pub depth: u64,
    pub memory: u64,
}

impl ObjectWriter<'_> {
    pub fn write(&self, plan: &ObjectPlan) -> Result<Written> {
        Ok(Written {
            live: self.build(&plan.live, self.hint_sources)?,
            dead: self.build(&plan.dead, 0)?,
        })
    }

    /// Reads file names out of the trees in `chosen` packs that incremental
    /// compaction did not walk, so `pack-objects` still groups versions of the
    /// same file in its delta window.
    fn tree_hints(&self, chosen_packs: usize) -> Result<HashMap<Oid, Vec<u8>>> {
        let mut hints = HashMap::new();
        if chosen_packs == 0 {
            return Ok(hints);
        }
        let repo = self.walker.objects.repo;
        let listing = Some(self.walker.objects.catalog.sources.listing.as_ref());
        let format = repo.format();
        let resolver = Resolver::default();
        for pack in &self.sources[..chosen_packs] {
            let container = repo.container(&pack.file, listing)?;
            let data = container.slice(section::GIT_PACK)?;
            let id = pack.file.id()?;
            for record in pack.records.iter() {
                if record.object_type != ObjectType::Tree || record.storage == Storage::CdcRecipe {
                    continue;
                }
                let resolved = resolver.resolve(id, within(data), record.data_offset, format)?;
                for link in links(ObjectType::Tree, &resolved.1, format)? {
                    if let Some(name) = link.name {
                        hints.entry(link.oid).or_insert(name);
                    }
                }
            }
        }
        Ok(hints)
    }

    fn contents(&self, objects: &BTreeMap<Oid, Copies>, chosen_packs: usize) -> Result<Contents> {
        let ceiling = self.walker.objects.repo.config.cdc.hard_text_ceiling;
        let mut contents = Contents {
            git: Vec::new(),
            largest: 0,
            used: BTreeSet::new(),
            recipes: Vec::new(),
        };
        let mut chosen = Vec::new();
        let mut need_tree_hints = false;
        for (&oid, &copies) in objects {
            match pick(copies, ceiling) {
                Some(Pick::Git(at, record)) => {
                    let hint = self.reached.get(&oid).and_then(|r| r.1.clone());
                    if hint.is_none()
                        && matches!(record.object_type, ObjectType::Blob | ObjectType::Tree)
                    {
                        need_tree_hints = true;
                    }
                    chosen.push((place(&record, at), oid, hint));
                    contents.largest = contents.largest.max(record.resolved_size);
                    contents.used.insert(at);
                }
                Some(Pick::Chunked(at, record)) => {
                    let found = Found {
                        pack: self.sources[at].file.clone(),
                        record,
                        origin: Origin::Active,
                    };
                    contents.recipes.push(self.walker.objects.recipe(&found)?);
                }
                None => {}
            }
        }
        let extra = if need_tree_hints && chosen_packs > 0 {
            self.tree_hints(chosen_packs)?
        } else {
            HashMap::new()
        };
        chosen.sort_by_key(|(place, _, _)| *place);
        contents.git = chosen
            .into_iter()
            .map(|(_, oid, hint)| {
                let name = hint
                    .or_else(|| extra.get(&oid).cloned())
                    .unwrap_or_default();
                (oid, name)
            })
            .collect();
        Ok(contents)
    }

    /// Installs the source packs one by one into a private repository, so that
    /// `pack-objects` looks for deltas across them.
    fn object_store(&self, scratch: &std::path::Path, used: &BTreeSet<usize>) -> Result<Git> {
        let repo = self.walker.objects.repo;
        let git = Git::init_scratch(&scratch.join("objects.git"), repo.format())?;
        let listing = Some(self.walker.objects.catalog.sources.listing.as_ref());
        repo.download_all(used.iter().map(|&at| &self.sources[at].file), listing)?;
        for &at in used {
            let container = repo.container(&self.sources[at].file, listing)?;
            let pack = container.slice(section::GIT_PACK)?;
            let incoming = Incoming {
                keep: "compaction",
                ..Incoming::default()
            };
            git.index_pack_stdin(&incoming, |sink: &mut dyn Write| {
                sink.write_all(pack).context("loading a source pack")
            })?;
        }
        Ok(git)
    }

    fn build(
        &self,
        objects: &BTreeMap<Oid, Copies>,
        chosen_packs: usize,
    ) -> Result<Option<NewPack>> {
        if objects.is_empty() {
            return Ok(None);
        }
        let repo = self.walker.objects.repo;
        let contents = self.contents(objects, chosen_packs)?;
        let scratch = repo.scratch()?;
        let packed = !contents.git.is_empty();
        let path = scratch.path().join("compacted.pack");
        if packed {
            let store = self.object_store(scratch.path(), &contents.used)?;
            let options = PackOptions {
                window: self.window,
                depth: self.depth,
                memory: self.memory,
                largest_object: contents.largest,
            };
            store.pack_objects(&contents.git, options, &path)?;
        }
        let built = build_pack(
            repo.cache.staging(),
            repo.format(),
            repo.env.random()?,
            packed.then_some(path.as_path()),
            contents.recipes.clone(),
        )?;
        let file = repo.upload_container(ContainerKind::Pack, built.container)?;
        Ok(Some(NewPack {
            file,
            records: built.records,
            recipes: contents.recipes,
        }))
    }
}
