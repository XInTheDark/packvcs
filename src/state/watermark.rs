//! Local monotonic watermarks (SPEC §2.3.3). They protect against listings that
//! lag behind a manifest this installation has already seen or written.

use std::collections::BTreeSet;
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{Context, Error, Result};
use crate::ids::ContentId;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Watermark {
    /// Tips this installation has read.
    #[serde(default)]
    pub highest_seen: BTreeSet<ContentId>,
    /// The last manifest this installation committed.
    #[serde(default)]
    pub last_written: Option<ContentId>,
}

/// The watermark file of one repository.
pub struct WatermarkStore {
    path: PathBuf,
}

impl WatermarkStore {
    pub fn new(state_dir: &Path, repo: uuid::Uuid) -> Self {
        WatermarkStore {
            path: state_dir.join(repo.to_string()).join("watermark.json"),
        }
    }

    pub fn load(&self) -> Result<Watermark> {
        match fs::read(&self.path) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| {
                Error::Integrity(format!(
                    "{} is damaged ({e}); run `packvcs doctor --reset-watermarks`",
                    self.path.display()
                ))
            }),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(Watermark::default()),
            Err(e) => Err(Error::from(e).context(self.path.display())),
        }
    }

    /// Applies a change atomically with respect to other packvcs processes.
    pub fn update(&self, change: impl FnOnce(&mut Watermark)) -> Result<()> {
        let dir = self
            .path
            .parent()
            .ok_or_else(|| Error::Io("watermark path has no parent".into()))?;
        fs::create_dir_all(dir).context(dir.display())?;
        let _guard = lock(dir)?;
        let before = self.load()?;
        let mut after = before.clone();
        change(&mut after);
        if after == before {
            return Ok(());
        }
        let mut staged = tempfile::NamedTempFile::new_in(dir)?;
        let bytes = serde_json::to_vec(&after).map_err(|e| Error::Io(e.to_string()))?;
        staged.write_all(&bytes)?;
        staged.as_file().sync_all()?;
        staged
            .persist(&self.path)
            .map_err(|e| Error::from(e.error).context(self.path.display()))?;
        Ok(())
    }

    /// The explicit way out when a repository was deliberately rolled back.
    pub fn reset(&self) -> Result<()> {
        match fs::remove_file(&self.path) {
            Err(e) if e.kind() != ErrorKind::NotFound => {
                Err(Error::from(e).context(self.path.display()))
            }
            _ => Ok(()),
        }
    }
}

fn lock(dir: &Path) -> Result<File> {
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("watermark.lock"))
        .context(dir.display())?;
    file.lock().context("locking the watermark")?;
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn updates_persist_and_can_be_reset() {
        let dir = tempfile::tempdir().unwrap();
        let store = WatermarkStore::new(dir.path(), uuid::Uuid::nil());
        assert_eq!(store.load().unwrap(), Watermark::default());
        let id = ContentId::of(b"m");
        store.update(|w| w.last_written = Some(id)).unwrap();
        assert_eq!(store.load().unwrap().last_written, Some(id));
        store.reset().unwrap();
        store.reset().unwrap();
        assert_eq!(store.load().unwrap(), Watermark::default());
    }

    #[test]
    fn a_damaged_file_names_the_way_out() {
        let dir = tempfile::tempdir().unwrap();
        let store = WatermarkStore::new(dir.path(), uuid::Uuid::nil());
        store
            .update(|w| w.last_written = Some(ContentId::of(b"m")))
            .unwrap();
        fs::write(&store.path, b"{").unwrap();
        let message = store.load().unwrap_err().to_string();
        assert!(message.contains("--reset-watermarks"));
    }
}
