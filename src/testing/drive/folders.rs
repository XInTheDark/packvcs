//! Folders. Drive identifies them by id, so one name can exist twice, and a name
//! then resolves to only one of them.

use super::{FakeDrive, Object};

/// The folder part of a path; empty at the repository root.
pub(super) fn folder_of(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(dir, _)| dir)
}

/// Whether looking `path` up by name reaches this object.
pub(super) fn named(object: &Object, path: &str) -> bool {
    object.folder_copy == 0 && object.path == path
}

impl FakeDrive {
    /// As `mkdir`: does nothing if a folder of this name exists.
    pub fn make_folder(&self, name: &str) {
        self.lock().folders.entry(name.to_string()).or_insert(1);
    }

    /// How many folders share this name.
    pub fn folder_copies(&self, name: &str) -> u32 {
        self.lock().folders.get(name).copied().unwrap_or(0)
    }

    /// Every folder, a name appearing once per folder carrying it.
    pub(super) fn folder_names(&self) -> Vec<String> {
        let state = self.lock();
        let repeated = |(name, count): (&String, &u32)| vec![name.clone(); *count as usize];
        state.folders.iter().flat_map(repeated).collect()
    }

    /// Moves the newest object called `path` into another folder of the same
    /// name, as an upload by a writer that did not see the first one would.
    pub fn split_off(&self, path: &str) {
        let mut state = self.lock();
        let copies = state
            .folders
            .entry(folder_of(path).to_string())
            .or_insert(1);
        let added = *copies;
        *copies += 1;
        if let Some(object) = state.objects.iter_mut().rev().find(|o| o.path == path) {
            object.folder_copy = added;
        }
    }

    /// As `rclone dedupe` does before looking at files.
    pub fn merge_folders(&self) {
        let mut state = self.lock();
        state.folders.values_mut().for_each(|copies| *copies = 1);
        state.objects.iter_mut().for_each(|o| o.folder_copy = 0);
    }
}
