//! Downloading and opening every referenced container.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::path::Path;

use super::Report;
use crate::backend::parallel;
use crate::digest::Digests;
use crate::error::{Context, Error, Result, corrupt};
use crate::format::bytes::SharedBytes;
use crate::format::envelope::{ContainerKind, section};
use crate::format::pvc::{ChunkRecord, decode_chunk_index};
use crate::format::pvk::{CdcRecipe, ObjectRecord, decode_object_index, decode_recipes};
use crate::format::reader::Container;
use crate::ids::ObjectFormat;
use crate::meta::FileRef;
use crate::repo::{RepoView, Repository};

pub(super) struct PackFile {
    pub file: FileRef,
    pub container: Container,
    pub records: Vec<ObjectRecord>,
    pub recipes: Vec<CdcRecipe>,
}

pub(super) struct ChunkFile {
    pub file: FileRef,
    pub container: Container,
    pub records: Vec<ChunkRecord>,
}

/// Containers that were present and intact, by path.
pub(super) struct Stored {
    pub packs: BTreeMap<String, PackFile>,
    pub chunk_packs: BTreeMap<String, ChunkFile>,
    pub layers: BTreeMap<String, Container>,
    _downloads: tempfile::TempDir,
}

/// Every file the effective manifest and live ops declare.
fn declared(view: &RepoView) -> BTreeSet<FileRef> {
    let m = &view.effective;
    let mut files: BTreeSet<FileRef> = m
        .active_packs
        .iter()
        .chain(&m.active_chunk_packs)
        .chain(&m.pack_index_layers)
        .chain(&m.chunk_index_layers)
        .chain(&m.history_dag_layers)
        .chain(m.quarantine_packs.iter().map(|q| &q.file))
        .cloned()
        .collect();
    files.extend(view.ops.live.iter().flat_map(|o| o.op.files().cloned()));
    files
}

/// Downloads `file` and checks every hash its envelope and declaration carry.
fn open(repo: &Repository, file: &FileRef, directory: &Path) -> Result<Container> {
    let local = directory.join(file.id()?.to_hex());
    let mut sink = File::create_new(&local).context("creating an audit copy")?;
    repo.backend().get(&file.path, None, &mut sink)?;
    drop(sink);
    let digests = Digests::of_reader(&mut File::open(&local)?)?;
    if digests.size != file.file_size || digests.blake3 != file.id()? {
        return corrupt("contents do not match the declared size and name");
    }
    let Some(kind) = file.kind() else {
        return corrupt("not a container path");
    };
    let container = Container::parse(SharedBytes::map(&local)?, kind)?;
    container.verify_all()?;
    if container.footer_hash() != file.footer_blake3 {
        return corrupt("footer differs from the declared one");
    }
    if container.object_format() != repo.format() {
        return corrupt("uses another object format");
    }
    Ok(container)
}

fn pack(file: FileRef, container: Container, format: ObjectFormat) -> Result<PackFile> {
    let records = decode_object_index(&container.section(section::PACK_OBJECT_INDEX)?, format)?;
    let recipes = decode_recipes(&container.section(section::CDC_RECIPES)?, format)?;
    Ok(PackFile {
        file,
        container,
        records,
        recipes,
    })
}

fn chunk_pack(file: FileRef, container: Container) -> Result<ChunkFile> {
    let records = decode_chunk_index(&container.section(section::CHUNK_INDEX)?)?;
    Ok(ChunkFile {
        file,
        container,
        records,
    })
}

impl Stored {
    pub fn load(repo: &Repository, view: &RepoView, report: &mut Report) -> Result<Stored> {
        let downloads = repo.scratch()?;
        let directory = downloads.path().to_path_buf();
        let mut stored = Stored {
            packs: BTreeMap::new(),
            chunk_packs: BTreeMap::new(),
            layers: BTreeMap::new(),
            _downloads: downloads,
        };
        let files: Vec<FileRef> = declared(view).into_iter().collect();
        let parallelism = repo.backend().parallelism();
        // Each failure belongs to its file; none stops the others.
        let opened = parallel::each(parallelism, &files, |file| Ok(open(repo, file, &directory)))?;
        for (file, container) in files.into_iter().zip(opened) {
            match container.and_then(|c| stored.add(repo, &file, c)) {
                Ok(()) => report.containers += 1,
                Err(e @ (Error::Integrity(_) | Error::Io(_))) => {
                    report.problem(format!("{}: {e}", file.path));
                }
                Err(e) => return Err(e),
            }
        }
        Ok(stored)
    }

    fn add(&mut self, repo: &Repository, file: &FileRef, container: Container) -> Result<()> {
        let path = file.path.clone();
        match file.kind() {
            Some(ContainerKind::Pack) => {
                let loaded = pack(file.clone(), container, repo.format())?;
                self.packs.insert(path, loaded);
            }
            Some(ContainerKind::ChunkPack) => {
                self.chunk_packs
                    .insert(path, chunk_pack(file.clone(), container)?);
            }
            _ => {
                self.layers.insert(path, container);
            }
        }
        Ok(())
    }
}
