//! A client's working repository, driven with the real `git`.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::Arc;

use sha2::Digest as _;

use super::Truth;
use crate::clock::Clock;
use crate::gitcli::{Git, plain_command};
use crate::ids::{ObjectFormat, Oid};

pub struct Scratch {
    pub root: PathBuf,
    clock: Arc<dyn Clock>,
    truth: Option<Truth>,
}

impl Scratch {
    pub fn new(root: &Path, format: ObjectFormat, clock: Arc<dyn Clock>) -> Self {
        let scratch = Scratch {
            root: root.to_path_buf(),
            clock,
            truth: None,
        };
        std::fs::create_dir_all(root).expect("working directory");
        let format = format!("--object-format={}", format.name());
        scratch.git(&["init", "--quiet", "--initial-branch=main", &format]);
        scratch
    }

    /// Another existing repository handled with the same settings.
    pub fn at(&self, root: PathBuf) -> Scratch {
        Scratch {
            root,
            clock: self.clock.clone(),
            truth: self.truth.clone(),
        }
    }

    pub(super) fn recording(mut self, truth: Truth) -> Self {
        self.truth = Some(truth);
        self
    }

    /// The repository as the engine sees it, ignoring the user's configuration.
    pub fn repo(&self) -> Git {
        Git::hermetic(self.root.join(".git"))
    }

    pub fn command(&self) -> Command {
        let mut command = plain_command();
        let date = format!("{} +0000", self.clock.now());
        command
            .current_dir(&self.root)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_AUTHOR_NAME", "A")
            .env("GIT_AUTHOR_EMAIL", "a@example.invalid")
            .env("GIT_COMMITTER_NAME", "C")
            .env("GIT_COMMITTER_EMAIL", "c@example.invalid")
            .env("GIT_AUTHOR_DATE", &date)
            .env("GIT_COMMITTER_DATE", &date)
            .args(["-c", "core.autocrlf=false", "-c", "protocol.allow=always"])
            // Background repacking would race the checks.
            .args(["-c", "maintenance.auto=false", "-c", "gc.auto=0"]);
        command
    }

    pub fn output(&self, args: &[&str]) -> Output {
        self.command().args(args).output().expect("run git")
    }

    pub fn git(&self, args: &[&str]) -> String {
        let output = self.output(args);
        assert!(
            output.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout)
            .trim_end()
            .to_string()
    }

    pub fn rev(&self, revision: &str) -> Oid {
        let hex = self.git(&["rev-parse", "--verify", revision]);
        hex.parse().expect("object id")
    }

    pub fn write(&self, path: &str, contents: &[u8]) {
        let target = self.root.join(path);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).expect("directories");
        }
        std::fs::write(target, contents).expect("write a file");
    }

    /// Commits everything in the working tree and returns the commit.
    pub fn commit(&self, message: &str) -> Oid {
        self.git(&["add", "--all"]);
        self.git(&["commit", "--quiet", "--allow-empty", "--message", message]);
        self.record_truth();
        self.rev("HEAD")
    }

    pub fn commit_file(&self, path: &str, contents: &[u8], message: &str) -> Oid {
        self.write(path, contents);
        self.commit(message)
    }

    fn record_truth(&self) {
        let Some(truth) = &self.truth else {
            return;
        };
        let listing = self.git(&["ls-tree", "-r", "-z", "--full-tree", "HEAD"]);
        let mut truth = truth.lock().unwrap_or_else(|e| e.into_inner());
        for line in listing.split('\0').filter(|l| !l.is_empty()) {
            let (meta, path) = line.split_once('\t').expect("ls-tree line");
            let fields: Vec<&str> = meta.split_whitespace().collect();
            let oid: Oid = fields[2].parse().expect("object id");
            if fields[0].starts_with("100") && !truth.contains_key(&oid) {
                let bytes = std::fs::read(self.root.join(path)).expect("committed file");
                truth.insert(oid, sha2::Sha256::digest(bytes).into());
            }
        }
    }
}
