//! A repository in a directory: an `rclone mount`, a synced folder, or a disk.
//!
//! Uploads reach the real remote whenever the file system gets to them, so this
//! transport never claims confirmed durability.

use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use super::rclone::vfs::VfsRefresh;
use super::{
    Backend, BackendCapabilities, Connector, DurabilityClass, PutReceipt, PutSource, RemoteEntry,
};
use crate::digest::Digests;
use crate::env::Env;
use crate::error::{Context, Error, Result, corrupt};
use crate::meta::layout::{ALL_DIRS, PARTIAL_SUFFIX};

pub struct MountConnector {
    pub root: PathBuf,
}

impl Connector for MountConnector {
    fn connect(&self, env: &Env) -> Result<Box<dyn Backend>> {
        let refresh = VfsRefresh::from_process_env(env)?;
        Ok(Box::new(MountBackend::new(self.root.clone(), refresh)))
    }

    fn describe(&self) -> String {
        self.root.display().to_string()
    }
}

pub struct MountBackend {
    root: PathBuf,
    refresh: Option<VfsRefresh>,
}

impl MountBackend {
    pub fn new(root: PathBuf, refresh: Option<VfsRefresh>) -> Self {
        MountBackend { root, refresh }
    }

    fn resolve(&self, path: &str) -> Result<PathBuf> {
        let plain = !path.is_empty()
            && path
                .split('/')
                .all(|part| !matches!(part, "" | "." | "..") && !part.contains('\\'));
        if !plain {
            return corrupt(format!("unsafe repository path `{path}`"));
        }
        Ok(self.root.join(path))
    }

    fn refresh_listing(&self) {
        if let Some(refresh) = &self.refresh {
            refresh.refresh(&self.root);
        }
    }

    fn read_directory(&self, dir: &str) -> Result<Vec<RemoteEntry>> {
        let path = self.resolve(dir)?;
        let reader = match fs::read_dir(&path) {
            Ok(reader) => reader,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(Error::from(e).context(path.display())),
        };
        let mut entries = Vec::new();
        for item in reader {
            let item = item.context(path.display())?;
            // A file may vanish between listing and inspection.
            let Ok(metadata) = item.metadata() else {
                continue;
            };
            if let (true, Some(name)) = (metadata.is_file(), item.file_name().to_str()) {
                entries.push(entry(format!("{dir}/{name}"), metadata.len()));
            }
        }
        entries.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(entries)
    }

    fn already_present(&self, target: &Path, expected: &Digests) -> bool {
        let same_size = fs::metadata(target).is_ok_and(|m| m.len() == expected.size);
        same_size
            && File::open(target)
                .and_then(|mut f| Digests::of_reader(&mut f))
                .is_ok_and(|found| found.blake3 == expected.blake3)
    }
}

fn entry(path: String, size: u64) -> RemoteEntry {
    RemoteEntry {
        path,
        size,
        ..RemoteEntry::default()
    }
}

/// Writes through a temporary name so readers never see a partial file.
fn write_atomically(target: &Path, source: PutSource<'_>) -> Result<()> {
    let parent = target
        .parent()
        .ok_or_else(|| Error::Io("target has no parent directory".into()))?;
    fs::create_dir_all(parent).context(parent.display())?;
    let mut staged = tempfile::Builder::new()
        .prefix(".upload-")
        .suffix(PARTIAL_SUFFIX)
        .tempfile_in(parent)
        .context(parent.display())?;
    match source {
        PutSource::Bytes(bytes) => staged.write_all(bytes)?,
        PutSource::File(path) => {
            io::copy(&mut File::open(path)?, staged.as_file_mut())?;
        }
    }
    staged.as_file().sync_all().context("flushing an upload")?;
    staged
        .persist(target)
        .map_err(|e| Error::from(e.error).context(target.display()))?;
    Ok(())
}

impl Backend for MountBackend {
    fn fs_info(&self) -> Result<BackendCapabilities> {
        Ok(BackendCapabilities::default())
    }

    fn list(&self, dir: &str) -> Result<Vec<RemoteEntry>> {
        self.refresh_listing();
        self.read_directory(dir)
    }

    fn create_directories(&self) -> Result<()> {
        for dir in ALL_DIRS {
            let target = self.resolve(dir)?;
            fs::create_dir_all(&target).context(target.display())?;
        }
        Ok(())
    }

    fn list_tree(&self) -> Result<Vec<RemoteEntry>> {
        self.refresh_listing();
        let mut entries = Vec::new();
        for dir in ALL_DIRS {
            entries.extend(self.read_directory(dir)?);
        }
        Ok(entries)
    }

    fn stat(&self, path: &str, _with_metadata: bool) -> Result<Option<RemoteEntry>> {
        let target = self.resolve(path)?;
        match fs::metadata(&target) {
            Ok(m) if m.is_file() => Ok(Some(entry(path.to_string(), m.len()))),
            Ok(_) => Ok(None),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(Error::from(e).context(target.display())),
        }
    }

    fn get(&self, path: &str, range: Option<(u64, u64)>, sink: &mut dyn Write) -> Result<()> {
        let target = self.resolve(path)?;
        let mut file = File::open(&target).context(target.display())?;
        match range {
            None => {
                io::copy(&mut file, sink).context(target.display())?;
            }
            Some((offset, length)) => {
                file.seek(SeekFrom::Start(offset))?;
                let copied = io::copy(&mut file.take(length), sink).context(target.display())?;
                if copied != length {
                    return corrupt(format!("{path} ends before the requested range"));
                }
            }
        }
        Ok(())
    }

    fn put_immutable(
        &self,
        path: &str,
        source: PutSource<'_>,
        expected: &Digests,
    ) -> Result<PutReceipt> {
        let target = self.resolve(path)?;
        if !self.already_present(&target, expected) {
            write_atomically(&target, source)?;
        }
        Ok(PutReceipt::LocalOnly)
    }

    fn delete(&self, path: &str) -> Result<()> {
        let target = self.resolve(path)?;
        match fs::remove_file(&target) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => {
                Err(Error::from(e).context(target.display()))
            }
            _ => Ok(()),
        }
    }

    fn durability_class(&self) -> DurabilityClass {
        DurabilityClass::MountBestEffort
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::get_bytes;

    fn backend() -> (tempfile::TempDir, MountBackend) {
        let dir = tempfile::tempdir().unwrap();
        let backend = MountBackend::new(dir.path().join("repo"), None);
        (dir, backend)
    }

    #[test]
    fn files_round_trip_with_ranges() {
        let (_dir, backend) = backend();
        let digests = Digests::of(b"0123456789");
        backend
            .put_immutable("packs/a", PutSource::Bytes(b"0123456789"), &digests)
            .unwrap();
        assert_eq!(get_bytes(&backend, "packs/a", 100).unwrap(), b"0123456789");
        let mut part = Vec::new();
        backend.get("packs/a", Some((2, 3)), &mut part).unwrap();
        assert_eq!(part, b"234");
        assert!(
            backend
                .get("packs/a", Some((8, 5)), &mut Vec::new())
                .is_err()
        );
        assert_eq!(
            backend.list("packs").unwrap(),
            vec![entry("packs/a".into(), 10)]
        );
    }

    #[test]
    fn a_truncated_copy_is_rewritten() {
        let (dir, backend) = backend();
        let digests = Digests::of(b"complete");
        fs::create_dir_all(dir.path().join("repo/ops")).unwrap();
        fs::write(dir.path().join("repo/ops/x"), b"partial!").unwrap();
        backend
            .put_immutable("ops/x", PutSource::Bytes(b"complete"), &digests)
            .unwrap();
        assert_eq!(get_bytes(&backend, "ops/x", 100).unwrap(), b"complete");
        assert_eq!(
            backend.list("ops").unwrap().len(),
            1,
            "no temporary file remains"
        );
    }

    #[test]
    fn absent_things_are_empty_and_deletion_is_idempotent() {
        let (_dir, backend) = backend();
        assert!(backend.list_tree().unwrap().is_empty());
        assert!(backend.stat("config.toml", false).unwrap().is_none());
        backend.delete("ops/none").unwrap();
    }

    #[test]
    fn paths_cannot_escape_the_repository() {
        let (_dir, backend) = backend();
        for path in ["../x", "ops/../../x", "/etc/passwd", "ops//x"] {
            assert!(backend.stat(path, false).is_err(), "{path}");
        }
    }
}
