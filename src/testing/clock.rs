//! A clock that only moves when told to, or when something sleeps on it.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use crate::clock::Clock;

/// A fixed start, so that runs are reproducible.
pub const START: u64 = 1_900_000_000;

pub const HOUR: u64 = 3_600;
pub const DAY: u64 = 86_400;

#[derive(Debug)]
pub struct VirtualClock {
    now: AtomicU64,
}

impl Default for VirtualClock {
    fn default() -> Self {
        VirtualClock {
            now: AtomicU64::new(START),
        }
    }
}

impl VirtualClock {
    pub fn advance(&self, seconds: u64) {
        self.now.fetch_add(seconds, Ordering::SeqCst);
    }

    pub fn set(&self, seconds: u64) {
        self.now.store(seconds, Ordering::SeqCst);
    }
}

impl Clock for VirtualClock {
    fn now(&self) -> u64 {
        self.now.load(Ordering::SeqCst)
    }

    fn sleep(&self, duration: Duration) {
        self.advance(duration.as_secs());
    }
}

/// A machine whose clock is wrong by a fixed amount.
pub struct SkewedClock {
    pub base: Arc<VirtualClock>,
    pub offset: i64,
}

impl Clock for SkewedClock {
    fn now(&self) -> u64 {
        self.base.now().saturating_add_signed(self.offset)
    }

    fn sleep(&self, duration: Duration) {
        self.base.sleep(duration);
    }
}
