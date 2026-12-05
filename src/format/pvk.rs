//! Section payloads of `.pvk` pack containers (SPEC §3.3).

use super::fanout::{decode_table, encode_fanout};
use super::object::{ObjectType, Storage};
use super::wire::Reader;
use crate::error::{Result, corrupt};
use crate::ids::{ContentId, ObjectFormat, Oid};

/// Fixed bytes of an object record after its id.
const OBJECT_TAIL: usize = 28;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ObjectRecord {
    pub oid: Oid,
    pub object_type: ObjectType,
    pub storage: Storage,
    pub flags: u16,
    /// Offset of the entry within `GIT_PACK`, or of the recipe within `CDC_RECIPES`.
    pub data_offset: u64,
    pub resolved_size: u64,
    /// Total stored length of the entry or recipe.
    pub compressed_size: u64,
}

impl ObjectRecord {
    /// Writes everything but the id.
    pub fn encode_tail(&self, out: &mut Vec<u8>) {
        out.push(self.object_type.code());
        out.push(self.storage.code());
        out.extend_from_slice(&self.flags.to_le_bytes());
        out.extend_from_slice(&self.data_offset.to_le_bytes());
        out.extend_from_slice(&self.resolved_size.to_le_bytes());
        out.extend_from_slice(&self.compressed_size.to_le_bytes());
    }

    pub fn decode_tail(oid: Oid, r: &mut Reader<'_>) -> Result<Self> {
        Ok(ObjectRecord {
            oid,
            object_type: ObjectType::from_code(r.u8()?)?,
            storage: Storage::from_code(r.u8()?)?,
            flags: r.u16()?,
            data_offset: r.u64()?,
            resolved_size: r.u64()?,
            compressed_size: r.u64()?,
        })
    }
}

/// `PACK_OBJECT_INDEX`. Records must have distinct ids.
pub fn encode_object_index(records: &mut [ObjectRecord]) -> Result<Vec<u8>> {
    records.sort_by_key(|a| a.oid);
    if records.windows(2).any(|w| w[0].oid == w[1].oid) {
        return corrupt("a pack would index one object twice");
    }
    let mut out = Vec::new();
    encode_fanout(records.iter().map(|r| r.oid.as_bytes()[0]), &mut out);
    for record in records.iter() {
        out.extend_from_slice(record.oid.as_bytes());
        record.encode_tail(&mut out);
    }
    Ok(out)
}

pub fn decode_object_index(data: &[u8], format: ObjectFormat) -> Result<Vec<ObjectRecord>> {
    decode_table(
        data,
        "pack object index",
        format.oid_len() + OBJECT_TAIL,
        |r| {
            let oid = r.oid(format)?;
            ObjectRecord::decode_tail(oid, r)
        },
        |record| record.oid.as_bytes(),
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChunkRef {
    pub id: ContentId,
    pub raw_len: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CdcRecipe {
    pub blob_oid: Oid,
    pub resolved_size: u64,
    pub flags: u32,
    pub chunks: Vec<ChunkRef>,
}

/// Location of one encoded recipe inside the `CDC_RECIPES` section.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Span {
    pub offset: u64,
    pub length: u64,
}

/// Encodes `CDC_RECIPES`, returning where each recipe landed (in sorted order).
pub fn encode_recipes(recipes: &mut [CdcRecipe]) -> Result<(Vec<u8>, Vec<Span>)> {
    recipes.sort_by_key(|a| a.blob_oid);
    if recipes.windows(2).any(|w| w[0].blob_oid == w[1].blob_oid) {
        return corrupt("a pack would hold two recipes for one blob");
    }
    let mut out = (recipes.len() as u64).to_le_bytes().to_vec();
    let mut spans = Vec::with_capacity(recipes.len());
    for recipe in recipes.iter() {
        let offset = out.len() as u64;
        out.extend_from_slice(recipe.blob_oid.as_bytes());
        out.extend_from_slice(&recipe.resolved_size.to_le_bytes());
        out.extend_from_slice(&(recipe.chunks.len() as u32).to_le_bytes());
        out.extend_from_slice(&recipe.flags.to_le_bytes());
        for chunk in &recipe.chunks {
            out.extend_from_slice(&chunk.id.0);
            out.extend_from_slice(&chunk.raw_len.to_le_bytes());
        }
        spans.push(Span {
            offset,
            length: out.len() as u64 - offset,
        });
    }
    Ok((out, spans))
}

pub fn decode_recipes(data: &[u8], format: ObjectFormat) -> Result<Vec<CdcRecipe>> {
    let mut r = Reader::new(data, "CDC recipes");
    let count = r.count(true, format.oid_len() + 16)?;
    let mut recipes: Vec<CdcRecipe> = Vec::with_capacity(count);
    for _ in 0..count {
        let recipe = decode_recipe(&mut r, format)?;
        if recipes
            .last()
            .is_some_and(|p| p.blob_oid >= recipe.blob_oid)
        {
            return corrupt("CDC recipes are not strictly sorted");
        }
        recipes.push(recipe);
    }
    r.finish()?;
    Ok(recipes)
}

fn decode_recipe(r: &mut Reader<'_>, format: ObjectFormat) -> Result<CdcRecipe> {
    let blob_oid = r.oid(format)?;
    let resolved_size = r.u64()?;
    let chunk_count = r.u32()? as usize;
    let flags = r.u32()?;
    if chunk_count
        .checked_mul(40)
        .is_none_or(|b| b > r.remaining())
    {
        return corrupt("CDC recipe declares more chunks than it holds");
    }
    let mut chunks = Vec::with_capacity(chunk_count);
    let mut total = 0u64;
    for _ in 0..chunk_count {
        let chunk = ChunkRef {
            id: r.content_id()?,
            raw_len: r.u64()?,
        };
        total = match total.checked_add(chunk.raw_len) {
            Some(total) => total,
            None => return corrupt("CDC recipe length overflows"),
        };
        chunks.push(chunk);
    }
    if total != resolved_size {
        return corrupt("CDC recipe chunk lengths do not add up to the blob size");
    }
    Ok(CdcRecipe {
        blob_oid,
        resolved_size,
        flags,
        chunks,
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommitParents {
    pub oid: Oid,
    pub committer_time: i64,
    pub parents: Vec<Oid>,
}

pub fn encode_commit_parents(commits: &mut [CommitParents]) -> Result<Vec<u8>> {
    commits.sort_by_key(|a| a.oid);
    if commits.windows(2).any(|w| w[0].oid == w[1].oid) {
        return corrupt("a pack would list one commit twice");
    }
    let mut out = (commits.len() as u64).to_le_bytes().to_vec();
    for commit in commits.iter() {
        out.extend_from_slice(commit.oid.as_bytes());
        out.extend_from_slice(&commit.committer_time.to_le_bytes());
        out.extend_from_slice(&(commit.parents.len() as u32).to_le_bytes());
        for parent in &commit.parents {
            out.extend_from_slice(parent.as_bytes());
        }
    }
    Ok(out)
}

pub fn decode_commit_parents(data: &[u8], format: ObjectFormat) -> Result<Vec<CommitParents>> {
    let oid_len = format.oid_len();
    let mut r = Reader::new(data, "commit parents");
    let count = r.count(true, oid_len + 12)?;
    let mut commits: Vec<CommitParents> = Vec::with_capacity(count);
    for _ in 0..count {
        let oid = r.oid(format)?;
        let committer_time = r.i64()?;
        let parent_count = r.count(false, oid_len)?;
        let parents = (0..parent_count)
            .map(|_| r.oid(format))
            .collect::<Result<Vec<_>>>()?;
        if commits.last().is_some_and(|p| p.oid >= oid) {
            return corrupt("commit parents are not strictly sorted");
        }
        commits.push(CommitParents {
            oid,
            committer_time,
            parents,
        });
    }
    r.finish()?;
    Ok(commits)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn oid(byte: u8) -> Oid {
        Oid::from_bytes(&[byte; 20]).unwrap()
    }

    fn record(byte: u8) -> ObjectRecord {
        ObjectRecord {
            oid: oid(byte),
            object_type: ObjectType::Blob,
            storage: Storage::GitFull,
            flags: 0,
            data_offset: 5 << 32,
            resolved_size: 6 << 32,
            compressed_size: 7,
        }
    }

    #[test]
    fn object_index_round_trips_offsets_beyond_four_gigabytes() {
        let mut records = vec![record(9), record(1)];
        let bytes = encode_object_index(&mut records).unwrap();
        assert_eq!(bytes.len(), 2048 + 2 * (20 + 28));
        assert_eq!(
            decode_object_index(&bytes, ObjectFormat::Sha1).unwrap(),
            records
        );
    }

    #[test]
    fn duplicate_objects_cannot_be_indexed() {
        assert!(encode_object_index(&mut [record(1), record(1)]).is_err());
    }

    #[test]
    fn recipes_round_trip_and_report_their_spans() {
        let chunk = ChunkRef {
            id: ContentId::of(b"x"),
            raw_len: 10,
        };
        let mut recipes = vec![CdcRecipe {
            blob_oid: oid(3),
            resolved_size: 20,
            flags: 0,
            chunks: vec![chunk, chunk],
        }];
        let (bytes, spans) = encode_recipes(&mut recipes).unwrap();
        assert_eq!(
            spans[0],
            Span {
                offset: 8,
                length: 20 + 16 + 80
            }
        );
        assert_eq!(decode_recipes(&bytes, ObjectFormat::Sha1).unwrap(), recipes);
    }

    #[test]
    fn a_recipe_whose_lengths_disagree_is_rejected() {
        let mut recipes = vec![CdcRecipe {
            blob_oid: oid(3),
            resolved_size: 99,
            flags: 0,
            chunks: vec![],
        }];
        let (bytes, _) = encode_recipes(&mut recipes).unwrap();
        assert!(decode_recipes(&bytes, ObjectFormat::Sha1).is_err());
    }

    #[test]
    fn commit_parents_round_trip_in_sha256() {
        let long = |b: u8| Oid::from_bytes(&[b; 32]).unwrap();
        let mut commits = vec![CommitParents {
            oid: long(2),
            committer_time: -5,
            parents: vec![long(3), long(4)],
        }];
        let bytes = encode_commit_parents(&mut commits).unwrap();
        assert_eq!(
            decode_commit_parents(&bytes, ObjectFormat::Sha256).unwrap(),
            commits
        );
    }
}
