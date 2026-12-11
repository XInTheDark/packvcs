//! Reading chunks and putting chunked blobs back together.

use std::cell::RefCell;
use std::collections::HashMap;
use std::io::Write;
use std::rc::Rc;

use super::catalog::{ChunkCatalog, Found};
use super::ranges::SectionReader;
use super::remote::Repository;
use crate::error::{Context, Error, Result, corrupt};
use crate::format::envelope::section;
use crate::format::pvc::{ChunkRecord, Compression};
use crate::format::pvk::CdcRecipe;
use crate::format::reader::inflate_zstd;
use crate::ids::{ContentId, Oid};

/// Decompresses one chunk payload and verifies its id.
pub fn decode_chunk(record: &ChunkRecord, stored: &[u8]) -> Result<Vec<u8>> {
    let raw = match record.compression {
        Compression::None => stored.to_vec(),
        Compression::Zstd => inflate_zstd(stored, record.resolved_size)?,
    };
    if raw.len() as u64 != record.resolved_size || ContentId::of(&raw) != record.id {
        return corrupt(format!("chunk {} is damaged", record.id));
    }
    Ok(raw)
}

/// The `(offset, length)` ranges wanted from one chunk pack.
struct Wanted {
    /// Any chunk of the pack, to open it by.
    found: Found<ChunkRecord>,
    ranges: Vec<(u64, u64)>,
}

/// Stored chunks of the packs one view can see.
pub struct Chunks<'a> {
    repo: &'a Repository,
    pub catalog: &'a ChunkCatalog,
    open: RefCell<HashMap<String, Rc<SectionReader>>>,
}

impl<'a> Chunks<'a> {
    pub fn new(repo: &'a Repository, catalog: &'a ChunkCatalog) -> Self {
        Chunks {
            repo,
            catalog,
            open: RefCell::default(),
        }
    }

    fn pack(&self, found: &Found<ChunkRecord>) -> Result<Rc<SectionReader>> {
        if let Some(open) = self.open.borrow().get(&found.pack.path) {
            return Ok(open.clone());
        }
        let listing = self.catalog.sources.listing.clone();
        let reader = Rc::new(SectionReader::open(
            self.repo,
            &found.pack,
            section::CHUNK_DATA,
            listing,
        )?);
        self.open
            .borrow_mut()
            .insert(found.pack.path.clone(), reader.clone());
        Ok(reader)
    }

    /// The stored bytes of a located chunk.
    pub fn payload(&self, found: &Found<ChunkRecord>) -> Result<Vec<u8>> {
        let record = &found.record;
        let pack = self.pack(found)?;
        let bytes = pack.read(self.repo, record.data_offset, record.compressed_size)?;
        Ok(bytes.into_owned())
    }

    fn locate(&self, id: ContentId, blob: Oid) -> Result<Found<ChunkRecord>> {
        match self.catalog.locate(self.repo, id)? {
            Some(found) => Ok(found),
            None => corrupt(format!("chunk {id} of blob {blob} is in no pack")),
        }
    }

    /// Fetches the chunks of `recipes` ahead of reading them, in as few
    /// requests as their positions allow.
    pub fn prefetch<'r>(&self, recipes: impl IntoIterator<Item = &'r CdcRecipe>) -> Result<()> {
        let mut packs: HashMap<String, Wanted> = HashMap::new();
        for recipe in recipes {
            for chunk in &recipe.chunks {
                let found = self.locate(chunk.id, recipe.blob_oid)?;
                let range = (found.record.data_offset, found.record.compressed_size);
                let pack = packs.entry(found.pack.path.clone());
                pack.or_insert_with(|| Wanted {
                    found,
                    ranges: Vec::new(),
                })
                .ranges
                .push(range);
            }
        }
        let listing = Some(self.catalog.sources.listing.as_ref());
        let files = packs.values().map(|wanted| &wanted.found.pack);
        self.repo.download_small(files, listing)?;
        for wanted in packs.into_values() {
            self.pack(&wanted.found)?
                .prefetch(self.repo, wanted.ranges)?;
        }
        Ok(())
    }

    /// Streams a chunked blob into `sink`, verifying every chunk and the blob
    /// id.
    pub fn reassemble(&self, recipe: &CdcRecipe, sink: &mut dyn Write) -> Result<()> {
        let mut hasher = gix_hash::hasher(recipe.blob_oid.format().kind());
        hasher.update(format!("blob {}\0", recipe.resolved_size).as_bytes());
        for chunk in &recipe.chunks {
            let found = self.locate(chunk.id, recipe.blob_oid)?;
            let raw = decode_chunk(&found.record, &self.payload(&found)?)?;
            if raw.len() as u64 != chunk.raw_len {
                return corrupt(format!("chunk {} has an unexpected length", chunk.id));
            }
            hasher.update(&raw);
            sink.write_all(&raw).context("writing a reassembled blob")?;
        }
        let found = hasher
            .try_finalize()
            .map_err(|e| Error::Integrity(format!("blob {}: {e}", recipe.blob_oid)))?;
        if Oid::from(found) != recipe.blob_oid {
            return corrupt(format!(
                "reassembled blob does not hash to {}",
                recipe.blob_oid
            ));
        }
        Ok(())
    }
}
