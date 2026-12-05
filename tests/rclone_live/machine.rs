//! One user's machine: its own packvcs directories and git configuration, driving
//! the real binaries.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

pub struct Machine {
    pub root: PathBuf,
    /// Extra environment, such as a configured rclone remote.
    pub environment: BTreeMap<String, String>,
}

pub fn text(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

/// Deterministic incompressible bytes.
pub fn noise(seed: u64, length: usize) -> Vec<u8> {
    let mut hasher = blake3::Hasher::new();
    hasher.update(&seed.to_le_bytes());
    let mut out = vec![0; length];
    hasher.finalize_xof().fill(&mut out);
    out
}

impl Machine {
    /// A machine with an empty `rclone` configuration of its own.
    pub fn new(base: &Path, name: &str) -> Machine {
        let root = base.join(name);
        std::fs::create_dir_all(&root).expect("machine directory");
        let config = root.join("rclone.conf");
        std::fs::write(&config, "").expect("rclone configuration");
        let environment = [("RCLONE_CONFIG".into(), config.display().to_string())].into();
        Machine { root, environment }
    }

    /// A machine that knows the user's configured remotes.
    pub fn with_user_remotes(base: &Path, name: &str) -> Machine {
        let mut machine = Machine::new(base, name);
        machine.environment.remove("RCLONE_CONFIG");
        machine
    }

    fn command(&self, program: impl Into<OsString>, directory: &Path) -> Command {
        let helper = PathBuf::from(env!("CARGO_BIN_EXE_git-remote-packvcs"));
        let mut path = OsString::from(helper.parent().expect("binaries"));
        path.push(":");
        path.push(std::env::var_os("PATH").unwrap_or_default());
        let mut command = Command::new(program.into());
        command
            .current_dir(directory)
            .env("PATH", path)
            .env("PACKVCS_STATE_DIR", self.root.join("state"))
            .env("PACKVCS_CONFIG_DIR", self.root.join("config"))
            .env("PACKVCS_CACHE_DIR", self.root.join("cache"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_AUTHOR_NAME", "A")
            .env("GIT_AUTHOR_EMAIL", "a@example.invalid")
            .env("GIT_COMMITTER_NAME", "C")
            .env("GIT_COMMITTER_EMAIL", "c@example.invalid")
            .envs(&self.environment);
        command
    }

    pub fn directory(&self, repository: &str) -> PathBuf {
        self.root.join(repository)
    }

    pub fn git_output(&self, directory: &Path, args: &[&str]) -> Output {
        self.command("git", directory)
            .args(["-c", "maintenance.auto=false", "-c", "gc.auto=0"])
            .args(args)
            .output()
            .expect("run git")
    }

    pub fn git(&self, directory: &Path, args: &[&str]) -> String {
        let output = self.git_output(directory, args);
        assert!(output.status.success(), "git {args:?}: {}", text(&output));
        String::from_utf8_lossy(&output.stdout)
            .trim_end()
            .to_string()
    }

    pub fn packvcs_output(&self, args: &[&str]) -> Output {
        self.command(env!("CARGO_BIN_EXE_packvcs"), &self.root)
            .args(args)
            .output()
            .expect("run packvcs")
    }

    pub fn packvcs(&self, args: &[&str]) -> String {
        let output = self.packvcs_output(args);
        assert!(
            output.status.success(),
            "packvcs {args:?}: {}",
            text(&output)
        );
        text(&output)
    }

    /// A new working repository whose `origin` is `address`.
    pub fn repository(&self, name: &str, address: &str) -> PathBuf {
        let directory = self.directory(name);
        std::fs::create_dir_all(&directory).expect("repository directory");
        self.git(&directory, &["init", "--quiet", "--initial-branch=main"]);
        let url = format!("packvcs::{address}");
        self.git(&directory, &["remote", "add", "origin", &url]);
        directory
    }

    pub fn commit(&self, directory: &Path, file: &str, data: &[u8]) {
        std::fs::write(directory.join(file), data).expect("write");
        self.git(directory, &["add", "--all"]);
        self.git(directory, &["commit", "--quiet", "--message", file]);
    }

    /// Clones into a new directory, checks it, and returns the checkout.
    pub fn verified_clone(&self, name: &str, address: &str) -> PathBuf {
        let url = format!("packvcs::{address}");
        let args = [
            "-c",
            "fetch.fsckObjects=true",
            "clone",
            "--quiet",
            &url,
            name,
        ];
        self.git(&self.root, &args);
        let directory = self.directory(name);
        self.git(&directory, &["fsck", "--full", "--strict"]);
        directory
    }
}

/// Pushes, fetches, compacts and collects, checking the result with fresh clones.
pub fn full_cycle(alice: &Machine, bob: &Machine, address: &str) {
    alice.packvcs(&["init", address]);
    let work = alice.repository("work", address);
    alice.commit(&work, "readme", b"hello\n");
    let large = noise(1, 5 << 20);
    alice.commit(&work, "large.bin", &large);
    alice.git(&work, &["tag", "--annotate", "--message", "v1", "v1"]);
    alice.git(&work, &["push", "--quiet", "origin", "main", "v1"]);
    let theirs = bob.verified_clone("copy", address);
    assert_eq!(
        std::fs::read(theirs.join("large.bin")).expect("read"),
        large
    );
    bob.commit(&theirs, "from-bob", b"hi\n");
    bob.git(&theirs, &["push", "--quiet", "origin", "main"]);
    alice.git(&work, &["pull", "--quiet", "--ff-only", "origin", "main"]);
    assert!(alice.packvcs(&["compact", address]).contains("folded"));
    let mut edited = large.clone();
    edited[2_000_000] ^= 1;
    alice.commit(&work, "large.bin", &edited);
    alice.git(&work, &["push", "--quiet", "origin", "main"]);
    alice.packvcs(&["compact", address, "--full"]);
    alice.packvcs(&["gc", address]);
    assert!(
        alice
            .packvcs(&["verify", address])
            .contains("no problems found")
    );
    let fresh = alice.verified_clone("fresh", address);
    assert_eq!(
        std::fs::read(fresh.join("large.bin")).expect("read"),
        edited
    );
    assert_eq!(
        alice.git(&fresh, &["rev-parse", "HEAD"]),
        alice.git(&work, &["rev-parse", "HEAD"])
    );
}
