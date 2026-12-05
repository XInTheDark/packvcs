//! Building `.pvc` chunk packs.

use std::collections::BTreeSet;
use std::io::Write;
use std::path::Path;

use crate::error::Result;
use crate::format::envelope::{ContainerKind, NONCE_LEN, section};
use crate::format::pvc::{ChunkRecord, Compression, encode_chunk_index};
use crate::format::writer::{BuiltContainer, ContainerWriter};
use crate::ids::{ContentId, ObjectFormat};

/// zstd is kept only if it saves at least 8 percent.
const KEEP_IF_BELOW_PERCENT: usize = 92;
const ZSTD_LEVEL: i32 = 1;

pub struct ChunkPackBuilder {
    writer: ContainerWriter,
    records: Vec<ChunkRecord>,
    seen: BTreeSet<ContentId>,
    offset: u64,
}

impl ChunkPackBuilder {
    /// A fresh random `nonce` keeps two uploads from sharing a name (issue A2).
    pub fn new(staging: &Path, format: ObjectFormat, nonce: [u8; NONCE_LEN]) -> Result<Self> {
        let mut writer = ContainerWriter::new(staging, ContainerKind::ChunkPack, format, nonce)?;
        writer.begin_section(section::CHUNK_DATA)?;
        Ok(ChunkPackBuilder {
            writer,
            records: Vec::new(),
            seen: BTreeSet::new(),
            offset: 0,
        })
    }

    pub fn contains(&self, id: ContentId) -> bool {
        self.seen.contains(&id)
    }

    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    /// Adds a raw chunk, compressing it when that pays off.
    pub fn add(&mut self, id: ContentId, raw: &[u8]) -> Result<()> {
        if self.contains(id) {
            return Ok(());
        }
        let compressed = zstd::bulk::compress(raw, ZSTD_LEVEL)?;
        let worthwhile = compressed.len() * 100 < raw.len() * KEEP_IF_BELOW_PERCENT;
        let (compression, stored) = if worthwhile {
            (Compression::Zstd, compressed.as_slice())
        } else {
            (Compression::None, raw)
        };
        self.append(id, compression, raw.len() as u64, stored)
    }

    /// Copies an already encoded chunk from another pack.
    pub fn copy(&mut self, record: &ChunkRecord, stored: &[u8]) -> Result<()> {
        if self.contains(record.id) {
            return Ok(());
        }
        self.append(record.id, record.compression, record.resolved_size, stored)
    }

    fn append(
        &mut self,
        id: ContentId,
        compression: Compression,
        resolved_size: u64,
        stored: &[u8],
    ) -> Result<()> {
        self.writer.write_all(stored)?;
        self.records.push(ChunkRecord {
            id,
            compression,
            flags: 0,
            data_offset: self.offset,
            resolved_size,
            compressed_size: stored.len() as u64,
        });
        self.offset += stored.len() as u64;
        self.seen.insert(id);
        Ok(())
    }

    /// The finished pack and its index, or `None` if nothing was added.
    pub fn finish(mut self) -> Result<Option<(BuiltContainer, Vec<ChunkRecord>)>> {
        if self.records.is_empty() {
            return Ok(None);
        }
        self.writer.end_section()?;
        let index = encode_chunk_index(&mut self.records)?;
        self.writer.section(section::CHUNK_INDEX, &index)?;
        Ok(Some((self.writer.finish()?, self.records)))
    }
}
