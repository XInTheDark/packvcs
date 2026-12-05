//! Parsing and verification of containers from untrusted storage.

use std::borrow::Cow;
use std::io::Read;
use std::sync::OnceLock;

use super::bytes::SharedBytes;
use super::envelope::{
    ContainerKind, FLAG_ZSTD, FOOTER_LEN, Footer, HEADER_LEN, Header, SectionEntry,
    decode_section_table,
};
use crate::error::{Result, corrupt};
use crate::ids::{ContentId, ObjectFormat};

/// Upper bound on a decompressed section, so a zstd bomb cannot exhaust memory.
pub const MAX_INFLATED_SECTION: u64 = 1 << 30;

pub struct Container {
    data: SharedBytes,
    header: Header,
    footer: Footer,
    sections: Vec<SectionEntry>,
    verified: Vec<OnceLock<bool>>,
}

impl Container {
    pub fn parse(data: SharedBytes, expected: ContainerKind) -> Result<Self> {
        let length = data.len() as u64;
        if length < HEADER_LEN + FOOTER_LEN {
            return corrupt("file is too short to be a container");
        }
        let header = Header::decode(&data[..HEADER_LEN as usize])?;
        let footer = Footer::decode(&data[(length - FOOTER_LEN) as usize..])?;
        check_consistency(&header, &footer, expected, length)?;
        let start = footer.section_table_offset as usize;
        let table = &data[start..start + footer.table_length() as usize];
        let sections = decode_section_table(table, &footer)?;
        let verified = sections.iter().map(|_| OnceLock::new()).collect();
        Ok(Container {
            data,
            header,
            footer,
            sections,
            verified,
        })
    }

    pub fn object_format(&self) -> ObjectFormat {
        self.header.object_format
    }

    pub fn file_size(&self) -> u64 {
        self.data.len() as u64
    }

    pub fn bytes(&self) -> &[u8] {
        &self.data
    }

    pub fn footer_hash(&self) -> ContentId {
        ContentId::of(&self.data[self.data.len() - FOOTER_LEN as usize..])
    }

    pub fn sections(&self) -> &[SectionEntry] {
        &self.sections
    }

    fn position(&self, id: u32) -> Result<usize> {
        match self.sections.iter().position(|s| s.id == id) {
            Some(index) => Ok(index),
            None => corrupt(format!("container lacks section {id:#x}")),
        }
    }

    /// The stored bytes of an uncompressed section, verified once.
    pub fn slice(&self, id: u32) -> Result<&[u8]> {
        let index = self.position(id)?;
        let entry = &self.sections[index];
        if entry.flags & FLAG_ZSTD != 0 {
            return corrupt(format!("section {id:#x} must not be compressed"));
        }
        self.stored(index)
    }

    /// The logical bytes of a section, inflating it if necessary.
    pub fn section(&self, id: u32) -> Result<Cow<'_, [u8]>> {
        let index = self.position(id)?;
        decode_section(&self.sections[index], Cow::Borrowed(self.stored(index)?))
    }

    fn stored(&self, index: usize) -> Result<&[u8]> {
        let entry = &self.sections[index];
        let bytes = &self.data[entry.offset as usize..(entry.offset + entry.length) as usize];
        let ok = *self.verified[index].get_or_init(|| ContentId::of(bytes) == entry.hash);
        if !ok {
            return corrupt(format!("section {:#x} hash mismatch", entry.id));
        }
        Ok(bytes)
    }

    /// Checks the body hash and every section, not only those a caller reads.
    pub fn verify_all(&self) -> Result<()> {
        let body = &self.data[..self.data.len() - 32];
        if ContentId::of(body) != self.footer.body_hash {
            return corrupt("container body hash mismatch");
        }
        (0..self.sections.len()).try_for_each(|i| self.stored(i).map(drop))
    }
}

fn check_consistency(
    header: &Header,
    footer: &Footer,
    expected: ContainerKind,
    length: u64,
) -> Result<()> {
    if header.kind != expected {
        return corrupt(format!(
            "expected a {expected:?} container, found {:?}",
            header.kind
        ));
    }
    if footer.kind_magic != *expected.footer_magic() {
        return corrupt("container footer magic mismatch");
    }
    let agree = header.total_file_size == length
        && footer.total_file_size == length
        && header.section_count == footer.section_count
        && header.section_table_offset == footer.section_table_offset;
    if !agree {
        return corrupt("container header and footer disagree about its layout");
    }
    Ok(())
}

/// Applies a section's encoding to its stored (already hash-checked) bytes.
pub fn decode_section<'a>(entry: &SectionEntry, stored: Cow<'a, [u8]>) -> Result<Cow<'a, [u8]>> {
    if entry.flags & FLAG_ZSTD == 0 {
        return Ok(stored);
    }
    inflate_zstd(&stored, MAX_INFLATED_SECTION).map(Cow::Owned)
}

/// Decompresses at most `limit` bytes and fails beyond that.
pub fn inflate_zstd(compressed: &[u8], limit: u64) -> Result<Vec<u8>> {
    let decoder = zstd::stream::read::Decoder::new(compressed)
        .map_err(|e| crate::Error::Integrity(format!("bad zstd stream: {e}")))?;
    let mut out = Vec::new();
    decoder
        .take(limit.saturating_add(1))
        .read_to_end(&mut out)
        .map_err(|e| crate::Error::Integrity(format!("bad zstd stream: {e}")))?;
    if out.len() as u64 > limit {
        return corrupt("zstd stream exceeds its declared size");
    }
    Ok(out)
}
