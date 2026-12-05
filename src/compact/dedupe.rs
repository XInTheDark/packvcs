//! Removing duplicate names on providers that allow them, without ever taking
//! the canonical name away (SPEC §2.8.A.3).

use std::collections::{BTreeMap, BTreeSet};

use crate::backend::lock::{self, EXCLUSIVE_TIMEOUT};
use crate::backend::{Connector, DedupeMode, DuplicateAdmin, RemoteEntry};
use crate::env::Env;
use crate::error::{Result, corrupt};
use crate::ids::ContentId;
use crate::meta::layout::{ALL_DIRS, LEASES, classify};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Done,
    /// The transport cannot hold duplicate names.
    NotApplicable,
    /// Other sessions on this machine stayed active for the whole timeout.
    Busy,
}

/// Runs outside any session: no shared lock may be held by the caller.
pub fn dedupe_phase(env: &Env, connector: &dyn Connector) -> Result<Outcome> {
    let Some(admin) = connector.duplicate_admin()? else {
        return Ok(Outcome::NotApplicable);
    };
    let Some(_exclusive) = lock::try_exclusive(&env.dirs.state, EXCLUSIVE_TIMEOUT)? else {
        env.warn(
            "skipping Drive dedupe: another local packvcs session is active; run \
             `packvcs dedupe` when idle",
        );
        return Ok(Outcome::Busy);
    };
    // First: file names can only be judged once each directory is in one piece.
    admin.merge_directories()?;
    let affected: BTreeSet<String> = duplicated(admin.inspect_all()?).into_keys().collect();
    // In a fixed order, and only where there is something to do.
    for dir in ALL_DIRS {
        if affected.iter().any(|path| directory_of(path) == dir) {
            dedupe_directory(env, admin.as_ref(), dir)?;
        }
    }
    Ok(Outcome::Done)
}

fn duplicated(entries: Vec<RemoteEntry>) -> BTreeMap<String, Vec<RemoteEntry>> {
    let mut groups: BTreeMap<String, Vec<RemoteEntry>> = BTreeMap::new();
    for entry in entries {
        groups.entry(entry.path.clone()).or_default().push(entry);
    }
    groups.retain(|_, copies| copies.len() > 1);
    groups
}

/// The directory of a repository file; empty for anything nested deeper.
fn directory_of(path: &str) -> &str {
    match path.split_once('/') {
        Some((dir, name)) if !name.contains('/') => dir,
        _ => "",
    }
}

fn has_identical_pair(copies: &[RemoteEntry]) -> bool {
    copies.iter().enumerate().any(|(i, a)| {
        copies[i + 1..]
            .iter()
            .any(|b| a.size == b.size && !a.hashes.is_empty() && a.hashes == b.hashes)
    })
}

fn dedupe_directory(env: &Env, admin: &dyn DuplicateAdmin, dir: &str) -> Result<()> {
    let mut groups = duplicated(admin.inspect(dir)?);
    if groups.values().any(|c| has_identical_pair(c)) {
        admin.dedupe(dir, DedupeMode::Skip, None)?;
        groups = duplicated(admin.inspect(dir)?);
    }
    for (path, copies) in groups {
        let name = path.rsplit('/').next().unwrap_or(&path).to_string();
        if dir == LEASES {
            admin.dedupe(dir, DedupeMode::Newest, Some(&name))?;
        } else if let Some(class) = classify(&path) {
            match judge(admin, &path, class.id(), &copies)? {
                Judgement::LargestIsValid => admin.dedupe(dir, DedupeMode::Largest, Some(&name))?,
                Judgement::NoneIsValid => env.warn(format!(
                    "{path} has {} copies and none matches its name; leaving them for gc",
                    copies.len()
                )),
                Judgement::Ambiguous => return unrepairable(&path, &copies),
            }
        }
    }
    Ok(())
}

enum Judgement {
    /// Exactly one largest copy, and it is intact.
    LargestIsValid,
    /// Nothing to preserve: debris of failed uploads, or a loss that reading the
    /// file will report. Failing here would block compaction, and so the sweep
    /// of such debris, forever.
    NoneIsValid,
    /// An intact copy exists that keeping the largest would not be sure to keep.
    Ambiguous,
}

fn judge(
    admin: &dyn DuplicateAdmin,
    path: &str,
    id: ContentId,
    copies: &[RemoteEntry],
) -> Result<Judgement> {
    let intact = |copy: &RemoteEntry| -> Result<bool> {
        let Some(object) = copy.id.as_deref() else {
            return Ok(false);
        };
        let mut hasher = blake3::Hasher::new();
        admin.fetch_copy(path, object, &mut hasher)?;
        Ok(ContentId::from(hasher.finalize()) == id)
    };
    let mut by_size: Vec<&RemoteEntry> = copies.iter().collect();
    by_size.sort_by_key(|c| std::cmp::Reverse(c.size));
    let unique_largest = by_size.len() < 2 || by_size[0].size > by_size[1].size;
    for (rank, copy) in by_size.iter().enumerate() {
        if intact(copy)? {
            return Ok(match rank == 0 && unique_largest {
                true => Judgement::LargestIsValid,
                false => Judgement::Ambiguous,
            });
        }
    }
    Ok(Judgement::NoneIsValid)
}

fn unrepairable(path: &str, copies: &[RemoteEntry]) -> Result<()> {
    let ids: Vec<&str> = copies.iter().filter_map(|c| c.id.as_deref()).collect();
    corrupt(format!(
        "{path} has conflicting copies that cannot be repaired safely; remove the damaged one \
         by hand (object ids: {})",
        ids.join(", ")
    ))
}
