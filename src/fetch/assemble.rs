//! Writing one pack stream out of whole packs and single objects, with every
//! object appearing once (SPEC §2.7). A delta whose base git already has stays
//! a delta, naming it by id; `index-pack --fix-thin` completes the pack.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::io::{self, Write};
use std::sync::Arc;

use flate2::Compression;
use flate2::write::ZlibEncoder;

use super::plan::Plan;
use crate::error::{Context, Error, Result, corrupt};
use crate::format::envelope::section;
use crate::format::object::{ObjectType, Storage};
use crate::format::pvk::ObjectRecord;
use crate::format::reader::Container;
use crate::gitcli::BatchReader;
use crate::ids::Oid;
use crate::objects::pack_entry::{self, EntryKind, OFS_DELTA, REF_DELTA};
use crate::repo::catalog::Found;
use crate::repo::chunks::Chunks;
use crate::repo::objects::RemoteObjects;
use crate::repo::{RepoView, Repository};

const PACK_HEADER_LEN: u64 = 12;

/// One source pack with its entries in file order.
struct Source {
    container: Arc<Container>,
    /// Each entry and whether this occurrence is the one written.
    entries: Vec<(ObjectRecord, bool)>,
}

pub(super) struct Assembly<'a> {
    repo: &'a Repository,
    objects: &'a RemoteObjects<'a>,
    chunks: &'a Chunks<'a>,
    presence: &'a RefCell<BatchReader>,
    sources: Vec<Source>,
    /// Grouped by pack and in file order, so that bases come before deltas.
    singles: Vec<Found<ObjectRecord>>,
}

impl<'a> Assembly<'a> {
    pub fn new(
        repo: &'a Repository,
        view: &'a RepoView,
        objects: &'a RemoteObjects<'a>,
        chunks: &'a Chunks<'a>,
        presence: &'a RefCell<BatchReader>,
        plan: Plan,
    ) -> Result<Self> {
        let listing = Some(view.listing.as_ref());
        repo.download_all(&plan.packs, listing)?;
        let mut seen = HashSet::new();
        let mut sources = Vec::with_capacity(plan.packs.len());
        for pack in &plan.packs {
            let mut records: Vec<ObjectRecord> = repo
                .pack_index(pack, listing)?
                .iter()
                .filter(|r| r.storage != Storage::CdcRecipe)
                .copied()
                .collect();
            records.sort_by_key(|r| r.data_offset);
            sources.push(Source {
                container: repo.container(pack, listing)?,
                entries: records
                    .into_iter()
                    .map(|r| (r, seen.insert(r.oid)))
                    .collect(),
            });
        }
        let mut singles: Vec<_> = plan
            .objects
            .into_iter()
            .filter(|f| seen.insert(f.record.oid))
            .collect();
        singles.sort_by(|a, b| {
            let key = |f: &Found<ObjectRecord>| f.record.data_offset;
            a.pack.path.cmp(&b.pack.path).then(key(a).cmp(&key(b)))
        });
        Ok(Assembly {
            repo,
            objects,
            chunks,
            presence,
            sources,
            singles,
        })
    }

    pub fn object_count(&self) -> usize {
        let packed: usize = self
            .sources
            .iter()
            .map(|s| s.entries.iter().filter(|(_, write)| *write).count())
            .sum();
        packed + self.singles.len()
    }

    /// Whether the stream may leave delta bases out.
    pub fn thin(&self) -> bool {
        !self.singles.is_empty()
    }

    /// A lone pack with nothing to add or drop can be piped as it is.
    fn verbatim(&self) -> Option<&Source> {
        let [only] = &self.sources[..] else {
            return None;
        };
        let whole = self.singles.is_empty() && only.entries.iter().all(|(_, write)| *write);
        whole.then_some(only)
    }

    pub fn write_to(&self, sink: &mut dyn Write) -> Result<()> {
        if let Some(only) = self.verbatim() {
            return sink
                .write_all(only.container.slice(section::GIT_PACK)?)
                .context("streaming a pack to git");
        }
        let count = u32::try_from(self.object_count())
            .map_err(|_| Error::Io("too many objects for one pack".into()))?;
        let mut out = PackStream::new(sink, self.repo.format().kind());
        out.write_all(b"PACK\0\0\0\x02")?;
        out.write_all(&count.to_be_bytes())?;
        let mut written: HashMap<Oid, u64> = HashMap::new();
        for source in &self.sources {
            copy_entries(&mut out, source, &mut written, self.repo)?;
        }
        self.write_singles(&mut out, &mut written)?;
        out.finish()
    }

    /// Asks for everything the single objects need before reading any of it.
    fn prefetch(&self) -> Result<()> {
        let mut recipes = Vec::new();
        for group in self.singles.chunk_by(|a, b| a.pack.path == b.pack.path) {
            let entries: Vec<_> = group
                .iter()
                .filter(|f| f.record.storage != Storage::CdcRecipe)
                .map(|f| (f.record.data_offset, f.record.compressed_size))
                .collect();
            if !entries.is_empty() {
                let pack = self.objects.entries(&group[0].pack)?;
                pack.prefetch(self.repo, entries)?;
            }
            for found in group {
                if found.record.storage == Storage::CdcRecipe {
                    recipes.push(self.objects.recipe(found)?);
                }
            }
        }
        self.chunks.prefetch(&recipes)
    }

    fn write_singles(
        &self,
        out: &mut PackStream<'_>,
        written: &mut HashMap<Oid, u64>,
    ) -> Result<()> {
        self.prefetch()?;
        for found in &self.singles {
            let at = out.position;
            if found.record.storage == Storage::CdcRecipe {
                self.write_blob(out, found)?;
            } else {
                self.write_entry(out, found, written)?;
            }
            written.insert(found.record.oid, at);
        }
        Ok(())
    }

    /// Copies one entry. A delta stays one if its base is already in the stream
    /// or in the repository, and is written out in full otherwise.
    fn write_entry(
        &self,
        out: &mut PackStream<'_>,
        found: &Found<ObjectRecord>,
        written: &HashMap<Oid, u64>,
    ) -> Result<()> {
        let pack = self.objects.entries(&found.pack)?;
        let offset = found.record.data_offset;
        let bytes = pack.entry(self.repo, offset)?;
        let entry = pack_entry::parse_entry(&bytes, offset, self.repo.format())?;
        let EntryKind::Delta { base_offset } = entry.kind else {
            out.write_all(&bytes)?;
            return Ok(());
        };
        let base = pack.oid_at(base_offset)?;
        let header = match written.get(&base) {
            Some(&earlier) => {
                let mut header = pack_entry::encode_header(OFS_DELTA, entry.data_size);
                header.extend(pack_entry::encode_distance(out.position - earlier));
                header
            }
            None if self.presence.borrow_mut().info(base)?.is_some() => {
                let mut header = pack_entry::encode_header(REF_DELTA, entry.data_size);
                header.extend_from_slice(base.as_bytes());
                header
            }
            None => return self.write_whole(out, found),
        };
        out.write_all(&header)?;
        let Some(data) = bytes.get(entry.header_len as usize..) else {
            return corrupt(format!("entry of {} is truncated", found.record.oid));
        };
        out.write_all(data)?;
        Ok(())
    }

    fn write_whole(&self, out: &mut PackStream<'_>, found: &Found<ObjectRecord>) -> Result<()> {
        let (kind, data) = self.objects.read_stored(found)?;
        out.write_all(&pack_entry::encode_header(kind.code(), data.len() as u64))?;
        let mut encoder = ZlibEncoder::new(out, Compression::default());
        encoder.write_all(&data)?;
        encoder.finish()?;
        Ok(())
    }

    fn write_blob(&self, out: &mut PackStream<'_>, found: &Found<ObjectRecord>) -> Result<()> {
        let recipe = self.objects.recipe(found)?;
        out.write_all(&pack_entry::encode_header(
            ObjectType::Blob.code(),
            recipe.resolved_size,
        ))?;
        let mut encoder = ZlibEncoder::new(out, Compression::fast());
        self.chunks.reassemble(&recipe, &mut encoder)?;
        encoder.finish()?;
        Ok(())
    }
}

/// Copies a pack's entries, re-measuring delta distances. A skipped duplicate
/// is stood in for by its first copy, so deltas against it stay valid.
fn copy_entries(
    out: &mut PackStream<'_>,
    source: &Source,
    written: &mut HashMap<Oid, u64>,
    repo: &Repository,
) -> Result<()> {
    let pack = source.container.slice(section::GIT_PACK)?;
    let mut moved: HashMap<u64, u64> = HashMap::new();
    for (record, write) in &source.entries {
        if !write {
            let Some(&first) = written.get(&record.oid) else {
                return corrupt("a duplicate precedes its first copy");
            };
            moved.insert(record.data_offset, first);
            continue;
        }
        let at = out.position;
        moved.insert(record.data_offset, at);
        written.insert(record.oid, at);
        let entry = pack_entry::parse(pack, record.data_offset, repo.format())?;
        let end = record.data_offset.checked_add(record.compressed_size);
        let Some(end) = end.filter(|e| *e <= pack.len() as u64) else {
            return corrupt(format!("entry of {} lies outside its pack", record.oid));
        };
        let mut from = record.data_offset;
        if let EntryKind::Delta { base_offset } = entry.kind {
            let Some(&base) = moved.get(&base_offset) else {
                return corrupt("delta base was not indexed");
            };
            out.write_all(&pack_entry::encode_header(OFS_DELTA, entry.data_size))?;
            out.write_all(&pack_entry::encode_distance(at - base))?;
            from += entry.header_len;
        }
        out.write_all(&pack[from as usize..end as usize])?;
    }
    Ok(())
}

/// Counts and hashes the pack as it is written.
struct PackStream<'a> {
    sink: &'a mut dyn Write,
    hasher: gix_hash::Hasher,
    position: u64,
}

impl<'a> PackStream<'a> {
    fn new(sink: &'a mut dyn Write, kind: gix_hash::Kind) -> Self {
        PackStream {
            sink,
            hasher: gix_hash::hasher(kind),
            position: 0,
        }
    }

    fn finish(self) -> Result<()> {
        debug_assert!(self.position >= PACK_HEADER_LEN);
        let trailer = self
            .hasher
            .try_finalize()
            .map_err(|e| Error::Integrity(e.to_string()))?;
        self.sink
            .write_all(trailer.as_slice())
            .context("finishing the pack")
    }
}

impl Write for PackStream<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let written = self.sink.write(buf)?;
        self.hasher.update(&buf[..written]);
        self.position += written as u64;
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.sink.flush()
    }
}
