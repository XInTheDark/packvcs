//! Reading one section of a container, over authenticated range reads for large
//! files (SPEC §3.2): manifest → footer → section table → section.

use super::index::memoized;
use super::remote::Repository;
use crate::error::{Result, corrupt};
use crate::format::envelope::{FOOTER_LEN, Footer, SectionEntry, decode_section_table};
use crate::format::reader::decode_section;
use crate::ids::ContentId;
use crate::meta::FileRef;
use crate::state::snapshot::Listing;

/// A single section beyond this is not worth a ranged read into memory.
const MAX_RANGED_SECTION: u64 = 1 << 30;
/// Enough of a file's end to hold the footer and, nearly always, the section
/// table before it, so that one request gets both.
const TAIL: u64 = 4 << 10;

impl Repository {
    /// Whether parts of `file` are better read by ranged requests than by
    /// downloading all of it.
    pub(super) fn reads_in_ranges(
        &self,
        file: &FileRef,
        listing: Option<&Listing>,
    ) -> Result<bool> {
        // A range comes from whichever copy of a duplicated name the provider
        // picks; only a whole download can try them all.
        let single = listing.is_none_or(|l| l.copies(&file.path).len() <= 1);
        Ok(file.file_size > self.range_threshold
            && single
            && self.backend().supports_ranges()
            && self
                .cache
                .lookup(file.id()?, Some(file.file_size))
                .is_none())
    }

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
            Err(_) if duplicated => Ok(self
                .container(file, listing)?
                .section(section)?
                .into_owned()),
            outcome => outcome,
        }
    }

    pub(super) fn range(&self, file: &FileRef, offset: u64, length: u64) -> Result<Vec<u8>> {
        let mut bytes = Vec::new();
        self.backend()
            .get(&file.path, Some((offset, length)), &mut bytes)?;
        if bytes.len() as u64 != length {
            return corrupt(format!("{}: short range read", file.path));
        }
        Ok(bytes)
    }

    /// Where a section lies, authenticated from the declared footer down.
    pub(super) fn section_entry(&self, file: &FileRef, section: u32) -> Result<SectionEntry> {
        let table = memoized(&self.decoded.tables, file.id()?, || {
            self.section_table(file)
        })?;
        match table.iter().find(|s| s.id == section) {
            Some(entry) => Ok(*entry),
            None => corrupt(format!("{} lacks section {section:#x}", file.path)),
        }
    }

    fn section_table(&self, file: &FileRef) -> Result<Vec<SectionEntry>> {
        let Some(footer_at) = file.file_size.checked_sub(FOOTER_LEN) else {
            return corrupt(format!("{} is too small", file.path));
        };
        let tail_at = file.file_size.saturating_sub(TAIL).min(footer_at);
        let tail = self.range(file, tail_at, file.file_size - tail_at)?;
        let footer_bytes = &tail[(footer_at - tail_at) as usize..];
        if ContentId::of(footer_bytes) != file.footer_blake3 {
            return corrupt(format!("{} does not match its declared footer", file.path));
        }
        let footer = Footer::decode(footer_bytes)?;
        if footer.total_file_size != file.file_size {
            return corrupt(format!("{} declares another size", file.path));
        }
        let (at, length) = (footer.section_table_offset, footer.table_length());
        let held = at.checked_sub(tail_at).and_then(|from| {
            let from = usize::try_from(from).ok()?;
            tail.get(from..from.checked_add(usize::try_from(length).ok()?)?)
        });
        match held {
            Some(table) => decode_section_table(table, &footer),
            None => decode_section_table(&self.range(file, at, length)?, &footer),
        }
    }

    fn ranged_section(&self, file: &FileRef, section: u32) -> Result<Vec<u8>> {
        let entry = self.section_entry(file, section)?;
        if entry.length > MAX_RANGED_SECTION {
            return corrupt(format!("{}: section {section:#x} is too large", file.path));
        }
        let stored = self.range(file, entry.offset, entry.length)?;
        if ContentId::of(&stored) != entry.hash {
            return corrupt(format!("{}: section {section:#x} hash mismatch", file.path));
        }
        decode_section(&entry, stored.into()).map(|data| data.into_owned())
    }
}
