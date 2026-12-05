//! Fetch: install everything needed as one local pack with one `.keep` file
//! (SPEC §2.7).

mod assemble;
mod plan;

use std::path::PathBuf;

use self::assemble::Assembly;
use self::plan::Planner;
use crate::error::{Error, Result};
use crate::gitcli::Git;
use crate::ids::Oid;
use crate::repo::objects::RemoteObjects;
use crate::repo::{RepoView, Repository};

#[derive(Clone, Debug, Default)]
pub struct FetchRequest {
    pub wants: Vec<Oid>,
    pub check_connectivity: bool,
    /// Have `index-pack` check object integrity and links.
    pub strict: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FetchOutcome {
    /// The `.keep` file git must remove once refs point at the new objects.
    pub lock: Option<PathBuf>,
    pub connected: bool,
}

pub fn fetch(
    repo: &Repository,
    view: &RepoView,
    local: &Git,
    request: &FetchRequest,
) -> Result<FetchOutcome> {
    let ours = local.object_format()?;
    if ours != repo.format() {
        return Err(Error::Usage(format!(
            "this repository uses {} but the remote uses {}",
            ours.name(),
            repo.format().name()
        )));
    }
    let strict = request.strict
        || local.config_bool("fetch.fsckObjects")?
        || local.config_bool("transfer.fsckObjects")?;
    let catalog = view.object_catalog();
    let objects = RemoteObjects::new(repo, &catalog);
    let planner = Planner {
        repo,
        view,
        objects: &objects,
        local,
        strict,
    };
    let plan = planner.plan(&request.wants)?;
    let assembly = Assembly::new(repo, view, &objects, plan)?;
    let mut lock = None;
    if assembly.object_count() > 0 {
        let keep = format!("packvcs-{}", std::process::id());
        let installed = local.index_pack_stdin(&keep, strict, |sink| assembly.write_to(sink))?;
        if let Some(hash) = installed {
            lock = Some(local.path_of(&format!("objects/pack/pack-{hash}.keep"))?);
        }
    }
    let connected = request.check_connectivity && local.is_connected(&request.wants)?;
    Ok(FetchOutcome { lock, connected })
}
