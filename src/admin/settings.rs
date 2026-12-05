//! Changes made by publishing an op that carries no data: `HEAD`, policy and
//! conflict removal.

use crate::error::{Error, Result};
use crate::ids::ContentId;
use crate::meta::policy::Policy;
use crate::meta::refname::is_valid_ref;
use crate::meta::{ConflictResolution, HeadUpdate, PolicyUpdate};
use crate::push::{Draft, submit};
use crate::repo::{Guard, Repository};

/// Points `HEAD` at a branch. `Ok(None)` if it already does.
pub fn set_head(repo: &Repository, branch: &str) -> Result<Option<ContentId>> {
    let target = match branch.starts_with("refs/") {
        true => branch.to_string(),
        false => format!("refs/heads/{branch}"),
    };
    if !is_valid_ref(&target) {
        return Err(Error::Usage(format!("`{branch}` is not a valid branch")));
    }
    let view = repo.view(Guard::Reader)?;
    let state = view.state();
    if state.head == target {
        return Ok(None);
    }
    if !state.refs.is_empty() && !state.refs.contains_key(&target) {
        return Err(Error::Usage(format!("the remote has no ref `{target}`")));
    }
    let draft = Draft {
        head: Some(HeadUpdate {
            old_target: state.head.clone(),
            new_target: target,
        }),
        ..Draft::default()
    };
    submit(repo, &view, draft).map(Some)
}

/// Applies `change` to the current policy. `Ok(None)` if nothing differs.
pub fn set_policy(
    repo: &Repository,
    change: impl FnOnce(&mut Policy),
    unsafe_grace: bool,
) -> Result<Option<ContentId>> {
    let view = repo.view(Guard::Reader)?;
    let current = &view.state().policy;
    let mut policy = current.clone();
    change(&mut policy);
    if policy == *current {
        return Ok(None);
    }
    policy.validate(unsafe_grace)?;
    let draft = Draft {
        policy: Some(PolicyUpdate {
            old_policy_hash: current.hash()?,
            policy,
        }),
        ..Draft::default()
    };
    submit(repo, &view, draft).map(Some)
}

/// Discards preserved divergent values.
pub fn drop_conflicts(repo: &Repository, names: &[String]) -> Result<ContentId> {
    let view = repo.view(Guard::Reader)?;
    let resolutions = names
        .iter()
        .map(|name| match view.state().conflicts.get(name) {
            Some(conflict) => Ok(ConflictResolution {
                name: name.clone(),
                oid: conflict.oid,
            }),
            None => Err(Error::Usage(format!("there is no conflict `{name}`"))),
        })
        .collect::<Result<Vec<_>>>()?;
    if resolutions.is_empty() {
        return Err(Error::Usage("name at least one conflict ref".into()));
    }
    let draft = Draft {
        resolutions,
        ..Draft::default()
    };
    submit(repo, &view, draft)
}
