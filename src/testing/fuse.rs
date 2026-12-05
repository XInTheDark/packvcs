//! An `rclone mount` over the simulated Drive: listings are cached, writes queue
//! locally and upload later in any order, and deletes happen at once.

use std::collections::BTreeMap;
use std::io::Write;
use std::sync::{Arc, Mutex, MutexGuard};

use super::drive::FakeDrive;
use crate::backend::{
    Backend, BackendCapabilities, Connector, DurabilityClass, PutReceipt, PutSource, RemoteEntry,
};
use crate::clock::Clock;
use crate::digest::Digests;
use crate::env::Env;
use crate::error::{Context, Error, Result, corrupt};
use crate::meta::layout::ALL_DIRS;

struct Queued {
    data: Arc<Vec<u8>>,
    mtime: u64,
}

#[derive(Default)]
struct Cache {
    /// Writes not yet uploaded, by path.
    queue: BTreeMap<String, Queued>,
    /// A remote listing and when it was taken.
    listing: Option<(u64, BTreeMap<String, u64>)>,
}

/// One machine's mount. Clones share the same cache, like processes on a host.
#[derive(Clone)]
pub struct FakeMount {
    drive: FakeDrive,
    clock: Arc<dyn Clock>,
    dir_cache_time: u64,
    cache: Arc<Mutex<Cache>>,
}

impl FakeMount {
    pub fn new(drive: FakeDrive, clock: Arc<dyn Clock>, dir_cache_time: u64) -> Self {
        FakeMount {
            drive,
            clock,
            dir_cache_time,
            cache: Arc::default(),
        }
    }

    fn cache(&self) -> MutexGuard<'_, Cache> {
        self.cache.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn pending(&self) -> Vec<String> {
        self.cache().queue.keys().cloned().collect()
    }

    /// Uploads the queued files whose path `chosen` accepts.
    pub fn flush_where(&self, chosen: impl Fn(&str) -> bool) {
        let ready: Vec<(String, Queued)> = {
            let mut cache = self.cache();
            let paths: Vec<String> = cache.queue.keys().filter(|p| chosen(p)).cloned().collect();
            paths
                .into_iter()
                .filter_map(|p| cache.queue.remove(&p).map(|q| (p, q)))
                .collect()
        };
        for (path, queued) in ready {
            self.drive.write(&path, queued.data.to_vec(), queued.mtime);
            // The mount keeps showing what it uploaded itself.
            if let Some((_, files)) = self.cache().listing.as_mut() {
                files.insert(path, queued.data.len() as u64);
            }
        }
    }

    pub fn flush(&self) {
        self.flush_where(|_| true);
    }

    pub fn flush_path(&self, path: &str) {
        self.flush_where(|p| p == path);
    }

    /// Queued writes are lost, but the cached listing stays.
    pub fn drop_queued(&self) {
        self.cache().queue.clear();
    }

    /// The cache directory is lost: queued writes never happen.
    pub fn wipe(&self) {
        *self.cache() = Cache::default();
    }

    pub fn expire_listing(&self) {
        self.cache().listing = None;
    }

    /// What this mount shows: its remote snapshot overlaid with queued writes.
    fn view(&self) -> BTreeMap<String, u64> {
        let now = self.clock.now();
        let mut cache = self.cache();
        let stale = cache
            .listing
            .as_ref()
            .is_none_or(|(taken, _)| now.saturating_sub(*taken) >= self.dir_cache_time);
        if stale {
            let remote = self
                .drive
                .visible()
                .into_iter()
                .map(|o| (o.path, o.data.len() as u64))
                .collect();
            cache.listing = Some((now, remote));
        }
        let mut view = cache
            .listing
            .as_ref()
            .map(|(_, files)| files.clone())
            .unwrap_or_default();
        view.extend(
            cache
                .queue
                .iter()
                .map(|(path, q)| (path.clone(), q.data.len() as u64)),
        );
        view
    }

    fn contents(&self, path: &str) -> Result<Arc<Vec<u8>>> {
        let queued = self.cache().queue.get(path).map(|q| q.data.clone());
        queued
            .or_else(|| self.drive.read(path))
            .ok_or_else(|| Error::Io(format!("{path}: no such file")))
    }
}

fn entry(path: &str, size: u64) -> RemoteEntry {
    RemoteEntry {
        path: path.to_string(),
        size,
        ..RemoteEntry::default()
    }
}

impl Backend for FakeMount {
    fn fs_info(&self) -> Result<BackendCapabilities> {
        Ok(BackendCapabilities::default())
    }

    fn list(&self, dir: &str) -> Result<Vec<RemoteEntry>> {
        let prefix = format!("{dir}/");
        Ok(self
            .view()
            .iter()
            .filter(|(path, _)| path.strip_prefix(&prefix).is_some_and(|n| !n.contains('/')))
            .map(|(path, size)| entry(path, *size))
            .collect())
    }

    /// Unlike a file write, `mkdir` on a mount reaches the remote at once.
    fn create_directories(&self) -> Result<()> {
        for dir in ALL_DIRS {
            self.drive.make_folder(dir);
        }
        Ok(())
    }

    fn list_tree(&self) -> Result<Vec<RemoteEntry>> {
        let mut all = Vec::new();
        for dir in ALL_DIRS {
            all.extend(self.list(dir)?);
        }
        Ok(all)
    }

    fn stat(&self, path: &str, _with_metadata: bool) -> Result<Option<RemoteEntry>> {
        Ok(self.view().get(path).map(|size| entry(path, *size)))
    }

    fn get(&self, path: &str, range: Option<(u64, u64)>, sink: &mut dyn Write) -> Result<()> {
        let data = self.contents(path)?;
        let part = match range {
            None => &data[..],
            Some((offset, length)) => match data
                .get(offset as usize..)
                .and_then(|rest| rest.get(..length as usize))
            {
                Some(part) => part,
                None => return corrupt(format!("{path} ends before the requested range")),
            },
        };
        sink.write_all(part).context("writing a read")
    }

    fn put_immutable(
        &self,
        path: &str,
        source: PutSource<'_>,
        _expected: &Digests,
    ) -> Result<PutReceipt> {
        let data = match source {
            PutSource::Bytes(bytes) => bytes.to_vec(),
            PutSource::File(file) => std::fs::read(file)?,
        };
        let queued = Queued {
            data: Arc::new(data),
            mtime: self.clock.now(),
        };
        self.cache().queue.insert(path.to_string(), queued);
        Ok(PutReceipt::LocalOnly)
    }

    fn delete(&self, path: &str) -> Result<()> {
        let mut cache = self.cache();
        cache.queue.remove(path);
        if let Some((_, files)) = cache.listing.as_mut() {
            files.remove(path);
        }
        drop(cache);
        self.drive.remove_all(path);
        Ok(())
    }

    fn durability_class(&self) -> DurabilityClass {
        DurabilityClass::MountBestEffort
    }
}

impl Connector for FakeMount {
    fn connect(&self, _env: &Env) -> Result<Box<dyn Backend>> {
        Ok(Box::new(self.clone()))
    }

    fn describe(&self) -> String {
        "simulated mount".to_string()
    }
}
