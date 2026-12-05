//! The lock serializing `rclone dedupe` against sessions (SPEC §1.2, §2.8.A.3).
//!
//! Every session holds it shared for its lifetime; dedupe takes it exclusively
//! with a timeout and is skipped on contention. Processes other than packvcs,
//! such as `rclone mount`, are outside it.

use std::fs::{File, OpenOptions, TryLockError};
use std::path::Path;
use std::time::{Duration, Instant};

use crate::error::{Context, Error, Result};

const FILE_NAME: &str = "rclone-conf.lock";
const POLL: Duration = Duration::from_millis(50);
pub const EXCLUSIVE_TIMEOUT: Duration = Duration::from_secs(5);

/// Held until dropped.
#[derive(Debug)]
pub struct ConfLock {
    _file: File,
}

fn open(state_dir: &Path) -> Result<File> {
    std::fs::create_dir_all(state_dir).context("creating the state directory")?;
    OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(state_dir.join(FILE_NAME))
        .context("opening the rclone configuration lock")
}

/// Joins the sessions. Blocks only while a dedupe is running.
pub fn shared(state_dir: &Path) -> Result<ConfLock> {
    let file = open(state_dir)?;
    file.lock_shared()
        .context("locking the rclone configuration")?;
    Ok(ConfLock { _file: file })
}

/// Waits up to `timeout` for every session to end. `Ok(None)` means they did not.
pub fn try_exclusive(state_dir: &Path, timeout: Duration) -> Result<Option<ConfLock>> {
    let file = open(state_dir)?;
    // Real time: this waits on other processes, whatever the injected clock says.
    let deadline = Instant::now() + timeout;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(Some(ConfLock { _file: file })),
            Err(TryLockError::WouldBlock) if Instant::now() < deadline => {
                std::thread::sleep(POLL);
            }
            Err(TryLockError::WouldBlock) => return Ok(None),
            Err(TryLockError::Error(e)) => {
                return Err(Error::from(e).context("locking the rclone configuration"));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sessions_share_and_dedupe_waits_for_all_of_them() {
        let dir = tempfile::tempdir().unwrap();
        let first = shared(dir.path()).unwrap();
        let second = shared(dir.path()).unwrap();
        let short = Duration::from_millis(120);
        assert!(try_exclusive(dir.path(), short).unwrap().is_none());
        drop(first);
        assert!(try_exclusive(dir.path(), short).unwrap().is_none());
        drop(second);
        let exclusive = try_exclusive(dir.path(), short).unwrap();
        assert!(exclusive.is_some());
        assert!(try_exclusive(dir.path(), short).unwrap().is_none());
        drop(exclusive);
        assert!(try_exclusive(dir.path(), short).unwrap().is_some());
    }
}
