//! `init` points `HEAD` at `main`. If the first branches pushed are named
//! otherwise, clones would check nothing out, so `HEAD` moves to one of them, as
//! hosting services do.

use crate::error::Result;
use crate::gitcli::Git;
use crate::meta::{HeadUpdate, RefUpdate};
use crate::state::eval::RefState;

const BRANCHES: &str = "refs/heads/";
const PREFERRED: [&str; 2] = ["refs/heads/main", "refs/heads/master"];

/// The change `updates` call for, if they make the repository's first branches
/// and `HEAD` names none of them.
pub(super) fn first_branch(
    local: &Git,
    state: &RefState,
    updates: &[RefUpdate],
) -> Result<Option<HeadUpdate>> {
    if state.refs.keys().any(|name| name.starts_with(BRANCHES)) {
        return Ok(None);
    }
    let created: Vec<&str> = updates
        .iter()
        .filter(|u| u.new_oid.is_some() && u.name.starts_with(BRANCHES))
        .map(|u| u.name.as_str())
        .collect();
    if created.is_empty() || created.contains(&state.head.as_str()) {
        return Ok(None);
    }
    // The branch checked out here, else a usual name, else any of them.
    let current = local.head_branch()?;
    let chosen = current
        .as_deref()
        .filter(|name| created.contains(name))
        .or_else(|| PREFERRED.into_iter().find(|name| created.contains(name)))
        .unwrap_or(created[0]);
    Ok(Some(HeadUpdate {
        old_target: state.head.clone(),
        new_target: chosen.to_string(),
    }))
}
