//! The container envelope shared by `.pvk`, `.pvc` and `.pvx` files (SPEC §3.2).

use super::wire::Reader;
use crate::error::{Result, corrupt};
use crate::ids::{ContentId, ObjectFormat};

pub const HEADER_LEN: u64 = 64;
pub const SECTION_ENTRY_LEN: u64 = 56;
pub const FOOTER_LEN: u64 = 96;
pub const VERSION: u16 = 1;
pub const FLAG_ZSTD: u32 = 1;
/// No container kind defines more sections than this.
pub const MAX_SECTIONS: u32 = 16;
pub const NONCE_LEN: usize = 16;

pub mod section {
    pub const GIT_PACK: u32 = 0x01;
    pub const CDC_RECIPES: u32 = 0x02;
    pub const COMMIT_PARENTS: u32 = 0x03;
    pub const PACK_OBJECT_INDEX: u32 = 0x04;
    pub const CHUNK_DATA: u32 = 0x10;
    pub const CHUNK_INDEX: u32 = 0x11;
    pub const LAYER_PACK_TABLE: u32 = 0x20;
    pub const LAYER_OBJECT_INDEX: u32 = 0x21;
    pub const LAYER_CHUNK_INDEX: u32 = 0x22;
    pub const LAYER_OP_DAG: u32 = 0x24;
    pub const LAYER_MANIFEST_DAG: u32 = 0x25;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ContainerKind {
    Pack,
    ChunkPack,
    ObjectLayer,
    ChunkLayer,
    DagLayer,
}

impl ContainerKind {
    pub fn magic(self) -> &'static [u8; 8] {
        match self {
            ContainerKind::Pack => b"PVKPACK\0",
            ContainerKind::ChunkPack => b"PVCHUNK\0",
            _ => b"PVXINDX\0",
        }
    }

    pub fn footer_magic(self) -> &'static [u8; 8] {
        match self {
            ContainerKind::Pack => b"PVKEND01",
            ContainerKind::ChunkPack => b"PVCEND01",
            _ => b"PVXEND01",
        }
    }

    pub fn subtype(self) -> u8 {
        match self {
            ContainerKind::Pack | ContainerKind::ChunkPack => 0,
            ContainerKind::ObjectLayer => 1,
            ContainerKind::ChunkLayer => 2,
            ContainerKind::DagLayer => 3,
        }
    }

    fn from_header(magic: &[u8; 8], subtype: u8) -> Result<Self> {
        let all = [
            ContainerKind::Pack,
            ContainerKind::ChunkPack,
            ContainerKind::ObjectLayer,
            ContainerKind::ChunkLayer,
            ContainerKind::DagLayer,
        ];
        match all
            .into_iter()
            .find(|k| k.magic() == magic && k.subtype() == subtype)
        {
            Some(kind) => Ok(kind),
            None => corrupt("unrecognized container magic or subtype"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Header {
    pub kind: ContainerKind,
    pub object_format: ObjectFormat,
    pub section_count: u32,
    pub section_table_offset: u64,
    pub total_file_size: u64,
    /// Random per-writer salt in the otherwise reserved bytes. Keeps two uploads
    /// of identical content from sharing a name that GC may be deleting.
    pub nonce: [u8; NONCE_LEN],
}

impl Header {
    pub fn encode(&self) -> [u8; HEADER_LEN as usize] {
        let mut out = Vec::with_capacity(HEADER_LEN as usize);
        out.extend_from_slice(self.kind.magic());
        out.extend_from_slice(&VERSION.to_le_bytes());
        out.push(self.object_format.code());
        out.push(self.kind.subtype());
        out.extend_from_slice(&0u32.to_le_bytes()); // incompat_flags
        out.extend_from_slice(&0u32.to_le_bytes()); // compat_flags
        out.extend_from_slice(&self.section_count.to_le_bytes());
        out.extend_from_slice(&self.section_table_offset.to_le_bytes());
        out.extend_from_slice(&self.total_file_size.to_le_bytes());
        out.extend_from_slice(&self.nonce);
        out.resize(HEADER_LEN as usize, 0);
        let mut fixed = [0u8; HEADER_LEN as usize];
        fixed.copy_from_slice(&out);
        fixed
    }

    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut r = Reader::new(bytes, "container header");
        let magic = r.array::<8>()?;
        let version = r.u16()?;
        let object_format = ObjectFormat::from_code(r.u8()?)?;
        let subtype = r.u8()?;
        let incompat = r.u32()?;
        let _compat = r.u32()?;
        let section_count = r.u32()?;
        let section_table_offset = r.u64()?;
        let total_file_size = r.u64()?;
        let nonce = r.array::<NONCE_LEN>()?;
        r.take(8)?;
        if version != VERSION {
            return corrupt(format!("unsupported container version {version}"));
        }
        if incompat != 0 {
            return corrupt(format!("unsupported incompatible features {incompat:#x}"));
        }
        Ok(Header {
            kind: ContainerKind::from_header(&magic, subtype)?,
            object_format,
            section_count,
            section_table_offset,
            total_file_size,
            nonce,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SectionEntry {
    pub id: u32,
    pub flags: u32,
    pub offset: u64,
    pub length: u64,
    pub hash: ContentId,
}

impl SectionEntry {
    pub fn encode_into(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.id.to_le_bytes());
        out.extend_from_slice(&self.flags.to_le_bytes());
        out.extend_from_slice(&self.offset.to_le_bytes());
        out.extend_from_slice(&self.length.to_le_bytes());
        out.extend_from_slice(&self.hash.0);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Footer {
    pub kind_magic: [u8; 8],
    pub section_table_offset: u64,
    pub section_count: u32,
    pub total_file_size: u64,
    pub section_table_hash: ContentId,
    pub body_hash: ContentId,
}

impl Footer {
    /// Everything that precedes the body hash.
    pub fn encode_prefix(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(FOOTER_LEN as usize);
        out.extend_from_slice(&self.kind_magic);
        out.extend_from_slice(&self.section_table_offset.to_le_bytes());
        out.extend_from_slice(&self.section_count.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&self.total_file_size.to_le_bytes());
        out.extend_from_slice(&self.section_table_hash.0);
        out
    }

    pub fn decode(bytes: &[u8]) -> Result<Self> {
        if bytes.len() as u64 != FOOTER_LEN {
            return corrupt("container footer has the wrong length");
        }
        let mut r = Reader::new(bytes, "container footer");
        let kind_magic = r.array::<8>()?;
        let section_table_offset = r.u64()?;
        let section_count = r.u32()?;
        let _reserved = r.u32()?;
        let footer = Footer {
            kind_magic,
            section_table_offset,
            section_count,
            total_file_size: r.u64()?,
            section_table_hash: r.content_id()?,
            body_hash: r.content_id()?,
        };
        footer.validate_geometry()?;
        Ok(footer)
    }

    pub fn table_length(&self) -> u64 {
        u64::from(self.section_count) * SECTION_ENTRY_LEN
    }

    fn validate_geometry(&self) -> Result<()> {
        if self.section_count > MAX_SECTIONS {
            return corrupt("container declares too many sections");
        }
        let end = self
            .section_table_offset
            .checked_add(self.table_length())
            .and_then(|end| end.checked_add(FOOTER_LEN));
        if self.section_table_offset < HEADER_LEN || end != Some(self.total_file_size) {
            return corrupt("container section table does not abut the footer");
        }
        Ok(())
    }
}

/// Decodes a section table and checks every section lies between header and table.
pub fn decode_section_table(bytes: &[u8], footer: &Footer) -> Result<Vec<SectionEntry>> {
    if ContentId::of(bytes) != footer.section_table_hash {
        return corrupt("section table hash mismatch");
    }
    if bytes.len() as u64 != footer.table_length() {
        return corrupt("section table has the wrong length");
    }
    let mut r = Reader::new(bytes, "section table");
    let mut entries = Vec::with_capacity(footer.section_count as usize);
    for _ in 0..footer.section_count {
        let entry = SectionEntry {
            id: r.u32()?,
            flags: r.u32()?,
            offset: r.u64()?,
            length: r.u64()?,
            hash: r.content_id()?,
        };
        check_bounds(&entry, footer)?;
        if entries.iter().any(|e: &SectionEntry| e.id == entry.id) {
            return corrupt("duplicate section id");
        }
        entries.push(entry);
    }
    Ok(entries)
}

fn check_bounds(entry: &SectionEntry, footer: &Footer) -> Result<()> {
    let end = entry.offset.checked_add(entry.length);
    if entry.offset < HEADER_LEN || end.is_none_or(|e| e > footer.section_table_offset) {
        return corrupt(format!("section {:#x} lies outside the body", entry.id));
    }
    if entry.flags & !FLAG_ZSTD != 0 {
        return corrupt(format!("section {:#x} has unknown flags", entry.id));
    }
    Ok(())
}
