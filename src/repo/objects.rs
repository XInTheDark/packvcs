//! Reading objects, ancestry and chunked blobs from a view's remote packs.

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::io::Write;
use std::sync::Arc;

use super::catalog::{ChunkCatalog, Found, ObjectCatalog};
use super::remote::Repository;
use crate::error::{Context, Result, corrupt};
use crate::format::envelope::section;
use crate::format::object::{ObjectType, Storage};
use crate::format::pvc::{ChunkRecord, Compression};
use crate::format::pvk::{CdcRecipe, ObjectRecord, decode_commit_parents, decode_recipes};
use crate::format::reader::inflate_zstd;
use crate::ids::{ContentId, Oid};
use crate::objects::links::tag_target;
use crate::objects::resolver::Resolver;
use crate::objects::walk::ObjectProvider;
use crate::state::ancestry::Ancestry;

pub struct RemoteObjects<'a> {
    pub repo: &'a Repository,
    pub catalog: &'a ObjectCatalog,
    resolver: Resolver,
    parents: RefCell<HashMap<Oid, Vec<Oid>>>,
    loaded: RefCell<BTreeSet<String>>,
    recipes: RefCell<HashMap<String, Arc<Vec<CdcRecipe>>>>,
}

impl<'a> RemoteObjects<'a> {
    pub fn new(repo: &'a Repository, catalog: &'a ObjectCatalog) -> Self {
        RemoteObjects {
            repo,
            catalog,
            resolver: Resolver::default(),
            parents: RefCell::default(),
            loaded: RefCell::default(),
            recipes: RefCell::default(),
        }
    }

    pub fn locate(&self, oid: Oid) -> Result<Option<Found<ObjectRecord>>> {
        self.catalog.locate(self.repo, oid)
    }

    /// Reads a Git-stored object and verifies that it hashes to `found`'s id.
    pub fn read_stored(&self, found: &Found<ObjectRecord>) -> Result<(ObjectType, Vec<u8>)> {
        if found.record.storage == Storage::CdcRecipe {
            return corrupt(format!("{} is chunked, not a pack entry", found.record.oid));
        }
        let listing = Some(self.catalog.sources.listing.as_ref());
        let container = self.repo.container(&found.pack, listing)?;
        let pack = container.slice(section::GIT_PACK)?;
        let offset = found.record.data_offset;
        let resolved = self
            .resolver
            .resolve(found.pack.id()?, pack, offset, self.repo.format())?;
        let (kind, data) = (resolved.0, resolved.1.clone());
        verify_object(found.record.oid, kind, &data)?;
        Ok((kind, data))
    }

    fn pack_recipes(&self, found: &Found<ObjectRecord>) -> Result<Arc<Vec<CdcRecipe>>> {
        if let Some(known) = self.recipes.borrow().get(&found.pack.path) {
            return Ok(known.clone());
        }
        let listing = Some(self.catalog.sources.listing.as_ref());
        let bytes = self
            .repo
            .section(&found.pack, section::CDC_RECIPES, listing)?;
        let decoded = Arc::new(decode_recipes(&bytes, self.repo.format())?);
        self.recipes
            .borrow_mut()
            .insert(found.pack.path.clone(), decoded.clone());
        Ok(decoded)
    }

    pub fn recipe(&self, found: &Found<ObjectRecord>) -> Result<CdcRecipe> {
        let recipes = self.pack_recipes(found)?;
        match recipes.binary_search_by(|r| r.blob_oid.cmp(&found.record.oid)) {
            Ok(at) => Ok(recipes[at].clone()),
            Err(_) => corrupt(format!("{} lacks a recipe it indexes", found.pack.path)),
        }
    }

    fn load_parents(&self, found: &Found<ObjectRecord>) -> Result<()> {
        if !self.loaded.borrow_mut().insert(found.pack.path.clone()) {
            return Ok(());
        }
        let listing = Some(self.catalog.sources.listing.as_ref());
        let bytes = self
            .repo
            .section(&found.pack, section::COMMIT_PARENTS, listing)?;
        let mut parents = self.parents.borrow_mut();
        for commit in decode_commit_parents(&bytes, self.repo.format())? {
            parents.insert(commit.oid, commit.parents);
        }
        Ok(())
    }

    /// Parents of a commit, read only from remote packs.
    pub fn parents(&self, oid: Oid) -> Result<Option<Vec<Oid>>> {
        if let Some(known) = self.parents.borrow().get(&oid) {
            return Ok(Some(known.clone()));
        }
        let Some(found) = self.locate(oid)? else {
            self.repo.env.warn(format!(
                "commit {oid} is in no remote pack; treating it as unrelated"
            ));
            return Ok(None);
        };
        if found.record.object_type != ObjectType::Commit {
            return Ok(None);
        }
        self.load_parents(&found)?;
        Ok(self.parents.borrow().get(&oid).cloned())
    }

    /// Follows annotated tags down to what they name.
    pub fn peel(&self, mut oid: Oid) -> Result<Oid> {
        loop {
            if self.parents.borrow().contains_key(&oid) {
                return Ok(oid);
            }
            match self.locate(oid)? {
                Some(found) if found.record.object_type == ObjectType::Tag => {
                    let (_, data) = self.read_stored(&found)?;
                    oid = tag_target(&data, self.repo.format())?;
                }
                _ => return Ok(oid),
            }
        }
    }

    /// Every commit reachable from `tips`, read from parent tables alone.
    pub fn commit_closure(&self, tips: impl IntoIterator<Item = Oid>) -> Result<HashSet<Oid>> {
        let mut queue: VecDeque<Oid> = tips.into_iter().collect();
        let mut seen = HashSet::new();
        while let Some(next) = queue.pop_front() {
            let commit = self.peel(next)?;
            if seen.insert(commit) {
                queue.extend(self.parents(commit)?.into_iter().flatten());
            }
        }
        Ok(seen)
    }
}

impl Ancestry for RemoteObjects<'_> {
    fn is_ancestor(&self, ancestor: Oid, descendant: Oid) -> Result<bool> {
        let target = self.peel(ancestor)?;
        let mut queue = VecDeque::from([self.peel(descendant)?]);
        let mut seen = HashSet::new();
        while let Some(next) = queue.pop_front() {
            if next == target {
                return Ok(true);
            }
            if seen.insert(next) {
                queue.extend(self.parents(next)?.into_iter().flatten());
            }
        }
        Ok(false)
    }
}

impl ObjectProvider for RemoteObjects<'_> {
    fn object_type(&self, oid: Oid) -> Result<Option<ObjectType>> {
        Ok(self.locate(oid)?.map(|f| f.record.object_type))
    }

    fn read(&self, oid: Oid) -> Result<Vec<u8>> {
        let Some(found) = self.locate(oid)? else {
            return corrupt(format!("object {oid} disappeared from the catalog"));
        };
        Ok(self.read_stored(&found)?.1)
    }
}

/// Checks that content hashes to the id it is filed under.
pub fn verify_object(oid: Oid, kind: ObjectType, data: &[u8]) -> Result<()> {
    let mut hasher = gix_hash::hasher(oid.format().kind());
    hasher.update(format!("{} {}\0", kind.name(), data.len()).as_bytes());
    hasher.update(data);
    let found = hasher
        .try_finalize()
        .map_err(|e| crate::Error::Integrity(format!("object {oid}: {e}")))?;
    if Oid::from(found) != oid {
        return corrupt(format!("object {oid} does not hash to its id"));
    }
    Ok(())
}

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

/// The stored bytes of a located chunk.
pub fn chunk_payload(
    repo: &Repository,
    catalog: &ChunkCatalog,
    found: &Found<ChunkRecord>,
) -> Result<Vec<u8>> {
    let listing = Some(catalog.sources.listing.as_ref());
    let container = repo.container(&found.pack, listing)?;
    let data = container.slice(section::CHUNK_DATA)?;
    let start = usize::try_from(found.record.data_offset).unwrap_or(usize::MAX);
    let length = usize::try_from(found.record.compressed_size).unwrap_or(usize::MAX);
    match start
        .checked_add(length)
        .and_then(|end| data.get(start..end))
    {
        Some(bytes) => Ok(bytes.to_vec()),
        None => corrupt(format!("{}: chunk lies outside the data", found.pack.path)),
    }
}

/// Streams a chunked blob into `sink`, verifying every chunk and the blob id.
pub fn reassemble(
    repo: &Repository,
    chunks: &ChunkCatalog,
    recipe: &CdcRecipe,
    sink: &mut dyn Write,
) -> Result<()> {
    let mut hasher = gix_hash::hasher(recipe.blob_oid.format().kind());
    hasher.update(format!("blob {}\0", recipe.resolved_size).as_bytes());
    for chunk in &recipe.chunks {
        let Some(found) = chunks.locate(repo, chunk.id)? else {
            return corrupt(format!(
                "chunk {} of blob {} is in no pack",
                chunk.id, recipe.blob_oid
            ));
        };
        let raw = decode_chunk(&found.record, &chunk_payload(repo, chunks, &found)?)?;
        if raw.len() as u64 != chunk.raw_len {
            return corrupt(format!("chunk {} has an unexpected length", chunk.id));
        }
        hasher.update(&raw);
        sink.write_all(&raw).context("writing a reassembled blob")?;
    }
    let found = hasher
        .try_finalize()
        .map_err(|e| crate::Error::Integrity(format!("blob {}: {e}", recipe.blob_oid)))?;
    if Oid::from(found) != recipe.blob_oid {
        return corrupt(format!(
            "reassembled blob does not hash to {}",
            recipe.blob_oid
        ));
    }
    Ok(())
}
