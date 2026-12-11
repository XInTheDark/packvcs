//! Reading objects and ancestry from a view's remote packs.

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::rc::Rc;
use std::sync::Arc;

use super::catalog::{Found, ObjectCatalog};
use super::ranges::SectionReader;
use super::remote::Repository;
use crate::error::{Result, corrupt};
use crate::format::envelope::section;
use crate::format::object::{ObjectType, Storage};
use crate::format::pvk::{
    CdcRecipe, CommitParents, ObjectRecord, decode_commit_parents, decode_recipes,
};
use crate::ids::{ContentId, Oid};
use crate::meta::FileRef;
use crate::objects::links::tag_target;
use crate::objects::resolver::Resolver;
use crate::objects::walk::ObjectProvider;
use crate::state::ancestry::Ancestry;

/// The `GIT_PACK` entries of one pack, found through its index.
pub struct PackEntries {
    pub id: ContentId,
    bytes: SectionReader,
    /// `(offset, length, oid)` of every entry, by offset.
    entries: Vec<(u64, u64, Oid)>,
}

impl PackEntries {
    fn span(&self, offset: u64) -> Result<(u64, u64, Oid)> {
        match self.entries.binary_search_by_key(&offset, |e| e.0) {
            Ok(at) => Ok(self.entries[at]),
            Err(_) => corrupt("a delta base is not an indexed entry"),
        }
    }

    /// The bytes of the entry at `offset`.
    pub fn entry(&self, repo: &Repository, offset: u64) -> Result<Cow<'_, [u8]>> {
        let (offset, length, _) = self.span(offset)?;
        self.bytes.read(repo, offset, length)
    }

    /// The object stored by the entry at `offset`.
    pub fn oid_at(&self, offset: u64) -> Result<Oid> {
        Ok(self.span(offset)?.2)
    }

    /// Fetches the `(offset, length)` ranges that are about to be read.
    pub fn prefetch(
        &self,
        repo: &Repository,
        ranges: impl IntoIterator<Item = (u64, u64)>,
    ) -> Result<()> {
        self.bytes.prefetch(repo, ranges)
    }
}

pub struct RemoteObjects<'a> {
    pub repo: &'a Repository,
    pub catalog: &'a ObjectCatalog,
    resolver: Resolver,
    packs: RefCell<HashMap<String, Rc<PackEntries>>>,
    commits: RefCell<HashMap<Oid, Rc<CommitParents>>>,
    loaded: RefCell<BTreeSet<String>>,
    recipes: RefCell<HashMap<String, Arc<Vec<CdcRecipe>>>>,
}

impl<'a> RemoteObjects<'a> {
    pub fn new(repo: &'a Repository, catalog: &'a ObjectCatalog) -> Self {
        RemoteObjects {
            repo,
            catalog,
            resolver: Resolver::default(),
            packs: RefCell::default(),
            commits: RefCell::default(),
            loaded: RefCell::default(),
            recipes: RefCell::default(),
        }
    }

    pub fn locate(&self, oid: Oid) -> Result<Option<Found<ObjectRecord>>> {
        self.catalog.locate(self.repo, oid)
    }

    /// The entries of a pack, opened once.
    pub fn entries(&self, pack: &FileRef) -> Result<Rc<PackEntries>> {
        if let Some(open) = self.packs.borrow().get(&pack.path) {
            return Ok(open.clone());
        }
        let listing = self.catalog.sources.listing.clone();
        let index = self.repo.pack_index(pack, Some(&listing))?;
        let mut entries: Vec<(u64, u64, Oid)> = index
            .iter()
            .filter(|r| r.storage != Storage::CdcRecipe)
            .map(|r| (r.data_offset, r.compressed_size, r.oid))
            .collect();
        entries.sort_unstable();
        let open = Rc::new(PackEntries {
            id: pack.id()?,
            bytes: SectionReader::open(self.repo, pack, section::GIT_PACK, listing)?,
            entries,
        });
        self.packs
            .borrow_mut()
            .insert(pack.path.clone(), open.clone());
        Ok(open)
    }

    /// Reads a Git-stored object and verifies that it hashes to `found`'s id.
    pub fn read_stored(&self, found: &Found<ObjectRecord>) -> Result<(ObjectType, Vec<u8>)> {
        if found.record.storage == Storage::CdcRecipe {
            return corrupt(format!("{} is chunked, not a pack entry", found.record.oid));
        }
        let pack = self.entries(&found.pack)?;
        let resolved = self.resolver.resolve(
            pack.id,
            |at| pack.entry(self.repo, at),
            found.record.data_offset,
            self.repo.format(),
        )?;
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

    fn load_commits(&self, found: &Found<ObjectRecord>) -> Result<()> {
        if !self.loaded.borrow_mut().insert(found.pack.path.clone()) {
            return Ok(());
        }
        let listing = Some(self.catalog.sources.listing.as_ref());
        let bytes = self
            .repo
            .section(&found.pack, section::COMMIT_PARENTS, listing)?;
        let mut commits = self.commits.borrow_mut();
        for commit in decode_commit_parents(&bytes, self.repo.format())? {
            commits.insert(commit.oid, Rc::new(commit));
        }
        Ok(())
    }

    /// Parents and committer time of a commit, read only from remote packs.
    /// `None` if `oid` is not a commit held there.
    pub fn commit(&self, oid: Oid) -> Result<Option<Rc<CommitParents>>> {
        if let Some(known) = self.commits.borrow().get(&oid) {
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
        self.load_commits(&found)?;
        Ok(self.commits.borrow().get(&oid).cloned())
    }

    /// Follows annotated tags down to what they name.
    pub fn peel(&self, mut oid: Oid) -> Result<Oid> {
        loop {
            if self.commits.borrow().contains_key(&oid) {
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
            let oid = self.peel(next)?;
            if seen.insert(oid)
                && let Some(commit) = self.commit(oid)?
            {
                queue.extend(commit.parents.iter().copied());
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
            if seen.insert(next)
                && let Some(commit) = self.commit(next)?
            {
                queue.extend(commit.parents.iter().copied());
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
