//! Object queries through `git cat-file`.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, ChildStdin, ChildStdout, Stdio};

use super::Git;
use crate::error::{Context, Error, Result};
use crate::format::object::ObjectType;
use crate::ids::Oid;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ObjectInfo {
    pub object_type: ObjectType,
    pub size: u64,
}

fn parse_line(line: &str) -> Result<(Oid, Option<ObjectInfo>)> {
    let mut parts = line.split(' ');
    let oid: Oid = parts.next().unwrap_or_default().parse()?;
    match (parts.next(), parts.next()) {
        (Some("missing"), None) => Ok((oid, None)),
        (Some(kind), Some(size)) => {
            let size = size
                .parse()
                .map_err(|_| Error::Io(format!("unexpected cat-file reply `{line}`")))?;
            let info = ObjectInfo {
                object_type: ObjectType::from_name(kind)?,
                size,
            };
            Ok((oid, Some(info)))
        }
        _ => Err(Error::Io(format!("unexpected cat-file reply `{line}`"))),
    }
}

impl Git {
    /// Type and size of each object; absent ones are left out of the map.
    pub fn object_infos(&self, oids: &[Oid]) -> Result<HashMap<Oid, ObjectInfo>> {
        if oids.is_empty() {
            return Ok(HashMap::new());
        }
        let input: String = oids.iter().map(|o| format!("{o}\n")).collect();
        let output = self.run_with_input(
            [
                "cat-file",
                "--batch-check=%(objectname) %(objecttype) %(objectsize)",
            ],
            input.as_bytes(),
        )?;
        let mut found = HashMap::new();
        for line in String::from_utf8_lossy(&output).lines() {
            if let (oid, Some(info)) = parse_line(line)? {
                found.insert(oid, info);
            }
        }
        Ok(found)
    }

    pub fn batch_reader(&self) -> Result<BatchReader> {
        BatchReader::start(self, "--batch")
    }

    /// A long-lived process answering "do you have this object?".
    pub fn presence(&self) -> Result<BatchReader> {
        BatchReader::start(self, "--batch-check")
    }
}

/// A running `git cat-file --batch` or `--batch-check`.
pub struct BatchReader {
    child: Child,
    input: Option<ChildStdin>,
    output: BufReader<ChildStdout>,
}

impl BatchReader {
    fn start(git: &Git, mode: &str) -> Result<Self> {
        let mut command = git.command();
        command
            .args(["cat-file", mode])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = command.spawn().context("starting git cat-file")?;
        let input = child.stdin.take();
        let output = child
            .stdout
            .take()
            .ok_or_else(|| Error::Io("git cat-file has no output".into()))?;
        Ok(BatchReader {
            child,
            input,
            output: BufReader::new(output),
        })
    }

    /// Sends one object name and returns the reply line.
    fn ask(&mut self, name: &str) -> Result<String> {
        let input = self
            .input
            .as_mut()
            .ok_or_else(|| Error::Io("git cat-file is closed".into()))?;
        writeln!(input, "{name}").context("writing to git cat-file")?;
        input.flush()?;
        let mut line = String::new();
        if self.output.read_line(&mut line)? == 0 {
            return Err(Error::Io("git cat-file ended unexpectedly".into()));
        }
        line.truncate(line.trim_end().len());
        Ok(line)
    }

    fn request(&mut self, oid: Oid) -> Result<Option<ObjectInfo>> {
        Ok(parse_line(&self.ask(&oid.to_string())?)?.1)
    }

    /// The object any revision names, such as `refs/tags/v1` or
    /// `<oid>^{commit}`. Only for a `--batch-check` process.
    pub fn lookup(&mut self, revision: &str) -> Result<Option<(Oid, ObjectInfo)>> {
        if revision.contains('\n') {
            return Ok(None);
        }
        let line = self.ask(revision)?;
        if line.ends_with(" missing") || line.ends_with(" ambiguous") {
            return Ok(None);
        }
        let (oid, info) = parse_line(&line)?;
        Ok(info.map(|info| (oid, info)))
    }

    /// Only for a `--batch-check` process.
    pub fn info(&mut self, oid: Oid) -> Result<Option<ObjectInfo>> {
        self.request(oid)
    }

    /// Only for a `--batch` process: streams the object's content into `consume`,
    /// which may read as much or as little as it likes.
    pub fn stream<T>(
        &mut self,
        oid: Oid,
        consume: impl FnOnce(ObjectInfo, &mut dyn Read) -> Result<T>,
    ) -> Result<T> {
        let Some(info) = self.request(oid)? else {
            return Err(Error::Io(format!(
                "object {oid} is not in the local repository"
            )));
        };
        let mut content = (&mut self.output).take(info.size);
        let result = consume(info, &mut content);
        // Leave the stream positioned at the next reply whatever was read.
        std::io::copy(&mut content, &mut std::io::sink())?;
        let mut newline = [0u8; 1];
        self.output.read_exact(&mut newline)?;
        result
    }

    pub fn read(&mut self, oid: Oid) -> Result<Vec<u8>> {
        self.stream(oid, |info, content| {
            let mut data = Vec::with_capacity(info.size.min(1 << 26) as usize);
            content.read_to_end(&mut data)?;
            Ok(data)
        })
    }
}

impl Drop for BatchReader {
    fn drop(&mut self) {
        drop(self.input.take());
        self.child.wait().ok();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::clock::VirtualClock;
    use crate::testing::harness::Scratch;

    #[test]
    fn one_process_resolves_names_and_peels() {
        let directory = tempfile::tempdir().unwrap();
        let clock = std::sync::Arc::new(VirtualClock::default());
        let work = Scratch::new(directory.path(), crate::ids::ObjectFormat::Sha1, clock);
        let commit = work.commit_file("f", b"1\n", "c");
        work.git(&["tag", "--annotate", "--message", "t", "v1"]);
        let mut reader = work.repo().presence().unwrap();
        let (tag, info) = reader.lookup("refs/tags/v1").unwrap().unwrap();
        assert_eq!(info.object_type, ObjectType::Tag);
        let peeled = reader.lookup(&format!("{tag}^{{commit}}")).unwrap();
        assert_eq!(peeled.map(|p| p.0), Some(commit));
        assert!(reader.lookup("refs/heads/no such").unwrap().is_none());
        assert!(reader.lookup(&"1".repeat(40)).unwrap().is_none());
        let tree = reader
            .lookup(&format!("{commit}^{{tree}}"))
            .unwrap()
            .unwrap()
            .0;
        assert!(
            reader
                .lookup(&format!("{tree}^{{commit}}"))
                .unwrap()
                .is_none()
        );
        assert_eq!(
            reader.info(commit).unwrap().map(|i| i.object_type),
            Some(ObjectType::Commit)
        );
    }
}
