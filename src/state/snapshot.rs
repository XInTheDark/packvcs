//! What one listing of the remote showed (SPEC §2.1).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use crate::backend::RemoteEntry;
use crate::ids::ContentId;
use crate::meta::{FileRef, Manifest, Op};

/// Listed files by path, keeping every copy of a duplicated name.
#[derive(Clone, Debug, Default)]
pub struct Listing {
    files: BTreeMap<String, Vec<RemoteEntry>>,
}

impl Listing {
    pub fn new(entries: Vec<RemoteEntry>) -> Self {
        let mut files: BTreeMap<String, Vec<RemoteEntry>> = BTreeMap::new();
        for entry in entries {
            files.entry(entry.path.clone()).or_default().push(entry);
        }
        Listing { files }
    }

    pub fn contains(&self, path: &str) -> bool {
        self.files.contains_key(path)
    }

    pub fn copies(&self, path: &str) -> &[RemoteEntry] {
        self.files.get(path).map_or(&[], Vec::as_slice)
    }

    /// Whether some copy has the declared size. Content is verified on read.
    pub fn is_available(&self, file: &FileRef) -> bool {
        self.copies(&file.path)
            .iter()
            .any(|e| e.size == file.file_size)
    }

    /// "missing or incomplete: …" naming whichever of `files` are not
    /// available, or nothing if all are.
    pub fn describe_unavailable<'a>(
        &self,
        files: impl Iterator<Item = &'a FileRef>,
    ) -> Option<String> {
        const SHOWN: usize = 5;
        let absent: BTreeSet<&str> = files
            .filter(|f| !self.is_available(f))
            .map(|f| f.path.as_str())
            .collect();
        if absent.is_empty() {
            return None;
        }
        let mut named: Vec<&str> = absent.iter().take(SHOWN).copied().collect();
        if absent.len() > SHOWN {
            named.push("...");
        }
        Some(format!("missing or incomplete: {}", named.join(", ")))
    }

    /// Whether some copy of `path` exists, for files whose size is not declared.
    pub fn paths(&self) -> impl Iterator<Item = &str> {
        self.files.keys().map(String::as_str)
    }

    /// Paths directly inside `dir`.
    pub fn paths_in<'a>(&'a self, dir: &str) -> impl Iterator<Item = &'a str> {
        let prefix = format!("{dir}/");
        self.files
            .keys()
            .filter(move |p| p.starts_with(&prefix))
            .map(String::as_str)
    }
}

/// `M_all`, `O_all` and the file listing.
#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    pub listing: Listing,
    pub manifests: BTreeMap<ContentId, Arc<Manifest>>,
    pub ops: BTreeMap<ContentId, Arc<Op>>,
}
