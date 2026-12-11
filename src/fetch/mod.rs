//! Fetch: install everything needed as one local pack with one `.keep` file
//! (SPEC §2.7), keeping to a shallow cut or partial-clone filter if git asks.

mod assemble;
mod filter;
mod plan;
mod select;
mod shallow;

use std::cell::RefCell;
use std::path::PathBuf;

pub use filter::Filter;
pub use shallow::Deepen;

use self::assemble::Assembly;
use self::plan::Planner;
use crate::error::{Error, Result};
use crate::gitcli::{Git, Incoming, ObjectCheck};
use crate::ids::Oid;
use crate::repo::chunks::Chunks;
use crate::repo::objects::RemoteObjects;
use crate::repo::{RepoView, Repository};

#[derive(Clone, Debug, Default)]
pub struct FetchRequest {
    pub wants: Vec<Oid>,
    pub check_connectivity: bool,
    /// Have `index-pack` check object integrity and links.
    pub strict: bool,
    pub deepen: Deepen,
    pub filter: Filter,
    /// Git is filling a partial clone, where absent objects are expected.
    pub promisor: bool,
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
    let promisor = request.promisor || !request.filter.is_none();
    let fsck = request.strict
        || local.config_bool("fetch.fsckObjects")?
        || local.config_bool("transfer.fsckObjects")?;
    let catalog = view.object_catalog();
    let objects = RemoteObjects::new(repo, &catalog);
    let chunk_catalog = view.chunk_catalog();
    let chunks = Chunks::new(repo, &chunk_catalog);
    let presence = RefCell::new(local.presence()?);
    let planner = Planner {
        repo,
        view,
        objects: &objects,
        local,
        presence: &presence,
        request,
    };
    let plan = planner.plan()?;
    let boundaries = plan.shallow.clone();
    let assembly = Assembly::new(repo, view, &objects, &chunks, &presence, plan)?;
    let mut lock = None;
    if assembly.object_count() > 0 {
        // Links are judged against the boundaries this fetch will leave.
        let scratch = repo.scratch()?;
        let cut = match &boundaries {
            Some(set) => {
                let path = scratch.path().join("shallow");
                std::fs::write(&path, shallow::render(set))?;
                Some(path)
            }
            None => None,
        };
        let keep = format!("packvcs-{}", std::process::id());
        let incoming = Incoming {
            keep: &keep,
            check: match (fsck, promisor) {
                (false, _) => ObjectCheck::None,
                // A partial clone lacks links by design.
                (true, true) => ObjectCheck::Contents,
                (true, false) => ObjectCheck::ContentsAndLinks,
            },
            thin: assembly.thin(),
            promisor,
            shallow: cut.as_deref(),
        };
        let installed = local.index_pack_stdin(&incoming, |sink| assembly.write_to(sink))?;
        if let Some(hash) = installed {
            lock = Some(local.path_of(&format!("objects/pack/pack-{hash}.keep"))?);
        }
    }
    if let Some(set) = &boundaries {
        shallow::write(local, set)?;
    }
    let connected =
        request.check_connectivity && !promisor && local.is_connected(&request.wants)?;
    Ok(FetchOutcome { lock, connected })
}
