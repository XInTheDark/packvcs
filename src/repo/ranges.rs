//! Random access to one uncompressed section of a container: from a downloaded
//! copy, or by ranged requests for just the parts wanted.
//!
//! Ranged bytes are not covered by a hash of their own. Everything read from a
//! section is verified by what it names: Git objects by their id, chunks by
//! their BLAKE3.

use std::borrow::Cow;
use std::cell::{OnceCell, RefCell};
use std::collections::BTreeMap;
use std::sync::Arc;

use super::remote::Repository;
use crate::backend::parallel;
use crate::error::{Result, corrupt};
use crate::format::reader::Container;
use crate::meta::FileRef;
use crate::state::snapshot::Listing;

/// Ranged requests fetch whole blocks of this size, so that neighbouring reads
/// share them.
const BLOCK: u64 = 1 << 20;
/// Beyond this much held in memory, a downloaded copy is better.
const HELD_LIMIT: u64 = 256 << 20;

struct Ranged {
    /// Where the section starts in the file, and how long it is.
    start: u64,
    length: u64,
    blocks: BTreeMap<u64, Vec<u8>>,
    held: u64,
    /// Waits for the provider so far: requests made side by side count once.
    rounds: u64,
}

/// Methods take the repository rather than holding it, so that types keeping
/// readers need not tie their own lifetimes to it.
pub struct SectionReader {
    file: FileRef,
    section: u32,
    listing: Arc<Listing>,
    whole: OnceCell<Arc<Container>>,
    ranged: RefCell<Option<Ranged>>,
}

impl SectionReader {
    pub fn open(
        repo: &Repository,
        file: &FileRef,
        section: u32,
        listing: Arc<Listing>,
    ) -> Result<Self> {
        let reader = SectionReader {
            file: file.clone(),
            section,
            listing,
            whole: OnceCell::new(),
            ranged: RefCell::new(None),
        };
        if repo.reads_in_ranges(file, Some(&reader.listing))? {
            let entry = repo.section_entry(file, section)?;
            if entry.flags != 0 {
                return corrupt(format!("{}: section {section:#x} is encoded", file.path));
            }
            *reader.ranged.borrow_mut() = Some(Ranged {
                start: entry.offset,
                length: entry.length,
                blocks: BTreeMap::new(),
                held: 0,
                rounds: 1,
            });
        } else {
            reader.download(repo)?;
        }
        Ok(reader)
    }

    fn download(&self, repo: &Repository) -> Result<&Arc<Container>> {
        if let Some(whole) = self.whole.get() {
            return Ok(whole);
        }
        let container = repo.container(&self.file, Some(&self.listing))?;
        self.ranged.borrow_mut().take();
        Ok(self.whole.get_or_init(|| container))
    }

    /// Whether the whole file is the better buy: ranges would hold too much, or
    /// their bytes and waits together cost more than one download.
    fn better_whole(&self, repo: &Repository, held: u64, rounds: u64) -> bool {
        let wait = repo.range_threshold / 2;
        let cost = held.saturating_add(rounds.saturating_mul(wait));
        held > HELD_LIMIT || cost > self.file.file_size
    }

    /// Fetches the blocks covering `ranges` of the section, joining neighbours
    /// into one request.
    pub fn prefetch(
        &self,
        repo: &Repository,
        ranges: impl IntoIterator<Item = (u64, u64)>,
    ) -> Result<()> {
        if self.whole.get().is_some() {
            return Ok(());
        }
        let mut missing = std::collections::BTreeSet::new();
        let (held, rounds) = {
            let state = self.ranged.borrow();
            let Some(state) = state.as_ref() else {
                return Ok(());
            };
            for (offset, length) in ranges {
                let end = offset.saturating_add(length).min(state.length);
                if offset < end {
                    let blocks = offset / BLOCK..=(end - 1) / BLOCK;
                    missing.extend(blocks.filter(|b| !state.blocks.contains_key(b)));
                }
            }
            (state.held, state.rounds)
        };
        if missing.is_empty() {
            return Ok(());
        }
        let held = held + missing.len() as u64 * BLOCK;
        let mut runs: Vec<(u64, u64)> = Vec::new();
        for block in missing {
            match runs.last_mut() {
                Some((_, last)) if *last + 1 == block => *last = block,
                _ => runs.push((block, block)),
            }
        }
        let side_by_side = repo.backend().parallelism().max(1);
        let ahead = runs.len().div_ceil(side_by_side) as u64;
        if self.better_whole(repo, held, rounds + ahead) {
            return self.download(repo).map(drop);
        }
        self.fetch(repo, &runs)
    }

    /// Downloads each run of blocks `first..=last` in one request.
    fn fetch(&self, repo: &Repository, runs: &[(u64, u64)]) -> Result<()> {
        let mut state = self.ranged.borrow_mut();
        let Some(state) = state.as_mut() else {
            return Ok(());
        };
        let (start, total, file) = (state.start, state.length, &self.file);
        let fetched = parallel::each(repo.backend().parallelism(), runs, |&(first, last)| {
            let from = first * BLOCK;
            let length = ((last + 1) * BLOCK).min(total) - from;
            repo.range(file, start + from, length)
        })?;
        let side_by_side = repo.backend().parallelism().max(1);
        state.rounds += runs.len().div_ceil(side_by_side) as u64;
        for (&(first, _), bytes) in runs.iter().zip(fetched) {
            state.held += bytes.len() as u64;
            for (index, block) in bytes.chunks(BLOCK as usize).enumerate() {
                state.blocks.insert(first + index as u64, block.to_vec());
            }
        }
        Ok(())
    }

    /// `length` bytes at `offset` of the section.
    pub fn read(&self, repo: &Repository, offset: u64, length: u64) -> Result<Cow<'_, [u8]>> {
        self.prefetch(repo, [(offset, length)])?;
        let outside = || {
            let path = &self.file.path;
            corrupt(format!("{path}: bytes outside section {:#x}", self.section))
        };
        let Some(end) = offset.checked_add(length) else {
            return outside();
        };
        if let Some(whole) = self.whole.get() {
            let data = whole.slice(self.section)?;
            let range = usize::try_from(offset).ok().zip(usize::try_from(end).ok());
            return match range.and_then(|(from, to)| data.get(from..to)) {
                Some(bytes) => Ok(Cow::Borrowed(bytes)),
                None => outside(),
            };
        }
        let state = self.ranged.borrow();
        let Some(state) = state.as_ref().filter(|s| end <= s.length) else {
            return outside();
        };
        let mut out = Vec::with_capacity(length.min(BLOCK) as usize);
        let mut at = offset;
        while at < end {
            let Some(block) = state.blocks.get(&(at / BLOCK)) else {
                return outside();
            };
            let skip = (at % BLOCK) as usize;
            let take = (block.len() - skip).min((end - at) as usize);
            out.extend_from_slice(&block[skip..skip + take]);
            at += take as u64;
        }
        Ok(Cow::Owned(out))
    }
}
