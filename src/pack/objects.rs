//! Building `.pvk` packs around a Git pack and any chunk recipes.

use std::collections::HashMap;
use std::io::Write;
use std::path::Path;

use crate::error::{Context, Result, corrupt};
use crate::format::bytes::SharedBytes;
use crate::format::envelope::{ContainerKind, NONCE_LEN, section};
use crate::format::object::{ObjectType, Storage};
use crate::format::pvk::{
    CdcRecipe, CommitParents, ObjectRecord, encode_commit_parents, encode_object_index,
    encode_recipes,
};
use crate::format::writer::{BuiltContainer, ContainerWriter};
use crate::gitcli::index_pack_file;
use crate::ids::{ContentId, ObjectFormat, Oid};
use crate::objects::delta::delta_sizes;
use crate::objects::links::commit_info;
use crate::objects::pack_entry::{self, EntryKind};
use crate::objects::resolver::{Resolver, within};

/// A Git pack of no objects.
pub fn empty_git_pack(format: ObjectFormat) -> Result<Vec<u8>> {
    let mut pack = b"PACK\0\0\0\x02\0\0\0\0".to_vec();
    let mut hasher = gix_hash::hasher(format.kind());
    hasher.update(&pack);
    let trailer = hasher
        .try_finalize()
        .map_err(|e| crate::Error::Integrity(e.to_string()))?;
    pack.extend_from_slice(trailer.as_slice());
    Ok(pack)
}

pub struct BuiltPack {
    pub container: BuiltContainer,
    pub records: Vec<ObjectRecord>,
}

/// Wraps a pack written by `git pack-objects` (or no pack) and recipes into one
/// self-describing container. A fresh random `nonce` keeps two uploads of the
/// same content from sharing a name (issue A2).
pub fn build_pack(
    staging: &Path,
    format: ObjectFormat,
    nonce: [u8; NONCE_LEN],
    git_pack: Option<&Path>,
    mut recipes: Vec<CdcRecipe>,
) -> Result<BuiltPack> {
    let pack = match git_pack {
        Some(path) => SharedBytes::map(path)?,
        None => SharedBytes::from(empty_git_pack(format)?),
    };
    let (mut records, mut commits) = match git_pack {
        Some(path) => describe_pack(path, &pack, format)?,
        None => (Vec::new(), Vec::new()),
    };
    let (recipe_bytes, spans) = encode_recipes(&mut recipes)?;
    records.extend(
        recipes
            .iter()
            .zip(spans)
            .map(|(recipe, span)| ObjectRecord {
                oid: recipe.blob_oid,
                object_type: ObjectType::Blob,
                storage: Storage::CdcRecipe,
                flags: 0,
                data_offset: span.offset,
                resolved_size: recipe.resolved_size,
                compressed_size: span.length,
            }),
    );
    let index = encode_object_index(&mut records)?;
    let parents = encode_commit_parents(&mut commits)?;
    let mut writer = ContainerWriter::new(staging, ContainerKind::Pack, format, nonce)?;
    writer.begin_section(section::GIT_PACK)?;
    writer.write_all(&pack).context("writing a pack")?;
    writer.end_section()?;
    writer.section(section::CDC_RECIPES, &recipe_bytes)?;
    writer.section(section::PACK_OBJECT_INDEX, &index)?;
    // Last, so that a suffix read of a large pack stays small.
    writer.section(section::COMMIT_PARENTS, &parents)?;
    Ok(BuiltPack {
        container: writer.finish()?,
        records,
    })
}

/// Entry offsets of a Git pack, in file order, from the index git writes for it.
fn entry_offsets(path: &Path, format: ObjectFormat) -> Result<Vec<(u64, Oid)>> {
    let index_path = index_pack_file(path, format)?;
    let index = gix_pack::index::File::at(&index_path, format.kind())
        .map_err(|e| crate::Error::Integrity(format!("unreadable pack index: {e}")))?;
    let mut entries: Vec<(u64, Oid)> = index
        .iter()
        .map(|e| (e.pack_offset, Oid::from(e.oid)))
        .collect();
    entries.sort();
    std::fs::remove_file(&index_path).ok();
    Ok(entries)
}

fn describe_pack(
    path: &Path,
    pack: &[u8],
    format: ObjectFormat,
) -> Result<(Vec<ObjectRecord>, Vec<CommitParents>)> {
    let entries = entry_offsets(path, format)?;
    let Some(end) = (pack.len() as u64).checked_sub(format.oid_len() as u64) else {
        return corrupt("git pack is shorter than its checksum");
    };
    let mut types: HashMap<u64, ObjectType> = HashMap::new();
    let mut records = Vec::with_capacity(entries.len());
    let mut commits = Vec::new();
    // Commits may be deltas of one another, so bases are worth keeping.
    let resolver = Resolver::default();
    // Never read back: it only keys this pack in the resolver.
    let this = ContentId::of(path.as_os_str().as_encoded_bytes());
    for (at, &(offset, oid)) in entries.iter().enumerate() {
        let next = entries.get(at + 1).map_or(end, |e| e.0);
        let entry = pack_entry::parse(pack, offset, format)?;
        // Bases precede their deltas, so their type is already known.
        let (object_type, storage, resolved_size) = match entry.kind {
            EntryKind::Whole(kind) => (kind, Storage::GitFull, entry.data_size),
            EntryKind::Delta { base_offset } => {
                let Some(&kind) = types.get(&base_offset) else {
                    return corrupt("delta base is not an earlier entry");
                };
                let delta = pack_entry::inflate(pack, offset, &entry)?;
                (kind, Storage::GitOfsDelta, delta_sizes(&delta)?.1)
            }
        };
        types.insert(offset, object_type);
        records.push(ObjectRecord {
            oid,
            object_type,
            storage,
            flags: 0,
            data_offset: offset,
            resolved_size,
            compressed_size: next.saturating_sub(offset),
        });
        if object_type == ObjectType::Commit {
            let data = resolver.resolve(this, within(pack), offset, format)?;
            commits.push(describe_commit(&data.1, oid, format)?);
        }
    }
    Ok((records, commits))
}

fn describe_commit(data: &[u8], oid: Oid, format: ObjectFormat) -> Result<CommitParents> {
    let info = commit_info(data, format)?;
    Ok(CommitParents {
        oid,
        committer_time: info.committer_time,
        parents: info.parents,
    })
}
