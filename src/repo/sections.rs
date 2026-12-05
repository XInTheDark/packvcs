//! Reading one section of a container, over authenticated range reads for large
//! files (SPEC §3.2): manifest → footer → section table → section.

use super::remote::Repository;
use crate::error::{Result, corrupt};
use crate::format::envelope::{FOOTER_LEN, Footer, decode_section_table};
use crate::format::reader::decode_section;
use crate::ids::ContentId;
use crate::meta::FileRef;
use crate::state::snapshot::Listing;

/// A single section beyond this is not worth a ranged read into memory.
const MAX_RANGED_SECTION: u64 = 1 << 30;

impl Repository {
    pub fn section(
        &self,
        file: &FileRef,
        section: u32,
        listing: Option<&Listing>,
    ) -> Result<Vec<u8>> {
        let large = file.file_size > self.range_threshold && self.backend().supports_ranges();
        if !large
            || self
                .cache
                .lookup(file.id()?, Some(file.file_size))
                .is_some()
        {
            return Ok(self
                .container(file, listing)?
                .section(section)?
                .into_owned());
        }
        let duplicated = listing.is_some_and(|l| l.copies(&file.path).len() > 1);
        match self.ranged_section(file, section) {
            // A range comes from whichever copy the provider picks. Only a whole
            // download can try them all.
            Err(_) if duplicated => Ok(self
                .container(file, listing)?
                .section(section)?
                .into_owned()),
            outcome => outcome,
        }
    }

    fn range(&self, file: &FileRef, offset: u64, length: u64) -> Result<Vec<u8>> {
        let mut bytes = Vec::new();
        self.backend()
            .get(&file.path, Some((offset, length)), &mut bytes)?;
        if bytes.len() as u64 != length {
            return corrupt(format!("{}: short range read", file.path));
        }
        Ok(bytes)
    }

    fn ranged_section(&self, file: &FileRef, section: u32) -> Result<Vec<u8>> {
        let Some(footer_at) = file.file_size.checked_sub(FOOTER_LEN) else {
            return corrupt(format!("{} is too small", file.path));
        };
        let footer_bytes = self.range(file, footer_at, FOOTER_LEN)?;
        if ContentId::of(&footer_bytes) != file.footer_blake3 {
            return corrupt(format!("{} does not match its declared footer", file.path));
        }
        let footer = Footer::decode(&footer_bytes)?;
        if footer.total_file_size != file.file_size {
            return corrupt(format!("{} declares another size", file.path));
        }
        let table = self.range(file, footer.section_table_offset, footer.table_length())?;
        let sections = decode_section_table(&table, &footer)?;
        let Some(entry) = sections.iter().find(|s| s.id == section) else {
            return corrupt(format!("{} lacks section {section:#x}", file.path));
        };
        if entry.length > MAX_RANGED_SECTION {
            return corrupt(format!("{}: section {section:#x} is too large", file.path));
        }
        let stored = self.range(file, entry.offset, entry.length)?;
        if ContentId::of(&stored) != entry.hash {
            return corrupt(format!("{}: section {section:#x} hash mismatch", file.path));
        }
        decode_section(entry, stored.into()).map(|data| data.into_owned())
    }
}
