//! Refusing to write when this machine's clock is not credible (SPEC §2.8.A.5).
//!
//! Checked before anything is committed, so that a wrong clock never stamps a
//! manifest (issue C6).

use crate::error::{Error, Result};
use crate::repo::{RepoView, Repository};

pub const SKEW_TOLERANCE: u64 = 300;

pub(super) fn check(repo: &Repository, view: &RepoView, lease_path: &str) -> Result<()> {
    let now = repo.env.now();
    let latest = view.effective.created_at;
    if now.saturating_add(SKEW_TOLERANCE) < latest {
        return Err(Error::Integrity(format!(
            "the clock reads {} seconds before the current manifest was written; \
             check NTP on this machine",
            latest - now
        )));
    }
    // The provider stamped the lease we uploaded moments ago.
    let stamped = repo.backend().stat(lease_path, true)?.and_then(|e| e.btime);
    if let Some(server) = stamped {
        let skew = repo.env.now().abs_diff(server);
        if skew > SKEW_TOLERANCE {
            return Err(Error::Integrity(format!(
                "the clock differs from the remote's by {skew} seconds; check NTP on this machine"
            )));
        }
    }
    Ok(())
}
