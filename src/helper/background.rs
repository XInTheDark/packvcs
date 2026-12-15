//! Running automatic compaction in a detached child process so `git push`
//! does not wait for it.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use uuid::Uuid;

use crate::backend::url::RemoteAddress;
use crate::compact::{self, Task};
use crate::env::Env;
use crate::error::{Context, Error, Result};

/// Set to `foreground` to run automatic compaction synchronously before
/// `git push` returns.
pub const AUTO_COMPACT_VAR: &str = "PACKVCS_AUTO_COMPACT";
/// Internal argument used when `git-remote-packvcs` re-executes itself in the
/// background.
pub const BACKGROUND_FLAG: &str = "--background-compact";
const LOG_FILE: &str = "auto-compact.log";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AutoCompact {
    Background,
    Foreground,
}

impl AutoCompact {
    pub fn from_env() -> Self {
        match std::env::var(AUTO_COMPACT_VAR).ok().as_deref() {
            Some("foreground") => AutoCompact::Foreground,
            _ => AutoCompact::Background,
        }
    }
}

pub fn log_path(state_dir: &Path, repo_uuid: Uuid) -> PathBuf {
    state_dir.join(repo_uuid.to_string()).join(LOG_FILE)
}

/// Surfaces a failure recorded by an earlier background compaction.
pub fn report_prior_failure(env: &Env, repo_uuid: Uuid) {
    let path = log_path(&env.dirs.state, repo_uuid);
    let Ok(text) = fs::read_to_string(&path) else {
        return;
    };
    let message = text.trim();
    if !message.is_empty() {
        env.warn(format!(
            "the previous background compaction failed: {message}"
        ));
    }
}

pub fn clear_failure_log(state_dir: &Path, repo_uuid: Uuid) {
    let path = log_path(state_dir, repo_uuid);
    let _ = fs::remove_file(path);
}

fn record_failure(log: &Path, error: &Error) {
    if let Some(parent) = log.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let _ = fs::write(log, format!("{error}\n"));
}

/// Detaches a child copy of the current `git-remote-packvcs` binary to run
/// compaction after the push session has released its locks.
pub fn spawn(env: &Env, address: &str, repo_uuid: Uuid) -> Result<()> {
    let exe = std::env::current_exe().context("locating git-remote-packvcs")?;
    let log = log_path(&env.dirs.state, repo_uuid);
    let mut command = Command::new(exe);
    command
        .arg(BACKGROUND_FLAG)
        .arg(address)
        .arg(&log)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    command.spawn().context("starting background compaction")?;
    Ok(())
}

/// Entry point of the detached compaction child.
pub fn run(env: Env, address: &str, log: &Path) -> Result<()> {
    let connector = RemoteAddress::parse(address)?.connector()?;
    let outcome = compact::maintain(
        &env,
        connector.as_ref(),
        Task::Compact,
        &compact::Options::default(),
    );
    match outcome {
        Ok(_) | Err(Error::Skipped(_)) => {
            let _ = fs::remove_file(log);
            Ok(())
        }
        Err(error) => {
            record_failure(log, &error);
            Err(error)
        }
    }
}
