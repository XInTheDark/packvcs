//! Who may compact (SPEC §2.8.A.2).

use crate::error::{Error, Result};
use crate::meta::lease::Lease;
use crate::repo::{RepoView, Repository};

use super::Options;

/// Succeeds if this installation may write a manifest.
pub(super) fn authorize(repo: &Repository, view: &RepoView, options: &Options) -> Result<()> {
    let me = repo.env.client_id.as_str();
    if view.effective.policy.allows_compactor(me) {
        return Ok(());
    }
    if options.force {
        repo.env.warn(
            "compacting without being a designated compactor; if the designated one is still \
             running, the manifest history will fork",
        );
        return Ok(());
    }
    let named = view.state().policy.allows_compactor(me);
    if !options.takeover {
        let hint = if named {
            "an unfolded policy change names this installation: let the current compactor fold \
             it, or pass --takeover if that machine is gone for good"
        } else {
            "run `packvcs policy set <repository> --designated-compactors <id>` to change it"
        };
        return Err(Error::Skipped(format!(
            "{me} is not a designated compactor; {hint}"
        )));
    }
    if !named {
        return Err(Error::Skipped(format!(
            "--takeover needs a policy change naming {me} first"
        )));
    }
    let busy = live_leases(repo)?;
    if !busy.is_empty() {
        return Err(Error::Skipped(
            "--takeover refused: the current compactor still holds a lease".into(),
        ));
    }
    Ok(())
}

pub(super) fn all_leases(repo: &Repository) -> Result<Vec<Lease>> {
    Ok(repo
        .backend()
        .list(crate::meta::layout::LEASES)?
        .iter()
        .filter_map(|e| Lease::parse(&e.path))
        .collect())
}

/// Compaction leases that have not expired.
pub fn live_leases(repo: &Repository) -> Result<Vec<Lease>> {
    let now = repo.env.now();
    let mut leases = all_leases(repo)?;
    leases.retain(|l| l.is_live(now));
    Ok(leases)
}
