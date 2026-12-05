//! Creating and installing packs.

use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::process::{ChildStdin, Stdio};

use super::{Git, checked, drain_stderr, plain_command, run_to_file};
use crate::error::{Context, Error, Result};
use crate::ids::{ObjectFormat, Oid};

/// Blobs at least this large make delta search single-threaded.
const LARGE_OBJECT: u64 = 1 << 20;
const MAX_THREADS: u64 = 4;

#[derive(Clone, Copy, Debug)]
pub struct PackOptions {
    pub window: u64,
    pub depth: u64,
    /// Memory budget for delta search across all threads.
    pub memory: u64,
    pub largest_object: u64,
}

impl PackOptions {
    /// `--window-memory` applies per thread, so the budget is divided (issue B1).
    fn arguments(&self) -> Vec<String> {
        let threads = if self.largest_object >= LARGE_OBJECT {
            1
        } else {
            let available = std::thread::available_parallelism().map_or(1, |n| n.get() as u64);
            available.clamp(1, MAX_THREADS)
        };
        vec![
            "pack-objects".into(),
            "--stdout".into(),
            "--quiet".into(),
            "--delta-base-offset".into(),
            format!("--window={}", self.window),
            format!("--depth={}", self.depth),
            format!("--window-memory={}", (self.memory / threads).max(1 << 20)),
            format!("--threads={threads}"),
        ]
    }
}

impl Git {
    /// Packs exactly the listed objects into `target`. The list is explicit and
    /// never `--revs`: chunked blobs are deliberately absent from Git packs.
    pub fn pack_objects(
        &self,
        objects: &[(Oid, Vec<u8>)],
        options: PackOptions,
        target: &Path,
    ) -> Result<()> {
        let mut sorted: Vec<&(Oid, Vec<u8>)> = objects.iter().collect();
        sorted.sort_by_key(|a| a.0);
        let mut input = Vec::new();
        for (oid, hint) in sorted {
            input.extend_from_slice(oid.to_string().as_bytes());
            input.push(b' ');
            input.extend(hint.iter().map(|&b| if b == b'\n' { b'_' } else { b }));
            input.push(b'\n');
        }
        run_to_file(self, &options.arguments(), &input, target)
    }

    /// Installs a pack streamed by `write`. Returns the hash of the `.keep` file
    /// if git created one.
    pub fn index_pack_stdin(
        &self,
        keep: &str,
        strict: bool,
        write: impl FnOnce(&mut dyn Write) -> Result<()>,
    ) -> Result<Option<String>> {
        let mut command = self.command();
        command.args(["index-pack", "--stdin"]);
        command.arg(format!("--keep={keep}"));
        if strict {
            command.arg("--strict");
        }
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn().context("starting git index-pack")?;
        let errors = drain_stderr(&mut child);
        let produced = send(child.stdin.take(), write);
        let output = child
            .wait_with_output()
            .context("waiting for git index-pack")?;
        let stderr = errors.join().unwrap_or_default();
        if !output.status.success() {
            return Err(Error::Io(format!(
                "git index-pack failed ({}): {}",
                output.status,
                String::from_utf8_lossy(&stderr).trim()
            )));
        }
        produced?;
        Ok(parse_keep(&output.stdout))
    }

    /// Whether everything reachable from `tips` is present, as `connected.c` asks.
    pub fn is_connected(&self, tips: &[Oid]) -> Result<bool> {
        let input: String = tips.iter().map(|o| format!("{o}\n")).collect();
        let mut command = self.command();
        command.args([
            "rev-list",
            "--objects",
            "--quiet",
            "--stdin",
            "--not",
            "--all",
        ]);
        let output = super::feed(command, input.as_bytes(), Stdio::null())
            .context("running git rev-list")?;
        Ok(output.status.success())
    }
}

/// Runs the producer against the child's input and closes it.
fn send(stdin: Option<ChildStdin>, write: impl FnOnce(&mut dyn Write) -> Result<()>) -> Result<()> {
    let stdin: ChildStdin = stdin.ok_or_else(|| Error::Io("git index-pack has no input".into()))?;
    let mut buffered = BufWriter::with_capacity(1 << 20, stdin);
    let result = write(&mut buffered);
    let flushed = buffered.flush();
    result?;
    match flushed {
        Err(e) if e.kind() != io::ErrorKind::BrokenPipe => Err(e.into()),
        _ => Ok(()),
    }
}

fn parse_keep(stdout: &[u8]) -> Option<String> {
    String::from_utf8_lossy(stdout)
        .lines()
        .find_map(|line| line.strip_prefix("keep\t"))
        .map(|hash| hash.trim().to_string())
}

/// Writes the `.idx` of a pack file. Runs outside any repository so git does not
/// compare every object with one already stored.
pub fn index_pack_file(pack: &Path, format: ObjectFormat) -> Result<PathBuf> {
    let index = pack.with_extension("idx");
    let directory = pack
        .parent()
        .ok_or_else(|| Error::Io("pack file has no directory".into()))?;
    let mut command = plain_command();
    command
        .current_dir(directory)
        .env_remove("GIT_DIR")
        .env("GIT_CEILING_DIRECTORIES", directory)
        .arg("index-pack")
        .arg(format!("--object-format={}", format.name()))
        .arg("--no-rev-index")
        .arg("-o")
        .arg(&index)
        .arg(pack);
    checked("index-pack", command.output())?;
    Ok(index)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_memory_budget_is_shared_between_threads() {
        let options = |largest| PackOptions {
            window: 50,
            depth: 50,
            memory: 256 << 20,
            largest_object: largest,
        };
        let large = options(8 << 20).arguments();
        assert!(large.contains(&"--threads=1".to_string()));
        assert!(large.contains(&format!("--window-memory={}", 256 << 20)));
        let small = options(10).arguments();
        let value = |prefix: &str| -> u64 {
            let found = small.iter().find_map(|a| a.strip_prefix(prefix));
            found.unwrap().parse().unwrap()
        };
        assert!(value("--threads=") * value("--window-memory=") <= 256 << 20);
        assert!(!large.contains(&"--revs".to_string()));
    }

    #[test]
    fn only_a_keep_reply_yields_a_lock() {
        assert_eq!(parse_keep(b"keep\tabc\n"), Some("abc".into()));
        assert_eq!(parse_keep(b"pack\tabc\n"), None);
    }
}
