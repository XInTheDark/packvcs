//! A stand-in for Google Drive: files are objects with their own ids, one name
//! may hold several, creation times are assigned by the server, and listings may
//! lag behind writes.

mod admin;
mod backend;
mod folders;
mod stats;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};

pub use backend::{FakeConnector, FakeDriveBackend};
use folders::{folder_of, named};
pub use stats::{Call, Stats};

use crate::clock::Clock;
use crate::digest::{Digests, HashType};
use crate::error::{Error, Result};

#[derive(Clone, Debug)]
pub struct Object {
    pub id: String,
    pub path: String,
    pub data: Arc<Vec<u8>>,
    /// Stored with the object, as Drive does: listings must stay cheap.
    pub md5: String,
    /// Assigned by the server when the object appears.
    pub btime: u64,
    /// Whatever the uploading client claimed.
    pub mtime: u64,
    /// Listings do not show the object before this time.
    pub visible_at: u64,
    /// Which of the same-named folders holds it; lookups by name reach only the
    /// first.
    pub folder_copy: u32,
}

#[derive(Default)]
struct State {
    objects: Vec<Object>,
    /// How many folders carry each name.
    folders: BTreeMap<String, u32>,
    next_id: u64,
    stats: Stats,
    faults: Vec<Fault>,
    hooks: Vec<Hook>,
    after_hooks: Vec<Hook>,
    list_lag: u64,
}

/// Runs once, just before the first matching call takes effect.
struct Hook {
    call: Call,
    path_prefix: String,
    action: Box<dyn FnOnce() + Send>,
}

/// Fails matching calls: the next `count` of them after skipping `after`.
#[derive(Clone, Debug)]
pub struct Fault {
    pub call: Call,
    pub path_prefix: String,
    pub after: u64,
    pub count: u64,
    /// For uploads: leave this many bytes behind before failing.
    pub keep_bytes: Option<usize>,
}

impl Fault {
    pub fn on(call: Call, path_prefix: &str) -> Fault {
        Fault {
            call,
            path_prefix: path_prefix.to_string(),
            after: 0,
            count: u64::MAX,
            keep_bytes: None,
        }
    }
}

#[derive(Clone)]
pub struct FakeDrive {
    state: Arc<Mutex<State>>,
    clock: Arc<dyn Clock>,
}

impl FakeDrive {
    pub fn new(clock: Arc<dyn Clock>) -> Self {
        FakeDrive {
            state: Arc::default(),
            clock,
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Delays the appearance of new files in listings by `seconds`.
    pub fn set_list_lag(&self, seconds: u64) {
        self.lock().list_lag = seconds;
    }

    pub fn inject(&self, fault: Fault) {
        self.lock().faults.push(fault);
    }

    pub fn before(&self, call: Call, path_prefix: &str, action: impl FnOnce() + Send + 'static) {
        self.lock().hooks.push(Hook {
            call,
            path_prefix: path_prefix.to_string(),
            action: Box::new(action),
        });
    }

    pub fn after(&self, call: Call, path_prefix: &str, action: impl FnOnce() + Send + 'static) {
        self.lock().after_hooks.push(Hook {
            call,
            path_prefix: path_prefix.to_string(),
            action: Box::new(action),
        });
    }

    fn run_hook(&self, call: Call, path: &str) {
        let hook = {
            let mut state = self.lock();
            let at = state
                .hooks
                .iter()
                .position(|h| h.call == call && path.starts_with(&h.path_prefix));
            at.map(|at| state.hooks.remove(at))
        };
        // Outside the lock: the action usually talks to the drive.
        if let Some(hook) = hook {
            (hook.action)();
        }
    }

    pub(super) fn run_after(&self, call: Call, path: &str) {
        let hook = {
            let mut state = self.lock();
            let at = state
                .after_hooks
                .iter()
                .position(|h| h.call == call && path.starts_with(&h.path_prefix));
            at.map(|at| state.after_hooks.remove(at))
        };
        if let Some(hook) = hook {
            (hook.action)();
        }
    }

    pub fn clear_faults(&self) {
        self.lock().faults.clear();
    }

    /// Counts a call, and fails it if a fault says so. Returns the truncation a
    /// failing upload should leave.
    fn enter(&self, call: Call, path: &str) -> Result<(), (Error, Option<usize>)> {
        self.run_hook(call, path);
        let mut state = self.lock();
        state.stats.count(call);
        let hit = state
            .faults
            .iter_mut()
            .find(|f| f.call == call && path.starts_with(&f.path_prefix) && f.count > 0);
        if let Some(fault) = hit {
            if fault.after > 0 {
                fault.after -= 1;
                return Ok(());
            }
            fault.count -= 1;
            let error = Error::Io(format!("injected {call:?} failure on {path}"));
            return Err((error, fault.keep_bytes));
        }
        Ok(())
    }

    /// Adds an object even if the name is taken, as concurrent Drive uploads do.
    pub fn create(&self, path: &str, data: Vec<u8>, mtime: u64) -> String {
        let now = self.clock.now();
        let mut state = self.lock();
        state.next_id += 1;
        let id = format!("drive-{:08}", state.next_id);
        let visible_at = now + state.list_lag;
        let md5 = Digests::of(&data).remote[&HashType::Md5].clone();
        let folder = folder_of(path);
        if !folder.is_empty() {
            state.folders.entry(folder.to_string()).or_insert(1);
        }
        state.objects.push(Object {
            id: id.clone(),
            path: path.to_string(),
            data: Arc::new(data),
            md5,
            btime: now,
            mtime,
            visible_at,
            folder_copy: 0,
        });
        id
    }

    /// Uploads as `rclone` does: replacing what the name already holds.
    pub fn write(&self, path: &str, data: Vec<u8>, mtime: u64) {
        let identical = self
            .visible()
            .iter()
            .any(|o| o.path == path && *o.data == data);
        if !identical {
            self.remove_all(path);
            self.create(path, data, mtime);
        }
    }

    /// Every object a listing would show now.
    pub fn visible(&self) -> Vec<Object> {
        let now = self.clock.now();
        let state = self.lock();
        state
            .objects
            .iter()
            .filter(|o| o.visible_at <= now)
            .cloned()
            .collect()
    }

    /// The newest copy of a name, whether or not listings show it yet.
    pub fn read(&self, path: &str) -> Option<Arc<Vec<u8>>> {
        let state = self.lock();
        state
            .objects
            .iter()
            .rev()
            .find(|o| named(o, path))
            .map(|o| o.data.clone())
    }

    /// Names of all stored files, including ones listings do not show yet.
    pub fn paths(&self) -> Vec<String> {
        let state = self.lock();
        let mut paths: Vec<String> = state.objects.iter().map(|o| o.path.clone()).collect();
        paths.sort();
        paths.dedup();
        paths
    }

    pub fn copies(&self, path: &str) -> usize {
        self.lock()
            .objects
            .iter()
            .filter(|o| o.path == path)
            .count()
    }

    pub fn remove_all(&self, path: &str) {
        self.lock().objects.retain(|o| o.path != path);
    }

    /// Takes every copy of a name away until [`FakeDrive::put_back`].
    pub fn take(&self, path: &str) -> Vec<Object> {
        let mut state = self.lock();
        let (taken, kept) = state.objects.drain(..).partition(|o| o.path == path);
        state.objects = kept;
        taken
    }

    pub fn put_back(&self, objects: Vec<Object>) {
        self.lock().objects.extend(objects);
    }

    fn remove_object(&self, id: &str) {
        self.lock().objects.retain(|o| o.id != id);
    }

    pub fn total_bytes(&self) -> u64 {
        self.lock()
            .objects
            .iter()
            .map(|o| o.data.len() as u64)
            .sum()
    }

    pub fn stats(&self) -> Stats {
        self.lock().stats.clone()
    }

    pub fn reset_stats(&self) {
        self.lock().stats = Stats::default();
    }

    fn record_upload(&self, bytes: u64) {
        self.lock().stats.bytes_uploaded += bytes;
    }

    fn record_download(&self, path: &str, bytes: u64) {
        self.lock().stats.received(path, bytes);
    }
}
