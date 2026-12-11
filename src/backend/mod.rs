//! Access to a repository's storage (SPEC §1).

pub mod lock;
pub mod mount;
pub mod parallel;
pub mod rclone;
pub mod url;

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::Path;

use crate::digest::{Digests, HashType};
use crate::env::Env;
use crate::error::{Error, Result, corrupt};
use crate::meta::layout::ALL_DIRS;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RemoteEntry {
    /// Path relative to the repository root.
    pub path: String,
    pub size: u64,
    /// Provider object id, where one name may hold several objects.
    pub id: Option<String>,
    pub hashes: BTreeMap<HashType, String>,
    /// Server-assigned creation time, when requested and available.
    pub btime: Option<u64>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BackendCapabilities {
    pub hashes: Vec<HashType>,
    pub duplicate_files: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DurabilityClass {
    /// A successful upload is confirmed present on the remote.
    DirectConfirmed,
    /// Writes land in a local cache that uploads later, in any order.
    MountBestEffort,
}

#[derive(Clone, Copy)]
pub enum PutSource<'a> {
    Bytes(&'a [u8]),
    File(&'a Path),
}

/// How an upload was confirmed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PutReceipt {
    RemoteHash,
    /// The remote offers no hashes, so the file was downloaded and re-hashed.
    ReadBack,
    /// Accepted by a local file system; remote durability is unknown.
    LocalOnly,
}

pub trait Backend: Send + Sync {
    fn fs_info(&self) -> Result<BackendCapabilities>;

    /// Files directly inside `dir`; an absent directory is empty.
    fn list(&self, dir: &str) -> Result<Vec<RemoteEntry>>;

    /// Creates the repository's directories. A provider that allows duplicate
    /// names creates a directory twice when writers race to make it, so `init`
    /// does it before anyone else can write.
    fn create_directories(&self) -> Result<()>;

    /// Every file in the repository's directories, in one round trip where the
    /// transport allows it. Fails if a directory exists twice.
    fn list_tree(&self) -> Result<Vec<RemoteEntry>> {
        let mut entries = Vec::new();
        for dir in ALL_DIRS {
            entries.extend(self.list(dir)?);
        }
        Ok(entries)
    }

    fn stat(&self, path: &str, with_metadata: bool) -> Result<Option<RemoteEntry>>;

    /// Streams a file, or `(offset, length)` of it, into `sink`.
    fn get(&self, path: &str, range: Option<(u64, u64)>, sink: &mut dyn Write) -> Result<()>;

    /// Streams one specific copy of a duplicated name. `Ok(false)` if the
    /// transport cannot address copies individually.
    fn get_by_id(&self, _path: &str, _id: &str, _sink: &mut dyn Write) -> Result<bool> {
        Ok(false)
    }

    /// Writes a file that is never modified afterwards and confirms it as far as
    /// the transport can.
    fn put_immutable(
        &self,
        path: &str,
        source: PutSource<'_>,
        expected: &Digests,
    ) -> Result<PutReceipt>;

    /// Removes a file. Removing an absent file succeeds.
    fn delete(&self, path: &str) -> Result<()>;

    fn durability_class(&self) -> DurabilityClass;

    /// How many requests are worth making at once.
    fn parallelism(&self) -> usize {
        1
    }

    /// Whether ranged reads are cheap enough to prefer for large containers.
    fn supports_ranges(&self) -> bool {
        self.durability_class() == DurabilityClass::DirectConfirmed
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DedupeMode {
    /// Removes byte-identical copies, leaving differing ones.
    Skip,
    Newest,
    Largest,
}

impl DedupeMode {
    pub fn name(self) -> &'static str {
        match self {
            DedupeMode::Skip => "skip",
            DedupeMode::Newest => "newest",
            DedupeMode::Largest => "largest",
        }
    }
}

/// Maintenance of duplicate names. Runs outside any session.
pub trait DuplicateAdmin {
    /// Files of `dir` with their object ids and hashes.
    fn inspect(&self, dir: &str) -> Result<Vec<RemoteEntry>>;

    /// The same for every repository directory. Worth overriding where each
    /// listing is expensive.
    fn inspect_all(&self) -> Result<Vec<RemoteEntry>> {
        let mut all = Vec::new();
        for dir in ALL_DIRS {
            all.extend(self.inspect(dir)?);
        }
        Ok(all)
    }

    /// Merges directories that exist more than once, keeping every file.
    fn merge_directories(&self) -> Result<()>;

    /// Streams one specific copy.
    fn fetch_copy(&self, path: &str, id: &str, sink: &mut dyn Write) -> Result<()>;

    /// Runs one dedupe pass over `dir`, optionally restricted to one file name.
    fn dedupe(&self, dir: &str, mode: DedupeMode, only: Option<&str>) -> Result<()>;
}

/// A repository address from which sessions can be opened.
pub trait Connector: Send + Sync {
    fn connect(&self, env: &Env) -> Result<Box<dyn Backend>>;

    /// `None` when the storage cannot hold duplicate names.
    fn duplicate_admin(&self) -> Result<Option<Box<dyn DuplicateAdmin>>> {
        Ok(None)
    }

    fn describe(&self) -> String;
}

/// The first repository directory that a listing shows more than once.
pub fn split_directory<'a>(listed: impl IntoIterator<Item = &'a str>) -> Option<&'a str> {
    let mut seen = BTreeSet::new();
    listed
        .into_iter()
        .filter(|name| ALL_DIRS.contains(name))
        .find(|name| !seen.insert(*name))
}

/// Refuses a repository in which a directory exists twice. A listing shows the
/// files of both, but reading by name reaches only one of them, so pushes would
/// seem to vanish and `gc` could delete what they uploaded.
pub fn refuse_split_directories<'a>(listed: impl IntoIterator<Item = &'a str>) -> Result<()> {
    match split_directory(listed) {
        None => Ok(()),
        Some(name) => corrupt(format!(
            "the remote holds more than one folder named `{name}`, so not all files in it can \
             be read; run `packvcs dedupe` on this repository to merge them"
        )),
    }
}

/// Reads a whole file into memory, refusing more than `limit` bytes.
pub fn get_bytes(backend: &dyn Backend, path: &str, limit: u64) -> Result<Vec<u8>> {
    let mut sink = CappedBuffer {
        data: Vec::new(),
        limit,
    };
    backend.get(path, None, &mut sink)?;
    Ok(sink.data)
}

struct CappedBuffer {
    data: Vec<u8>,
    limit: u64,
}

impl Write for CappedBuffer {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if (self.data.len() + buf.len()) as u64 > self.limit {
            return Err(std::io::Error::other("remote file is larger than expected"));
        }
        self.data.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Refuses an operation that only confirmed uploads make safe.
pub fn require_direct(backend: &dyn Backend, operation: &str) -> Result<()> {
    if backend.durability_class() != DurabilityClass::DirectConfirmed {
        return Err(Error::Usage(format!(
            "`{operation}` needs direct rclone access (rclone://); it cannot run on a mounted \
             directory, where deletes can overtake queued uploads. For a folder inside an \
             `rclone mount`, tell git which remote is behind the mount, then run this again:\n  \
             git config --global url.\"packvcs::rclone://<remote>:<path>/\".insteadOf \
             \"packvcs::<mounted folder>/\""
        )));
    }
    Ok(())
}
