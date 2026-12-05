//! Section payloads of `.pvc` chunk packs (SPEC §3.3).

use super::fanout::{decode_table, encode_fanout};
use super::wire::Reader;
use crate::error::{Result, corrupt};
use crate::ids::ContentId;

const CHUNK_RECORD_LEN: usize = 60;
/// Fixed bytes of a chunk record after its id.
const CHUNK_TAIL: usize = CHUNK_RECORD_LEN - 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Compression {
    None,
    Zstd,
}

impl Compression {
    fn code(self) -> u8 {
        match self {
            Compression::None => 0,
            Compression::Zstd => 1,
        }
    }

    fn from_code(code: u8) -> Result<Self> {
        match code {
            0 => Ok(Compression::None),
            1 => Ok(Compression::Zstd),
            other => corrupt(format!("unknown chunk compression {other}")),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChunkRecord {
    /// BLAKE3 of the raw, uncompressed chunk.
    pub id: ContentId,
    pub compression: Compression,
    pub flags: u8,
    /// Offset within `CHUNK_DATA`.
    pub data_offset: u64,
    pub resolved_size: u64,
    pub compressed_size: u64,
}

impl ChunkRecord {
    pub fn encode_tail(&self, out: &mut Vec<u8>) {
        out.push(self.compression.code());
        out.push(self.flags);
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&self.data_offset.to_le_bytes());
        out.extend_from_slice(&self.resolved_size.to_le_bytes());
        out.extend_from_slice(&self.compressed_size.to_le_bytes());
    }

    pub fn decode_tail(id: ContentId, r: &mut Reader<'_>) -> Result<Self> {
        let compression = Compression::from_code(r.u8()?)?;
        let flags = r.u8()?;
        let _reserved = r.u16()?;
        Ok(ChunkRecord {
            id,
            compression,
            flags,
            data_offset: r.u64()?,
            resolved_size: r.u64()?,
            compressed_size: r.u64()?,
        })
    }
}

pub fn encode_chunk_index(records: &mut [ChunkRecord]) -> Result<Vec<u8>> {
    records.sort_by_key(|a| a.id);
    if records.windows(2).any(|w| w[0].id == w[1].id) {
        return corrupt("a chunk pack would index one chunk twice");
    }
    let mut out = Vec::new();
    encode_fanout(records.iter().map(|r| r.id.0[0]), &mut out);
    for record in records.iter() {
        out.extend_from_slice(&record.id.0);
        record.encode_tail(&mut out);
    }
    Ok(out)
}

pub fn decode_chunk_index(data: &[u8]) -> Result<Vec<ChunkRecord>> {
    decode_table(
        data,
        "chunk index",
        32 + CHUNK_TAIL,
        |r| {
            let id = r.content_id()?;
            ChunkRecord::decode_tail(id, r)
        },
        |record| record.id.0.as_slice(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunk_records_are_sixty_bytes_and_round_trip() {
        let mut records = vec![ChunkRecord {
            id: ContentId::of(b"c"),
            compression: Compression::Zstd,
            flags: 0,
            data_offset: 6 << 32,
            resolved_size: 100,
            compressed_size: 40,
        }];
        let bytes = encode_chunk_index(&mut records).unwrap();
        assert_eq!(bytes.len(), 2048 + CHUNK_RECORD_LEN);
        assert_eq!(decode_chunk_index(&bytes).unwrap(), records);
    }
}
