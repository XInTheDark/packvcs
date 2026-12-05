//! A bounded local cache of immutable remote files, keyed by content id.

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

use tempfile::NamedTempFile;

use crate::error::{Context, Result};
use crate::ids::ContentId;

pub const DEFAULT_CAPACITY: u64 = 4 << 30;
const CAPACITY_VARIABLE: &str = "PACKVCS_CACHE_MAX_BYTES";

/// Staged files and scratch directories older than this belong to a process
/// that died.
const ABANDONED: Duration = Duration::from_secs(48 * 3600);
/// Everything in this directory is temporary and was put there by packvcs. The
/// name is distinctive because the cache root is whatever the user configured.
const STAGING: &str = "packvcs-staging";

/// Removes what nothing has touched for [`ABANDONED`].
fn sweep_abandoned(staging: &Path) {
    let Ok(entries) = fs::read_dir(staging) else {
        return;
    };
    for entry in entries.flatten() {
        let age = entry.metadata().and_then(|m| m.modified()).ok();
        if age.and_then(|at| at.elapsed().ok()) > Some(ABANDONED) {
            // Failure only means another process got there first.
            match entry.path() {
                path if path.is_dir() => fs::remove_dir_all(path).ok(),
                path => fs::remove_file(path).ok(),
            };
        }
    }
}

pub struct Cache {
    dir: PathBuf,
    staging: PathBuf,
    capacity: u64,
    /// Entries this process has used; eviction leaves them alone.
    pinned: Mutex<BTreeSet<String>>,
}

impl Cache {
    pub fn new(root: &Path, capacity: u64) -> Result<Self> {
        let dir = root.join("files");
        let staging = root.join(STAGING);
        for directory in [&dir, &staging] {
            fs::create_dir_all(directory).context(directory.display())?;
        }
        sweep_abandoned(&staging);
        Ok(Cache {
            dir,
            staging,
            capacity,
            pinned: Mutex::default(),
        })
    }

    pub fn capacity_from_env() -> u64 {
        std::env::var(CAPACITY_VARIABLE)
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(DEFAULT_CAPACITY)
    }

    /// Directory for temporary files that may later be adopted, and for scratch
    /// directories.
    pub fn staging(&self) -> &Path {
        &self.staging
    }

    fn entry(&self, id: ContentId) -> PathBuf {
        self.dir.join(id.to_hex())
    }

    fn pin(&self, id: ContentId) {
        self.pinned
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id.to_hex());
    }

    /// The cached file, if present with the expected size.
    pub fn lookup(&self, id: ContentId, size: Option<u64>) -> Option<PathBuf> {
        let path = self.entry(id);
        let metadata = fs::metadata(&path).ok()?;
        if size.is_some_and(|s| s != metadata.len()) {
            fs::remove_file(&path).ok();
            return None;
        }
        // Recency only steers eviction, so failing to record it is harmless.
        if let Ok(file) = File::options().write(true).open(&path) {
            file.set_modified(SystemTime::now()).ok();
        }
        self.pin(id);
        Some(path)
    }

    /// Moves a staged file whose content hashes to `id` into the cache.
    pub fn adopt(&self, staged: NamedTempFile, id: ContentId) -> Result<PathBuf> {
        let path = self.entry(id);
        self.pin(id);
        staged
            .persist(&path)
            .map_err(|e| crate::Error::from(e.error).context(path.display()))?;
        self.evict()?;
        Ok(path)
    }

    pub fn forget(&self, id: ContentId) {
        fs::remove_file(self.entry(id)).ok();
    }

    /// Removes least recently used entries until the cache fits its capacity.
    pub fn evict(&self) -> Result<()> {
        let mut entries = Vec::new();
        let mut total = 0u64;
        for item in fs::read_dir(&self.dir).context(self.dir.display())? {
            let item = item?;
            // Entries may disappear while another process evicts.
            let Ok(metadata) = item.metadata() else {
                continue;
            };
            let name = item.file_name().to_string_lossy().into_owned();
            if name.len() != 64 {
                continue;
            }
            total += metadata.len();
            let used = metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            entries.push((used, metadata.len(), name));
        }
        if total <= self.capacity {
            return Ok(());
        }
        entries.sort();
        let pinned = self.pinned.lock().unwrap_or_else(|e| e.into_inner());
        for (_, size, name) in entries {
            if total <= self.capacity {
                break;
            }
            if !pinned.contains(&name) && fs::remove_file(self.dir.join(&name)).is_ok() {
                total -= size;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn add(cache: &Cache, content: &[u8]) -> ContentId {
        let mut staged = NamedTempFile::new_in(cache.staging()).unwrap();
        staged.write_all(content).unwrap();
        let id = ContentId::of(content);
        cache.adopt(staged, id).unwrap();
        id
    }

    #[test]
    fn eviction_enforces_the_capacity_but_spares_entries_in_use() {
        let dir = tempfile::tempdir().unwrap();
        let old = {
            let cache = Cache::new(dir.path(), 1_000).unwrap();
            add(&cache, &[1; 80])
        };
        let cache = Cache::new(dir.path(), 100).unwrap();
        let fresh = add(&cache, &[2; 80]);
        assert!(cache.lookup(old, None).is_none(), "unused entry evicted");
        assert!(cache.lookup(fresh, Some(80)).is_some());
        let second = add(&cache, &[3; 80]);
        assert!(cache.lookup(fresh, None).is_some(), "pinned entries stay");
        assert!(cache.lookup(second, None).is_some());
    }

    #[test]
    fn an_entry_of_the_wrong_size_is_discarded() {
        let dir = tempfile::tempdir().unwrap();
        let cache = Cache::new(dir.path(), 1_000).unwrap();
        let id = add(&cache, b"abc");
        assert!(cache.lookup(id, Some(4)).is_none());
        assert!(cache.lookup(id, None).is_none());
    }

    fn age(path: &Path) {
        let long_ago = SystemTime::now() - 2 * ABANDONED;
        File::open(path).unwrap().set_modified(long_ago).unwrap();
    }

    #[test]
    fn leftovers_of_dead_processes_are_removed_once_stale() {
        let root = tempfile::tempdir().unwrap();
        let cache = Cache::new(root.path(), 1_000).unwrap();
        let held = add(&cache, b"kept");
        let partial = cache.staging().join(".tmpOLD");
        fs::write(&partial, b"half").unwrap();
        let scratch = cache.staging().join("scratch-OLD");
        fs::create_dir_all(scratch.join("objects")).unwrap();
        let busy = cache.staging().join(".tmpNEW");
        fs::write(&busy, b"in progress").unwrap();
        // The root may be a directory the user shares with other things.
        let foreign = root.path().join("scratch-notes");
        fs::create_dir(&foreign).unwrap();
        for path in [&partial, &scratch, &foreign, &cache.entry(held)] {
            age(path);
        }
        let cache = Cache::new(root.path(), 1_000).unwrap();
        assert!(!partial.exists() && !scratch.exists());
        assert!(busy.exists(), "a running download is left alone");
        assert!(foreign.exists(), "only the staging directory is swept");
        assert!(
            cache.lookup(held, None).is_some(),
            "entries are not temporary"
        );
    }
}
