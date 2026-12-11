//! Turning a selection into staged containers (SPEC §2.6.3).

use std::io::{self, Read};

use super::select::Selection;
use crate::cdc::for_each_chunk;
use crate::error::{Error, Result, corrupt};
use crate::format::pvk::{CdcRecipe, ChunkRef};
use crate::format::writer::BuiltContainer;
use crate::gitcli::{BatchReader, Git, PackOptions};
use crate::ids::Oid;
use crate::pack::chunks::ChunkPackBuilder;
use crate::pack::objects::build_pack;
use crate::repo::catalog::ChunkCatalog;
use crate::repo::{RepoView, Repository};

#[derive(Default)]
pub(super) struct Payload {
    pub pack: Option<BuiltContainer>,
    pub chunk_pack: Option<BuiltContainer>,
}

pub(super) fn build(
    repo: &Repository,
    local: &Git,
    view: &RepoView,
    selection: &Selection,
) -> Result<Payload> {
    if selection.git_objects.is_empty() && selection.chunked.is_empty() {
        return Ok(Payload::default());
    }
    let scratch = repo.scratch()?;
    let (recipes, chunk_pack) = chunk_blobs(repo, local, view, &selection.chunked)?;
    let git_pack = scratch.path().join("push.pack");
    let policy = &view.state().policy.repack;
    let packed = !selection.git_objects.is_empty();
    if packed {
        let options = PackOptions {
            window: policy.push_delta_window,
            depth: policy.push_delta_depth,
            memory: policy.window_memory_bytes,
            largest_object: selection.largest_git,
        };
        local.pack_objects(&selection.git_objects, options, &git_pack)?;
    }
    let built = build_pack(
        repo.cache.staging(),
        repo.format(),
        repo.env.random()?,
        packed.then_some(git_pack.as_path()),
        recipes,
    )?;
    Ok(Payload {
        pack: Some(built.container),
        chunk_pack,
    })
}

/// Chunks each blob, bundling the chunks no compacted pack or earlier push
/// already holds (SPEC_ISSUES D2).
fn chunk_blobs(
    repo: &Repository,
    local: &Git,
    view: &RepoView,
    blobs: &[(Oid, u64)],
) -> Result<(Vec<CdcRecipe>, Option<BuiltContainer>)> {
    if blobs.is_empty() {
        return Ok((Vec::new(), None));
    }
    let stored = view.chunk_catalog();
    let mut builder =
        ChunkPackBuilder::new(repo.cache.staging(), repo.format(), repo.env.random()?)?;
    let mut reader = local.batch_reader()?;
    let mut recipes = Vec::with_capacity(blobs.len());
    for &(oid, _) in blobs {
        recipes.push(chunk_blob(repo, &mut reader, &stored, &mut builder, oid)?);
    }
    let built = builder.finish()?.map(|(container, _)| container);
    Ok((recipes, built))
}

fn chunk_blob(
    repo: &Repository,
    reader: &mut BatchReader,
    stored: &ChunkCatalog,
    builder: &mut ChunkPackBuilder,
    oid: Oid,
) -> Result<CdcRecipe> {
    reader.stream(oid, |info, content| {
        let mut hashed = Hashing::new(content, oid, info.size);
        let mut chunks = Vec::new();
        for_each_chunk(&mut hashed, &repo.config.cdc, |id, raw| {
            chunks.push(ChunkRef {
                id,
                raw_len: raw.len() as u64,
            });
            if !builder.contains(id) && stored.locate_kept(repo, id)?.is_none() {
                builder.add(id, raw)?;
            }
            Ok(())
        })?;
        hashed.verify()?;
        Ok(CdcRecipe {
            blob_oid: oid,
            resolved_size: info.size,
            flags: 0,
            chunks,
        })
    })
}

/// Hashes a blob while it is read, to catch a damaged local object.
struct Hashing<'a> {
    inner: &'a mut dyn Read,
    hasher: gix_hash::Hasher,
    expected: Oid,
    remaining: u64,
}

impl<'a> Hashing<'a> {
    fn new(inner: &'a mut dyn Read, expected: Oid, size: u64) -> Self {
        let mut hasher = gix_hash::hasher(expected.format().kind());
        hasher.update(format!("blob {size}\0").as_bytes());
        Hashing {
            inner,
            hasher,
            expected,
            remaining: size,
        }
    }

    fn verify(self) -> Result<()> {
        if self.remaining != 0 {
            return corrupt(format!("blob {} was read short", self.expected));
        }
        let found = self
            .hasher
            .try_finalize()
            .map_err(|e| Error::Integrity(e.to_string()))?;
        if Oid::from(found) != self.expected {
            return corrupt(format!("local blob {} is damaged", self.expected));
        }
        Ok(())
    }
}

impl Read for Hashing<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let read = self.inner.read(buf)?;
        self.hasher.update(&buf[..read]);
        self.remaining = self.remaining.saturating_sub(read as u64);
        Ok(read)
    }
}
