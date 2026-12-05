//! Per-ref checks before anything is uploaded (SPEC §2.6.1).

use std::cell::RefCell;

use super::{ALLOW_CONFLICT_DELETE, PushOptions, RefSpec};
use crate::env::Env;
use crate::error::Result;
use crate::gitcli::{BatchReader, Git};
use crate::ids::Oid;
use crate::meta::refname::{PRIVATE_PREFIX, is_conflict_ref, is_valid_ref};
use crate::meta::{ConflictResolution, RefUpdate, UpdateKind};
use crate::repo::RepoView;

pub(super) enum Change {
    Update(RefUpdate),
    Resolve(ConflictResolution),
    /// Already true remotely.
    Nothing,
}

pub(super) struct Planned {
    pub target: String,
    pub outcome: std::result::Result<Change, String>,
}

pub(super) struct Validator<'a> {
    pub env: &'a Env,
    pub view: &'a RepoView,
    pub local: &'a Git,
    /// One `cat-file --batch-check` answers every question about local objects.
    pub revisions: RefCell<BatchReader>,
    pub specs: &'a [RefSpec],
    pub options: &'a PushOptions,
}

type Verdict = Result<std::result::Result<Change, String>>;

fn reject(message: impl Into<String>) -> Verdict {
    Ok(Err(message.into()))
}

impl Validator<'_> {
    pub fn plan(&self) -> Result<Vec<Planned>> {
        self.specs
            .iter()
            .map(|spec| {
                let outcome = if is_conflict_ref(&spec.target) {
                    self.conflict(spec)?
                } else {
                    self.ordinary(spec)?
                };
                Ok(Planned {
                    target: spec.target.clone(),
                    outcome,
                })
            })
            .collect()
    }

    fn resolve(&self, revision: &str) -> Result<Option<Oid>> {
        let found = self.revisions.borrow_mut().lookup(revision)?;
        Ok(found.map(|(oid, _)| oid))
    }

    fn lease_failure(&self, target: &str, current: Option<Oid>) -> bool {
        self.options
            .leases
            .get(target)
            .is_some_and(|expected| *expected != current)
    }

    /// Conflict refs can only be deleted, and only deliberately.
    fn conflict(&self, spec: &RefSpec) -> Verdict {
        if spec.source.is_some() {
            return reject("conflict refs can only be deleted");
        }
        let conflict = self.view.state().conflicts.get(&spec.target);
        if self.lease_failure(&spec.target, conflict.map(|c| c.oid)) {
            return reject("stale info");
        }
        let Some(conflict) = conflict else {
            return Ok(Ok(Change::Nothing));
        };
        let paired = self.specs.iter().any(|s| s.target == conflict.target);
        if !paired && !self.options.has(ALLOW_CONFLICT_DELETE) {
            return reject(format!(
                "deleting a conflict ref needs an update of {} in the same push, \
                 or -o {ALLOW_CONFLICT_DELETE}",
                conflict.target
            ));
        }
        Ok(Ok(Change::Resolve(ConflictResolution {
            name: spec.target.clone(),
            oid: conflict.oid,
        })))
    }

    fn ordinary(&self, spec: &RefSpec) -> Verdict {
        if !is_valid_ref(&spec.target) || spec.target.starts_with(PRIVATE_PREFIX) {
            return reject("invalid or reserved ref name");
        }
        let current = self.view.state().refs.get(&spec.target).copied();
        let new = match &spec.source {
            None => None,
            Some(source) => match self.resolve(source)? {
                Some(oid) => Some(oid),
                None => return reject("source does not exist locally"),
            },
        };
        if self.lease_failure(&spec.target, current) {
            let found = current.map_or_else(|| "absent".to_string(), |o| o.to_string());
            self.env.warn(format!(
                "{} is now {found}; fetch before retrying",
                spec.target
            ));
            return reject("stale info");
        }
        if new == current {
            return Ok(Ok(Change::Nothing));
        }
        self.classify(spec, current, new)
    }

    fn classify(&self, spec: &RefSpec, current: Option<Oid>, new: Option<Oid>) -> Verdict {
        let leased = self.options.leases.contains_key(&spec.target);
        let forced = spec.force || self.options.force || leased;
        let mut forward = false;
        if let (Some(current), Some(new)) = (current, new) {
            if !forced && spec.target.starts_with("refs/tags/") {
                return reject("already exists");
            }
            if self.resolve(&current.to_string())?.is_none() {
                if !forced {
                    return reject("fetch first");
                }
            } else {
                match (
                    self.resolve(&format!("{current}^{{commit}}"))?,
                    self.resolve(&format!("{new}^{{commit}}"))?,
                ) {
                    (Some(old), Some(tip)) => forward = self.local.is_ancestor(old, tip)?,
                    _ if !forced => return reject("needs force"),
                    _ => {}
                }
                if !forward && !forced {
                    return reject("non-fast forward");
                }
            }
        }
        let kind = match (current, new) {
            _ if leased => UpdateKind::Cas,
            (_, None) => UpdateKind::Delete,
            (None, _) => UpdateKind::Create,
            _ if forward => UpdateKind::FastForward,
            _ => UpdateKind::Force,
        };
        Ok(Ok(Change::Update(RefUpdate {
            name: spec.target.clone(),
            old_oid: current,
            new_oid: new,
            kind,
            lease_oid: self.options.leases.get(&spec.target).copied().flatten(),
        })))
    }
}
