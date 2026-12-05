//! Streaming container writer. Sections of any size pass straight to disk.

use std::fs::File;
use std::io::{self, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::Path;

use tempfile::NamedTempFile;

use super::envelope::{
    ContainerKind, FOOTER_LEN, Footer, HEADER_LEN, Header, NONCE_LEN, SectionEntry,
};
use crate::digest::{Digests, MultiHasher};
use crate::error::{Context, Error, Result};
use crate::ids::{ContentId, ObjectFormat};

/// A finished container staged in a temporary file.
pub struct BuiltContainer {
    pub file: NamedTempFile,
    pub digests: Digests,
    pub footer_hash: ContentId,
}

impl BuiltContainer {
    pub fn id(&self) -> ContentId {
        self.digests.blake3
    }

    pub fn size(&self) -> u64 {
        self.digests.size
    }

    pub fn path(&self) -> &Path {
        self.file.path()
    }

    pub fn read_all(&self) -> Result<Vec<u8>> {
        std::fs::read(self.path()).context("reading a staged container")
    }
}

struct OpenSection {
    id: u32,
    offset: u64,
    hasher: blake3::Hasher,
}

pub struct ContainerWriter {
    file: NamedTempFile,
    out: BufWriter<File>,
    header: Header,
    position: u64,
    sections: Vec<SectionEntry>,
    open: Option<OpenSection>,
}

impl ContainerWriter {
    pub fn new(
        staging: &Path,
        kind: ContainerKind,
        object_format: ObjectFormat,
        nonce: [u8; NONCE_LEN],
    ) -> Result<Self> {
        let file = NamedTempFile::new_in(staging).context("staging a container")?;
        let mut out = BufWriter::new(file.reopen()?);
        out.write_all(&[0u8; HEADER_LEN as usize])?;
        Ok(ContainerWriter {
            file,
            out,
            header: Header {
                kind,
                object_format,
                section_count: 0,
                section_table_offset: 0,
                total_file_size: 0,
                nonce,
            },
            position: HEADER_LEN,
            sections: Vec::new(),
            open: None,
        })
    }

    /// Starts a section; bytes written until [`Self::end_section`] belong to it.
    pub fn begin_section(&mut self, id: u32) -> Result<()> {
        if self.open.is_some() || self.sections.iter().any(|s| s.id == id) {
            return Err(Error::Io(format!("section {id:#x} cannot be opened twice")));
        }
        self.open = Some(OpenSection {
            id,
            offset: self.position,
            hasher: blake3::Hasher::new(),
        });
        Ok(())
    }

    pub fn end_section(&mut self) -> Result<()> {
        let open = self
            .open
            .take()
            .ok_or_else(|| Error::Io("no section is open".into()))?;
        self.sections.push(SectionEntry {
            id: open.id,
            flags: 0,
            offset: open.offset,
            length: self.position - open.offset,
            hash: open.hasher.finalize().into(),
        });
        Ok(())
    }

    pub fn section(&mut self, id: u32, bytes: &[u8]) -> Result<()> {
        self.begin_section(id)?;
        self.write_all(bytes)?;
        self.end_section()
    }

    /// Writes the table, footer and final header, then hashes the whole file.
    pub fn finish(mut self) -> Result<BuiltContainer> {
        if self.open.is_some() {
            return Err(Error::Io("a section is still open".into()));
        }
        let mut table = Vec::new();
        for section in &self.sections {
            section.encode_into(&mut table);
        }
        self.header.section_count = self.sections.len() as u32;
        self.header.section_table_offset = self.position;
        self.header.total_file_size = self.position + table.len() as u64 + FOOTER_LEN;
        let footer = Footer {
            kind_magic: *self.header.kind.footer_magic(),
            section_table_offset: self.header.section_table_offset,
            section_count: self.header.section_count,
            total_file_size: self.header.total_file_size,
            section_table_hash: ContentId::of(&table),
            body_hash: ContentId([0; 32]),
        };
        let mut file = self
            .out
            .into_inner()
            .map_err(|e| Error::from(e.into_error()))?;
        file.seek(SeekFrom::End(0))?;
        file.write_all(&table)?;
        file.write_all(&footer.encode_prefix())?;
        file.seek(SeekFrom::Start(0))?;
        file.write_all(&self.header.encode())?;
        seal(self.file, file, footer)
    }
}

/// Appends the body hash and derives every digest of the completed file.
fn seal(staged: NamedTempFile, mut file: File, mut footer: Footer) -> Result<BuiltContainer> {
    file.flush()?;
    file.seek(SeekFrom::Start(0))?;
    let mut hasher = MultiHasher::new();
    let mut buffer = vec![0u8; 1 << 20];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    footer.body_hash = hasher.blake3_so_far();
    file.seek(SeekFrom::End(0))?;
    file.write_all(&footer.body_hash.0)?;
    file.sync_all()?;
    hasher.update(&footer.body_hash.0);
    let mut footer_bytes = footer.encode_prefix();
    footer_bytes.extend_from_slice(&footer.body_hash.0);
    Ok(BuiltContainer {
        file: staged,
        digests: hasher.finish(),
        footer_hash: ContentId::of(&footer_bytes),
    })
}

impl Write for ContainerWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let open = self
            .open
            .as_mut()
            .ok_or_else(|| io::Error::other("write outside a section"))?;
        let written = self.out.write(buf)?;
        open.hasher.update(&buf[..written]);
        self.position += written as u64;
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.out.flush()
    }
}
