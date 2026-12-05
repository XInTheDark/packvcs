//! The advisory compaction lease and its heartbeat (SPEC §2.8.A.4).

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::Duration;

use super::authority::live_leases;
use crate::error::{Error, Result};
use crate::meta::lease::Lease;
use crate::repo::Repository;

/// Pause before re-listing, so that a racing writer's lease becomes visible.
const SETTLE_MILLIS: u64 = 2_000;
const SETTLE_JITTER_MILLIS: u64 = 1_000;
const HEARTBEAT_POLL: Duration = Duration::from_millis(500);

pub(super) struct LeaseKeeper<'a> {
    repo: &'a Repository,
    ttl: u64,
    current: Mutex<Lease>,
    /// Keeps the heartbeat thread and checkpoints from renewing at once.
    renewing: AtomicBool,
}

fn write(repo: &Repository, lease: &Lease) -> Result<()> {
    repo.upload_bytes(&lease.path(), &lease.body())
}

impl<'a> LeaseKeeper<'a> {
    pub fn acquire(repo: &'a Repository, ttl: u64) -> Result<Self> {
        if let Some(peer) = live_leases(repo)?.first() {
            return Err(Error::Skipped(format!(
                "{} holds a compaction lease until {}",
                peer.client, peer.expires
            )));
        }
        let own = Lease::new(
            repo.env.client_id.clone(),
            repo.env.now(),
            ttl,
            repo.env.random()?,
        );
        write(repo, &own)?;
        let [byte] = repo.env.random()?;
        let jitter = u64::from(byte) * SETTLE_JITTER_MILLIS / 255;
        repo.env
            .clock
            .sleep(Duration::from_millis(SETTLE_MILLIS + jitter));
        let raced = live_leases(repo)?.iter().any(|l| l.path() != own.path());
        if raced {
            repo.backend().delete(&own.path())?;
            return Err(Error::Skipped(
                "another compactor started at the same time".into(),
            ));
        }
        Ok(LeaseKeeper {
            repo,
            ttl,
            current: Mutex::new(own),
            renewing: AtomicBool::new(false),
        })
    }

    pub fn current(&self) -> Lease {
        self.current
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Fails if the lease lapsed, for instance while the machine slept: another
    /// compactor may have started since (issue C7). Otherwise renews it if due.
    pub fn ensure_held(&self) -> Result<()> {
        if !self.current().is_live(self.repo.env.now()) {
            return Err(Error::Skipped(
                "the compaction lease expired before the work finished; nothing was committed"
                    .into(),
            ));
        }
        self.renew_if_due()
    }

    pub fn renew_if_due(&self) -> Result<()> {
        let held = self.current();
        let now = self.repo.env.now();
        if now < held.started.saturating_add(self.ttl / 3) || !held.is_live(now) {
            return Ok(());
        }
        if self.renewing.swap(true, Ordering::SeqCst) {
            return Ok(());
        }
        let result = self.replace(held, now);
        self.renewing.store(false, Ordering::SeqCst);
        result
    }

    fn replace(&self, old: Lease, now: u64) -> Result<()> {
        let new = Lease::new(old.client.clone(), now, self.ttl, self.repo.env.random()?);
        write(self.repo, &new)?;
        *self.current.lock().unwrap_or_else(|e| e.into_inner()) = new;
        self.repo.backend().delete(&old.path())
    }

    pub fn release(&self) -> Result<()> {
        self.repo.backend().delete(&self.current().path())
    }

    /// Runs `work` while a background thread keeps the lease renewed.
    pub fn with_heartbeat<T>(&self, work: impl FnOnce() -> T) -> T {
        std::thread::scope(|scope| {
            let (done, waiting) = channel::<()>();
            scope.spawn(move || {
                while let Err(RecvTimeoutError::Timeout) = waiting.recv_timeout(HEARTBEAT_POLL) {
                    if let Err(e) = self.renew_if_due() {
                        self.repo
                            .env
                            .warn(format!("could not renew the compaction lease: {e}"));
                    }
                }
            });
            let result = work();
            drop(done);
            result
        })
    }
}
