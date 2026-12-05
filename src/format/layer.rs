//! `pidx` and `cidx` index layers: one index over several packs (SPEC §3.3).
//!
//! Each layer record is the pack-local record prefixed by the pack's position in
//! `LAYER_PACK_TABLE`: `oid, pack: u32, record tail`.

use super::fanout::{decode_table, encode_fanout};
use super::pvc::ChunkRecord;
use super::pvk::ObjectRecord;
use super::wire::Reader;
use crate::error::{Result, corrupt};
use crate::ids::{ContentId, ObjectFormat};

const PACK_ENTRY_LEN: usize = 80;
const OBJECT_TAIL: usize = 32;
const CHUNK_RECORD_LEN: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PackKind {
    Objects,
    Chunks,
}

impl PackKind {
    fn code(self) -> u8 {
        match self {
            PackKind::Objects => 0,
            PackKind::Chunks => 1,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PackEntry {
    pub id: ContentId,
    pub file_size: u64,
    pub footer_hash: ContentId,
}

pub fn encode_pack_table(packs: &[PackEntry], kind: PackKind) -> Vec<u8> {
    let mut out = Vec::with_capacity(packs.len() * PACK_ENTRY_LEN);
    for pack in packs {
        out.extend_from_slice(&pack.id.0);
        out.push(kind.code());
        out.extend_from_slice(&[0; 7]);
        out.extend_from_slice(&pack.file_size.to_le_bytes());
        out.extend_from_slice(&pack.footer_hash.0);
    }
    out
}

pub fn decode_pack_table(data: &[u8], kind: PackKind) -> Result<Vec<PackEntry>> {
    if !data.len().is_multiple_of(PACK_ENTRY_LEN) {
        return corrupt("layer pack table has a partial entry");
    }
    let mut r = Reader::new(data, "layer pack table");
    let mut packs = Vec::with_capacity(data.len() / PACK_ENTRY_LEN);
    while r.remaining() > 0 {
        let id = r.content_id()?;
        if r.u8()? != kind.code() {
            return corrupt("layer pack table mixes pack kinds");
        }
        r.take(7)?;
        packs.push(PackEntry {
            id,
            file_size: r.u64()?,
            footer_hash: r.content_id()?,
        });
    }
    Ok(packs)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Located<T> {
    /// Position in the layer's pack table.
    pub pack: u32,
    pub record: T,
}

/// Sorts by id and keeps the first location of any id held by several packs.
pub fn encode_object_layer(records: &mut Vec<Located<ObjectRecord>>) -> Vec<u8> {
    records.sort_by(|a, b| a.record.oid.cmp(&b.record.oid).then(a.pack.cmp(&b.pack)));
    records.dedup_by(|later, first| later.record.oid == first.record.oid);
    let mut out = Vec::new();
    encode_fanout(records.iter().map(|r| r.record.oid.as_bytes()[0]), &mut out);
    for located in records.iter() {
        out.extend_from_slice(located.record.oid.as_bytes());
        out.extend_from_slice(&located.pack.to_le_bytes());
        located.record.encode_tail(&mut out);
    }
    out
}

pub fn decode_object_layer(
    data: &[u8],
    format: ObjectFormat,
    packs: usize,
) -> Result<Vec<Located<ObjectRecord>>> {
    decode_table(
        data,
        "layer object index",
        format.oid_len() + OBJECT_TAIL,
        |r| {
            let oid = r.oid(format)?;
            let pack = checked_pack(r.u32()?, packs)?;
            let record = ObjectRecord::decode_tail(oid, r)?;
            Ok(Located { pack, record })
        },
        |located| located.record.oid.as_bytes(),
    )
}

pub fn encode_chunk_layer(records: &mut Vec<Located<ChunkRecord>>) -> Vec<u8> {
    records.sort_by(|a, b| a.record.id.cmp(&b.record.id).then(a.pack.cmp(&b.pack)));
    records.dedup_by(|later, first| later.record.id == first.record.id);
    let mut out = Vec::new();
    encode_fanout(records.iter().map(|r| r.record.id.0[0]), &mut out);
    for located in records.iter() {
        out.extend_from_slice(&located.record.id.0);
        out.extend_from_slice(&located.pack.to_le_bytes());
        located.record.encode_tail(&mut out);
    }
    out
}

pub fn decode_chunk_layer(data: &[u8], packs: usize) -> Result<Vec<Located<ChunkRecord>>> {
    decode_table(
        data,
        "layer chunk index",
        CHUNK_RECORD_LEN,
        |r| {
            let id = r.content_id()?;
            let pack = checked_pack(r.u32()?, packs)?;
            let record = ChunkRecord::decode_tail(id, r)?;
            Ok(Located { pack, record })
        },
        |located| located.record.id.0.as_slice(),
    )
}

fn checked_pack(pack: u32, packs: usize) -> Result<u32> {
    if pack as usize >= packs {
        return corrupt("layer record points past its pack table");
    }
    Ok(pack)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::format::object::{ObjectType, Storage};
    use crate::format::pvc::Compression;
    use crate::ids::Oid;

    fn object(pack: u32) -> Located<ObjectRecord> {
        Located {
            pack,
            record: ObjectRecord {
                oid: Oid::from_bytes(&[7; 20]).unwrap(),
                object_type: ObjectType::Tree,
                storage: Storage::GitOfsDelta,
                flags: 0,
                data_offset: 9 << 32,
                resolved_size: 1,
                compressed_size: 2,
            },
        }
    }

    #[test]
    fn record_sizes_match_the_specification() {
        let objects = encode_object_layer(&mut vec![object(0)]);
        assert_eq!(objects.len(), 2048 + 20 + OBJECT_TAIL);
        let mut chunks = vec![Located {
            pack: 0,
            record: ChunkRecord {
                id: ContentId::of(b"c"),
                compression: Compression::None,
                flags: 0,
                data_offset: 0,
                resolved_size: 1,
                compressed_size: 1,
            },
        }];
        let encoded = encode_chunk_layer(&mut chunks);
        assert_eq!(encoded.len(), 2048 + CHUNK_RECORD_LEN);
        assert_eq!(decode_chunk_layer(&encoded, 1).unwrap(), chunks);
    }

    #[test]
    fn an_object_in_two_packs_is_indexed_once() {
        let mut records = vec![object(1), object(0)];
        let bytes = encode_object_layer(&mut records);
        let decoded = decode_object_layer(&bytes, ObjectFormat::Sha1, 2).unwrap();
        assert_eq!(decoded, vec![object(0)]);
        assert!(decode_object_layer(&bytes, ObjectFormat::Sha1, 0).is_err());
    }

    #[test]
    fn pack_tables_use_eighty_byte_entries() {
        let packs = [PackEntry {
            id: ContentId::of(b"p"),
            file_size: 1 << 40,
            footer_hash: ContentId::of(b"f"),
        }];
        let bytes = encode_pack_table(&packs, PackKind::Objects);
        assert_eq!(bytes.len(), PACK_ENTRY_LEN);
        assert_eq!(decode_pack_table(&bytes, PackKind::Objects).unwrap(), packs);
        assert!(decode_pack_table(&bytes, PackKind::Chunks).is_err());
    }
}
