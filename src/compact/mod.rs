//! Compaction, garbage collection and dedupe: direct transport only (SPEC §2.8).

mod authority;
mod chunk_packs;
mod clock_check;
mod collect;
mod dedupe;
mod expiry;
mod fold;
mod geometric;
mod index_layers;
mod lease;
mod plan_objects;
pub(crate) mod reach;
mod successor;
mod write_objects;

pub use authority::live_leases;
pub use clock_check::SKEW_TOLERANCE;
pub use dedupe::{Outcome as DedupeOutcome, dedupe_phase};

use self::lease::LeaseKeeper;
use crate::backend::{Connector, require_direct};
use crate::env::Env;
use crate::error::Result;
use crate::ids::ContentId;
use crate::repo::{Guard, RepoView, Repository};

#[derive(Clone, Copy, Debug, Default)]
pub struct Options {
    /// Rewrite every pack.
    pub full: bool,
    /// Act on an unfolded policy change naming this installation.
    pub takeover: bool,
    /// Compact without authority, accepting a forked history (issue C8).
    pub force: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Report {
    /// The manifest written, if anything changed.
    pub manifest: Option<ContentId>,
    pub folded: usize,
    pub quarantined: Vec<ContentId>,
    pub orphans: usize,
    pub deleted: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Task {
    Compact,
    Gc,
}

impl Task {
    fn name(self) -> &'static str {
        match self {
            Task::Compact => "compact",
            Task::Gc => "gc",
        }
    }
}

/// Dedupes, opens a session and runs one task.
pub fn maintain(
    env: &Env,
    connector: &dyn Connector,
    task: Task,
    options: &Options,
) -> Result<Report> {
    dedupe_phase(env, connector)?;
    let backend = connector.connect(env)?;
    require_direct(backend.as_ref(), task.name())?;
    let repo = Repository::open(env.clone(), backend)?;
    run(&repo, task, options)
}

/// Runs one task on an open session, under the advisory lease.
pub fn run(repo: &Repository, task: Task, options: &Options) -> Result<Report> {
    require_direct(repo.backend(), task.name())?;
    let view = repo.view(Guard::Compactor)?;
    authority::authorize(repo, &view, options)?;
    let ttl = view.state().policy.compaction.lease_ttl_seconds;
    let lease = LeaseKeeper::acquire(repo, ttl)?;
    let outcome = lease.with_heartbeat(|| perform(repo, &view, &lease, task, options));
    let released = lease.release();
    let report = outcome?;
    released?;
    if task == Task::Compact {
        crate::helper::background::clear_failure_log(&repo.env.dirs.state, repo.config.repo_uuid);
    }
    Ok(report)
}

fn perform(
    repo: &Repository,
    view: &RepoView,
    lease: &LeaseKeeper<'_>,
    task: Task,
    options: &Options,
) -> Result<Report> {
    clock_check::check(repo, view, &lease.current().path())?;
    match task {
        Task::Compact => fold::fold(repo, view, lease, options),
        Task::Gc => collect::collect(repo, view, lease),
    }
}
