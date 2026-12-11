//! Which commits a shallow fetch takes, where it cuts history off, and the
//! repository's `shallow` file. The rules follow `git upload-pack`.

use std::collections::{BTreeMap, BTreeSet, HashSet, VecDeque};
use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::Path;

use crate::error::{Context, Error, Result};
use crate::gitcli::Git;
use crate::ids::Oid;
use crate::repo::objects::RemoteObjects;

/// What git asked for with `--depth` and friends.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Deepen {
    /// Commits to keep from each tip. `--unshallow` asks for `i32::MAX`.
    pub depth: Option<u32>,
    /// `--deepen`: `depth` counts from the current boundaries instead.
    pub relative: bool,
    /// `--shallow-since`, as git passes it on.
    pub since: Option<String>,
    /// `--shallow-exclude`.
    pub exclude: Vec<String>,
}

impl Deepen {
    pub fn is_none(&self) -> bool {
        self.depth.is_none() && self.since.is_none() && self.exclude.is_empty()
    }
}

/// The commits a shallow request selects, and those whose parents it leaves out.
#[derive(Debug, Default)]
pub(super) struct Cut {
    pub commits: Vec<Oid>,
    pub boundary: BTreeSet<Oid>,
}

fn parents(objects: &RemoteObjects<'_>, oid: Oid) -> Result<Vec<Oid>> {
    Ok(objects
        .commit(oid)?
        .map_or_else(Vec::new, |c| c.parents.clone()))
}

/// Walks `levels` commits deep from `starts`, which are on level one. As git
/// does, every commit on the last level is a boundary, parents or not.
pub(super) fn by_depth(objects: &RemoteObjects<'_>, starts: &[Oid], levels: u64) -> Result<Cut> {
    let mut level: BTreeMap<Oid, u64> = starts.iter().map(|&s| (s, 1)).collect();
    let mut queue: VecDeque<Oid> = level.keys().copied().collect();
    let mut cut = Cut::default();
    while let Some(oid) = queue.pop_front() {
        cut.commits.push(oid);
        let here = level[&oid];
        if here >= levels {
            cut.boundary.insert(oid);
            continue;
        }
        for parent in parents(objects, oid)? {
            level.entry(parent).or_insert_with(|| {
                queue.push_back(parent);
                here + 1
            });
        }
    }
    Ok(cut)
}

/// Everything from `tips` that was committed no earlier than `since` and that
/// none of `excluded` reaches.
pub(super) fn by_rule(
    objects: &RemoteObjects<'_>,
    tips: &[Oid],
    since: Option<i64>,
    excluded: &[Oid],
) -> Result<Cut> {
    let hidden = objects.commit_closure(excluded.iter().copied())?;
    let wanted = |oid: Oid| -> Result<bool> {
        let recent = match (since, objects.commit(oid)?) {
            (Some(since), Some(commit)) => commit.committer_time >= since,
            _ => true,
        };
        Ok(recent && !hidden.contains(&oid))
    };
    let mut cut = Cut::default();
    let mut seen = HashSet::new();
    let mut queue = VecDeque::new();
    for &tip in tips {
        if wanted(tip)? && seen.insert(tip) {
            queue.push_back(tip);
        }
    }
    while let Some(oid) = queue.pop_front() {
        cut.commits.push(oid);
        for parent in parents(objects, oid)? {
            if !wanted(parent)? {
                cut.boundary.insert(oid);
            } else if seen.insert(parent) {
                queue.push_back(parent);
            }
        }
    }
    Ok(cut)
}

/// The boundaries after taking `cut`: those it reaches past are gone.
pub(super) fn updated(held: &BTreeSet<Oid>, cut: &Cut) -> BTreeSet<Oid> {
    let passed: HashSet<&Oid> = cut
        .commits
        .iter()
        .filter(|c| !cut.boundary.contains(c))
        .collect();
    let mut next: BTreeSet<Oid> = held
        .iter()
        .filter(|c| !passed.contains(c))
        .copied()
        .collect();
    next.extend(cut.boundary.iter().copied());
    next
}

fn path(local: &Git) -> Result<std::path::PathBuf> {
    local.path_of("shallow")
}

/// The commits the local repository holds without their parents.
pub(super) fn read(local: &Git) -> Result<BTreeSet<Oid>> {
    let path = path(local)?;
    match fs::read_to_string(&path) {
        Ok(text) => text.lines().map(|line| line.trim().parse()).collect(),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(BTreeSet::new()),
        Err(e) => Err(Error::from(e).context(path.display())),
    }
}

pub(super) fn render(boundaries: &BTreeSet<Oid>) -> String {
    boundaries.iter().map(|oid| format!("{oid}\n")).collect()
}

/// Replaces the `shallow` file the way git does, through `shallow.lock`.
pub(super) fn write(local: &Git, boundaries: &BTreeSet<Oid>) -> Result<()> {
    let path = path(local)?;
    let lock = path.with_extension("lock");
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&lock)
        .context(format!("another process holds {}", lock.display()))?;
    let outcome = file
        .write_all(render(boundaries).as_bytes())
        .and_then(|()| file.sync_all())
        .map_err(Error::from)
        .and_then(|()| install(&lock, &path, boundaries.is_empty()));
    if outcome.is_err() {
        fs::remove_file(&lock).ok();
    }
    outcome
}

/// A repository with no boundaries has no file at all.
fn install(lock: &Path, path: &Path, empty: bool) -> Result<()> {
    if !empty {
        return fs::rename(lock, path).context(path.display());
    }
    match fs::remove_file(path) {
        Err(e) if e.kind() != ErrorKind::NotFound => Err(Error::from(e).context(path.display())),
        _ => fs::remove_file(lock).context(lock.display()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn oid(c: char) -> Oid {
        c.to_string().repeat(40).parse().unwrap()
    }

    #[test]
    fn deepening_past_a_boundary_removes_it() {
        let held = BTreeSet::from([oid('a'), oid('b')]);
        let cut = Cut {
            commits: vec![oid('a'), oid('c')],
            boundary: BTreeSet::from([oid('c')]),
        };
        // `b` was not reached, so it stays; `a` now has its parents.
        assert_eq!(updated(&held, &cut), BTreeSet::from([oid('b'), oid('c')]));
    }
}
