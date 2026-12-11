//! Internal structure of `.pvk` and `.pvc` files (SPEC §3.3).

use std::collections::{BTreeMap, BTreeSet};

use super::Report;
use super::load::{ChunkFile, PackFile, Stored};
use crate::error::{Result, corrupt};
use crate::format::envelope::section;
use crate::format::object::{ObjectType, Storage};
use crate::format::pvk::{ObjectRecord, decode_commit_parents, encode_recipes};
use crate::ids::ObjectFormat;
use crate::objects::links::commit_info;
use crate::objects::pack_entry::{self, EntryKind};
use crate::objects::resolver::{Resolver, within};
use crate::repo::Repository;
use crate::repo::{chunks::decode_chunk, objects::verify_object};

pub(super) fn check(repo: &Repository, stored: &Stored, report: &mut Report) {
    for (path, pack) in &stored.packs {
        let outcome = git_pack(pack, repo.format(), report).and_then(|()| recipes(pack));
        if let Err(e) = outcome {
            report.problem(format!("{path}: {e}"));
        }
    }
    for (path, pack) in &stored.chunk_packs {
        if let Err(e) = chunk_pack(pack, report) {
            report.problem(format!("{path}: {e}"));
        }
    }
}

/// Header, trailer, and that the index describes exactly the entries present.
fn frame(pack: &[u8], records: &[&ObjectRecord], format: ObjectFormat) -> Result<()> {
    let Some(end) = pack.len().checked_sub(format.oid_len()) else {
        return corrupt("git pack is too short");
    };
    if end < 12 || &pack[..4] != b"PACK" || pack[4..8] != 2u32.to_be_bytes() {
        return corrupt("git pack has a bad header");
    }
    let count = u32::from_be_bytes([pack[8], pack[9], pack[10], pack[11]]);
    if count as usize != records.len() {
        return corrupt("git pack and index disagree on the number of objects");
    }
    let mut hasher = gix_hash::hasher(format.kind());
    hasher.update(&pack[..end]);
    let trailer = hasher
        .try_finalize()
        .map_err(|e| crate::Error::Integrity(e.to_string()))?;
    if trailer.as_slice() != &pack[end..] {
        return corrupt("git pack checksum mismatch");
    }
    let mut next = 12u64;
    for record in records {
        if record.data_offset != next {
            return corrupt("index offsets do not tile the git pack");
        }
        next = next.saturating_add(record.compressed_size);
    }
    if next != end as u64 {
        return corrupt("index lengths do not tile the git pack");
    }
    Ok(())
}

fn git_pack(file: &PackFile, format: ObjectFormat, report: &mut Report) -> Result<()> {
    let pack = file.container.slice(section::GIT_PACK)?;
    let mut records: Vec<&ObjectRecord> = file
        .records
        .iter()
        .filter(|r| r.storage != Storage::CdcRecipe)
        .collect();
    records.sort_by_key(|r| r.data_offset);
    frame(pack, &records, format)?;
    let resolver = Resolver::default();
    let mut earlier = BTreeSet::new();
    let mut commits = BTreeMap::new();
    for record in records {
        let entry = pack_entry::parse(pack, record.data_offset, format)?;
        let storage = match entry.kind {
            EntryKind::Whole(_) => Storage::GitFull,
            EntryKind::Delta { base_offset } if earlier.contains(&base_offset) => {
                Storage::GitOfsDelta
            }
            EntryKind::Delta { .. } => return corrupt("delta base is not an earlier entry"),
        };
        earlier.insert(record.data_offset);
        let value = resolver.resolve(file.file.id()?, within(pack), record.data_offset, format)?;
        let (kind, data) = (value.0, &value.1);
        verify_object(record.oid, kind, data)?;
        let described = (record.storage, record.object_type, record.resolved_size);
        if described != (storage, kind, data.len() as u64) {
            return corrupt(format!("index misdescribes {}", record.oid));
        }
        if kind == ObjectType::Commit {
            commits.insert(record.oid, commit_info(data, format)?);
        }
        report.objects += 1;
    }
    let table = decode_commit_parents(&file.container.section(section::COMMIT_PARENTS)?, format)?;
    let agree = table.len() == commits.len()
        && table.iter().all(|row| {
            commits
                .get(&row.oid)
                .is_some_and(|c| c.parents == row.parents && c.committer_time == row.committer_time)
        });
    if !agree {
        return corrupt("commit parent table differs from the commits");
    }
    Ok(())
}

/// Recipes and `CdcRecipe` index records must correspond one to one.
fn recipes(file: &PackFile) -> Result<()> {
    let mut sorted = file.recipes.clone();
    let (_, spans) = encode_recipes(&mut sorted)?;
    let indexed: Vec<&ObjectRecord> = file
        .records
        .iter()
        .filter(|r| r.storage == Storage::CdcRecipe)
        .collect();
    let agree = indexed.len() == sorted.len()
        && indexed
            .iter()
            .zip(sorted.iter().zip(spans))
            .all(|(record, (recipe, span))| {
                record.oid == recipe.blob_oid
                    && record.object_type == ObjectType::Blob
                    && record.resolved_size == recipe.resolved_size
                    && (record.data_offset, record.compressed_size) == (span.offset, span.length)
            });
    if !agree {
        return corrupt("recipes differ from the object index");
    }
    Ok(())
}

fn chunk_pack(file: &ChunkFile, report: &mut Report) -> Result<()> {
    let data = file.container.slice(section::CHUNK_DATA)?;
    for record in &file.records {
        let end = record.data_offset.checked_add(record.compressed_size);
        let range = end.and_then(|end| {
            data.get(usize::try_from(record.data_offset).ok()?..usize::try_from(end).ok()?)
        });
        let Some(stored) = range else {
            return corrupt(format!("chunk {} lies outside the data", record.id));
        };
        decode_chunk(record, stored)?;
        report.chunks += 1;
    }
    Ok(())
}
