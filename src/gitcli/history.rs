//! History queries: the objects a push must send, where large blobs appear, and
//! which attributes govern them (SPEC §2.6.2).

use std::collections::{HashMap, HashSet};

use super::Git;
use crate::error::{Error, Result};
use crate::ids::Oid;

/// A blob introduced at `path` by `commit`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Occurrence {
    pub blob: Oid,
    pub commit: Oid,
    pub path: Vec<u8>,
}

/// The attributes that decide routing, as `git check-attr` reports them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AttributeSet {
    pub text: String,
    pub binary: String,
    pub delta: String,
    pub chunk: String,
}

const ATTRIBUTES: [&str; 4] = ["text", "binary", "delta", "packvcs-chunk"];

fn revision_lines(include: &[Oid], exclude: &[Oid]) -> String {
    include
        .iter()
        .map(|o| format!("{o}\n"))
        .chain(exclude.iter().map(|o| format!("^{o}\n")))
        .collect()
}

impl Git {
    /// Objects reachable from `include` and not from `exclude`, with a path hint.
    pub fn objects_between(&self, include: &[Oid], exclude: &[Oid]) -> Result<Vec<(Oid, Vec<u8>)>> {
        if include.is_empty() {
            return Ok(Vec::new());
        }
        let input = revision_lines(include, exclude);
        // A plain `--objects` walk skips only the trees next to the new commits;
        // this also skips those of excluded tips on other branches (issue B6).
        let args = ["rev-list", "--objects-edge-aggressive", "--stdin"];
        let output = self.run_with_input(args, input.as_bytes())?;
        output
            .split(|b| *b == b'\n')
            // `-<oid>` lines name the excluded commits at the edge.
            .filter(|line| !line.is_empty() && !line.starts_with(b"-"))
            .map(|line| {
                let space = line.iter().position(|b| *b == b' ').unwrap_or(line.len());
                let oid = std::str::from_utf8(&line[..space])
                    .map_err(|_| Error::Io("unreadable rev-list output".into()))?;
                let path = line.get(space + 1..).unwrap_or_default().to_vec();
                Ok((oid.parse()?, path))
            })
            .collect()
    }

    /// Every place one of `wanted` is introduced, including by merge commits.
    pub fn blob_occurrences(
        &self,
        include: &[Oid],
        exclude: &[Oid],
        wanted: &HashSet<Oid>,
    ) -> Result<Vec<Occurrence>> {
        if include.is_empty() || wanted.is_empty() {
            return Ok(Vec::new());
        }
        let input = revision_lines(include, exclude);
        let output = self.run_with_input(
            [
                "log",
                "--raw",
                "--root",
                "--diff-merges=first-parent",
                "--no-abbrev",
                "--no-renames",
                "--format=%H",
                "-z",
                "--stdin",
            ],
            input.as_bytes(),
        )?;
        parse_raw_log(&output, wanted)
    }

    /// Attributes of each path as recorded in `commit`'s tree.
    pub fn attributes_at(
        &self,
        commit: Oid,
        paths: &[&[u8]],
    ) -> Result<HashMap<Vec<u8>, AttributeSet>> {
        let mut input = Vec::new();
        for path in paths {
            input.extend_from_slice(path);
            input.push(0);
        }
        let source = format!("--source={commit}");
        let mut args = vec!["check-attr", source.as_str(), "--stdin", "-z"];
        args.extend(ATTRIBUTES);
        let output = self.run_with_input(args, &input)?;
        parse_attributes(&output)
    }
}

/// Parses `log --raw -z --format=%H`.
fn parse_raw_log(output: &[u8], wanted: &HashSet<Oid>) -> Result<Vec<Occurrence>> {
    let mut found = Vec::new();
    let mut commit: Option<Oid> = None;
    let mut tokens = output.split(|b| *b == 0);
    while let Some(token) = tokens.next() {
        let token = token.strip_prefix(b"\n").unwrap_or(token);
        if token.is_empty() {
            continue;
        }
        let text = std::str::from_utf8(token)
            .map_err(|_| Error::Io("unreadable git log output".into()))?;
        let Some(entry) = text.strip_prefix(':') else {
            commit = Some(text.trim().parse()?);
            continue;
        };
        // `<mode> <mode> <old> <new> <status>`, followed by the path.
        let path = tokens
            .next()
            .ok_or_else(|| Error::Io("git log output lacks a path".into()))?;
        let new = entry.split(' ').nth(3);
        let Some(new) = new else {
            return Err(Error::Io("unexpected git log line".into()));
        };
        let new: Oid = new.parse()?;
        if let (Some(commit), true) = (commit, wanted.contains(&new)) {
            found.push(Occurrence {
                blob: new,
                commit,
                path: path.to_vec(),
            });
        }
    }
    Ok(found)
}

fn parse_attributes(output: &[u8]) -> Result<HashMap<Vec<u8>, AttributeSet>> {
    let fields: Vec<&[u8]> = output.split(|b| *b == 0).collect();
    let mut sets: HashMap<Vec<u8>, AttributeSet> = HashMap::new();
    for &[path, name, value] in fields.as_chunks::<3>().0 {
        let set = sets.entry(path.to_vec()).or_default();
        let value = String::from_utf8_lossy(value).into_owned();
        match name {
            b"text" => set.text = value,
            b"binary" => set.binary = value,
            b"delta" => set.delta = value,
            b"packvcs-chunk" => set.chunk = value,
            other => {
                return Err(Error::Io(format!(
                    "unexpected attribute {}",
                    String::from_utf8_lossy(other)
                )));
            }
        }
    }
    Ok(sets)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn oid(c: char) -> Oid {
        c.to_string().repeat(40).parse().unwrap()
    }

    #[test]
    fn the_raw_log_is_attributed_to_its_commit() {
        let (a, b, zero) = (oid('a'), oid('b'), oid('0'));
        let mut log = format!("{}\0\n:000000 100644 {zero} {b} A\0x y\0", oid('c'));
        log.push_str(&format!(":100644 100644 {zero} {a} M\0{a}\0{}\0", oid('d')));
        log.push_str(&format!("{}\0\n:000000 100644 {zero} {a} A\0z\0", oid('e')));
        let found = parse_raw_log(log.as_bytes(), &[a].into()).unwrap();
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].commit, oid('c'));
        assert_eq!(
            found[0].path,
            a.to_string().into_bytes(),
            "a path that looks like an id"
        );
        assert_eq!(found[1].commit, oid('e'));
    }

    #[test]
    fn attribute_triples_are_grouped_by_path() {
        let out =
            b"p\0text\0auto\0p\0binary\0set\0p\0delta\0unspecified\0p\0packvcs-chunk\0false\0";
        let sets = parse_attributes(out).unwrap();
        let set = &sets[b"p".as_slice()];
        assert_eq!(
            (set.text.as_str(), set.binary.as_str(), set.chunk.as_str()),
            ("auto", "set", "false")
        );
    }
}
