//! The reply to `list` and `list for-push`.

use std::collections::HashMap;
use std::fmt::Write as _;

use crate::error::Result;
use crate::format::object::ObjectType;
use crate::gitcli::Git;
use crate::ids::Oid;
use crate::objects::walk::ObjectProvider;
use crate::repo::objects::RemoteObjects;
use crate::repo::{RepoView, Repository};

/// What each annotated tag the local repository lacks finally points at. Git
/// follows new tags only when told this.
fn peeled(repo: &Repository, view: &RepoView, local: Option<&Git>) -> Result<HashMap<Oid, Oid>> {
    let tags: Vec<Oid> = view
        .state()
        .refs
        .iter()
        .filter(|(name, _)| name.starts_with("refs/tags/"))
        .map(|(_, oid)| *oid)
        .collect();
    if tags.is_empty() {
        return Ok(HashMap::new());
    }
    // While cloning, the new repository cannot be queried yet; it holds nothing.
    let held = local
        .and_then(|git| git.object_infos(&tags).ok())
        .unwrap_or_default();
    let catalog = view.object_catalog();
    let objects = RemoteObjects::new(repo, &catalog);
    let mut found = HashMap::new();
    for tag in tags.into_iter().filter(|t| !held.contains_key(t)) {
        if objects.object_type(tag)? == Some(ObjectType::Tag) {
            found.insert(tag, objects.peel(tag)?);
        }
    }
    Ok(found)
}

pub(super) fn render(
    repo: &Repository,
    view: &RepoView,
    local: Option<&Git>,
    for_push: bool,
    show_format: bool,
) -> Result<String> {
    let mut reply = String::new();
    if show_format {
        writeln!(reply, ":object-format {}", repo.format().name()).ok();
    }
    let state = view.state();
    // For pushes HEAD is not a ref, and `--mirror` would try to delete it. A
    // dangling one must not be advertised at all: git would not see an empty
    // repository as empty.
    if !for_push && state.refs.contains_key(&state.head) {
        writeln!(reply, "@{} HEAD", state.head).ok();
    }
    let targets = match for_push {
        true => HashMap::new(),
        false => peeled(repo, view, local)?,
    };
    for (name, oid) in &state.refs {
        writeln!(reply, "{oid} {name}").ok();
        if let Some(target) = targets.get(oid) {
            writeln!(reply, "{target} {name}^{{}}").ok();
        }
    }
    for (name, conflict) in &state.conflicts {
        writeln!(reply, "{} {name}", conflict.oid).ok();
    }
    reply.push('\n');
    Ok(reply)
}
