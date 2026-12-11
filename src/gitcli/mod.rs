//! Running the user's `git`. Delta compression and repository writes are always
//! delegated to it (SPEC §0).

mod batch;
mod history;
mod packing;

use std::ffi::{OsStr, OsString};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};

pub use batch::{BatchReader, ObjectInfo};
pub use history::{AttributeSet, Occurrence};
pub use packing::{Incoming, ObjectCheck, PackOptions, index_pack_file};

use crate::error::{Context, Error, Result};
use crate::ids::{ObjectFormat, Oid};

/// Variables that would redirect a command aimed at another repository.
const REPOSITORY_VARIABLES: [&str; 9] = [
    "GIT_DIR",
    "GIT_COMMON_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_NAMESPACE",
    "GIT_QUARANTINE_PATH",
    "GIT_SHALLOW_FILE",
];

/// Settings passed down from `git -c`, which private repositories must ignore.
const CONFIG_VARIABLES: [&str; 2] = ["GIT_CONFIG_PARAMETERS", "GIT_CONFIG_COUNT"];

/// One repository, addressed explicitly.
#[derive(Clone, Debug)]
pub struct Git {
    git_dir: PathBuf,
    /// Set for private repositories that must ignore the user's configuration.
    isolated: bool,
}

/// The `git` executable, outside any repository.
pub fn plain_command() -> Command {
    let mut command = Command::new(std::env::var_os("PACKVCS_GIT").unwrap_or_else(|| "git".into()));
    command
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("LC_ALL", "C");
    command
}

impl Git {
    /// The repository at `git_dir`, honoring the caller's environment.
    pub fn at(git_dir: impl Into<PathBuf>) -> Self {
        Git {
            git_dir: git_dir.into(),
            isolated: false,
        }
    }

    /// The repository at `git_dir`, ignoring system and user configuration.
    pub fn hermetic(git_dir: impl Into<PathBuf>) -> Self {
        Git {
            git_dir: git_dir.into(),
            isolated: true,
        }
    }

    /// Finds the repository containing `directory`.
    pub fn discover(directory: &Path) -> Result<Self> {
        let mut command = plain_command();
        command
            .current_dir(directory)
            .args(["rev-parse", "--absolute-git-dir"]);
        let output = checked("rev-parse", command.output())?;
        let path = String::from_utf8_lossy(&output).trim().to_string();
        Ok(Git::at(path))
    }

    /// Creates an empty bare repository used as a private object store.
    pub fn init_scratch(path: &Path, format: ObjectFormat) -> Result<Self> {
        let git = Git {
            git_dir: path.to_path_buf(),
            isolated: true,
        };
        let mut command = plain_command();
        git.isolate(&mut command);
        command
            .args(["init", "--quiet", "--bare"])
            .arg(format!("--object-format={}", format.name()))
            .arg(path);
        checked("init", command.output())?;
        Ok(git)
    }

    pub fn git_dir(&self) -> &Path {
        &self.git_dir
    }

    fn isolate(&self, command: &mut Command) {
        for name in REPOSITORY_VARIABLES.into_iter().chain(CONFIG_VARIABLES) {
            command.env_remove(name);
        }
        command.env("GIT_CONFIG_NOSYSTEM", "1").env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        );
    }

    pub fn command(&self) -> Command {
        let mut command = plain_command();
        if self.isolated {
            self.isolate(&mut command);
        }
        let mut git_dir = OsString::from("--git-dir=");
        git_dir.push(&self.git_dir);
        command.arg(git_dir).args([
            "-c",
            "core.quotePath=false",
            "-c",
            "log.showSignature=false",
        ]);
        command
    }

    pub fn run<I: IntoIterator<Item = S>, S: AsRef<OsStr>>(&self, args: I) -> Result<Vec<u8>> {
        let mut command = self.command();
        command.args(args);
        let name = describe(&command);
        checked(&name, command.output())
    }

    pub fn run_with_input<I, S>(&self, args: I, input: &[u8]) -> Result<Vec<u8>>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let mut command = self.command();
        command.args(args);
        let name = describe(&command);
        checked(&name, feed(command, input, Stdio::piped()))
    }

    /// Runs a command and returns its trimmed output, or `None` on exit code 1.
    fn query(&self, args: &[&str]) -> Result<Option<String>> {
        let mut command = self.command();
        command.args(args);
        let output = command.output().map_err(spawn_failure)?;
        match output.status.code() {
            Some(0) => Ok(Some(
                String::from_utf8_lossy(&output.stdout).trim().to_string(),
            )),
            Some(1) => Ok(None),
            _ => Err(failure(&describe(&command), &output)),
        }
    }

    pub fn object_format(&self) -> Result<ObjectFormat> {
        let text = self.run(["rev-parse", "--show-object-format"])?;
        String::from_utf8_lossy(&text).trim().parse()
    }

    /// The object a revision names, without peeling.
    pub fn resolve(&self, revision: &str) -> Result<Option<Oid>> {
        let found = self.query(&[
            "rev-parse",
            "--verify",
            "--quiet",
            "--end-of-options",
            revision,
        ])?;
        found.map(|hex| hex.parse()).transpose()
    }

    /// The commit a revision peels to, or `None` if it does not lead to one.
    pub fn peel_to_commit(&self, oid: Oid) -> Result<Option<Oid>> {
        self.resolve(&format!("{oid}^{{commit}}"))
    }

    /// Whether commit `ancestor` is reachable from commit `descendant`.
    pub fn is_ancestor(&self, ancestor: Oid, descendant: Oid) -> Result<bool> {
        let args = [
            "merge-base",
            "--is-ancestor",
            &ancestor.to_string(),
            &descendant.to_string(),
        ];
        Ok(self.query(&args)?.is_some())
    }

    pub fn config_bool(&self, key: &str) -> Result<bool> {
        let value = self.query(&["config", "--type=bool", "--get", key])?;
        Ok(value.as_deref() == Some("true"))
    }

    /// The object format, and whether history is cut short, from one process.
    pub fn probe(&self) -> Result<(ObjectFormat, bool)> {
        let text = self.run([
            "rev-parse",
            "--show-object-format",
            "--is-shallow-repository",
        ])?;
        let text = String::from_utf8_lossy(&text);
        let mut lines = text.lines();
        let format = lines.next().unwrap_or_default().trim().parse()?;
        Ok((format, lines.next() == Some("true")))
    }

    /// The branch `HEAD` names, or `None` while it is detached.
    pub fn head_branch(&self) -> Result<Option<String>> {
        self.query(&["symbolic-ref", "--quiet", "HEAD"])
    }

    pub fn has_refs(&self) -> Result<bool> {
        Ok(!self.run(["for-each-ref", "--count=1"])?.is_empty())
    }

    /// The time `date` names, as `--since` would read it.
    pub fn parse_date(&self, date: &str) -> Result<i64> {
        let output = self.run(["rev-parse".to_string(), format!("--since={date}")])?;
        let text = String::from_utf8_lossy(&output);
        text.trim()
            .strip_prefix("--max-age=")
            .and_then(|seconds| seconds.parse().ok())
            .ok_or_else(|| Error::Usage(format!("cannot read the date `{date}`")))
    }

    /// An absolute path inside the repository, as git itself would resolve it.
    pub fn path_of(&self, name: &str) -> Result<PathBuf> {
        let out = self.run(["rev-parse", "--path-format=absolute", "--git-path", name])?;
        Ok(PathBuf::from(
            String::from_utf8_lossy(&out).trim().to_string(),
        ))
    }
}

fn describe(command: &Command) -> String {
    command
        .get_args()
        .map(|a| a.to_string_lossy())
        .find(|a| !a.starts_with('-') && !a.contains('='))
        .map_or_else(|| "git".to_string(), |a| a.into_owned())
}

fn spawn_failure(error: std::io::Error) -> Error {
    Error::Io(format!("cannot run git: {error}"))
}

fn failure(name: &str, output: &Output) -> Error {
    Error::Io(format!(
        "git {name} failed ({}): {}",
        output.status,
        String::from_utf8_lossy(&output.stderr).trim()
    ))
}

fn checked(name: &str, output: std::io::Result<Output>) -> Result<Vec<u8>> {
    let output = output.map_err(spawn_failure)?;
    if !output.status.success() {
        return Err(failure(name, &output));
    }
    Ok(output.stdout)
}

/// Writes `input` while draining the child's output, so neither pipe can stall.
fn feed(mut command: Command, input: &[u8], stdout: Stdio) -> std::io::Result<Output> {
    command
        .stdin(Stdio::piped())
        .stdout(stdout)
        .stderr(Stdio::piped());
    let mut child = command.spawn()?;
    let mut pipe = child.stdin.take();
    std::thread::scope(|scope| {
        let writer = scope.spawn(move || match pipe.as_mut() {
            // A child that exits early reports why through its status.
            Some(stdin) => stdin.write_all(input).ok(),
            None => None,
        });
        let output = child.wait_with_output();
        writer.join().ok();
        output
    })
}

/// Collects a child's stderr on a thread so it cannot block the child.
fn drain_stderr(child: &mut Child) -> std::thread::JoinHandle<Vec<u8>> {
    let stderr = child.stderr.take();
    std::thread::spawn(move || {
        let mut collected = Vec::new();
        if let Some(mut stderr) = stderr {
            stderr.read_to_end(&mut collected).ok();
        }
        collected
    })
}

/// Runs a command that writes a large result into `target`.
fn run_to_file(git: &Git, args: &[String], input: &[u8], target: &Path) -> Result<()> {
    let mut command = git.command();
    command.args(args);
    let name = describe(&command);
    let file = std::fs::File::create(target).context(target.display())?;
    checked(&name, feed(command, input, Stdio::from(file))).map(drop)
}
