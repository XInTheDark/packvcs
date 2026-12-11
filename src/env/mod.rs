//! Process environment shared by every operation: clock, directories, warnings.

mod client_id;
mod dirs;
mod entropy;
mod meter;
mod report;

use std::sync::Arc;

pub use client_id::{ClientId, load_or_create_client_id};
pub use dirs::Dirs;
pub use entropy::{Entropy, SystemEntropy};
pub use meter::{Meter, mebibytes};
pub use report::{MemoryReporter, Reporter, StderrReporter};

use crate::clock::{Clock, SystemClock};
use crate::error::Result;

#[derive(Clone)]
pub struct Env {
    pub clock: Arc<dyn Clock>,
    pub entropy: Arc<dyn Entropy>,
    pub reporter: Arc<dyn Reporter>,
    pub dirs: Dirs,
    pub client_id: ClientId,
}

impl Env {
    /// The environment of a real process.
    pub fn system() -> Result<Self> {
        let dirs = Dirs::from_process_env()?;
        let client_id = load_or_create_client_id(&dirs.config)?;
        Ok(Env {
            clock: process_clock(),
            entropy: Arc::new(SystemEntropy),
            reporter: Arc::new(StderrReporter::default()),
            dirs,
            client_id,
        })
    }

    pub fn warn(&self, message: impl AsRef<str>) {
        self.reporter.warn(message.as_ref());
    }

    pub fn note(&self, message: impl AsRef<str>) {
        self.reporter.note(message.as_ref());
    }

    /// A meter for `total` bytes, if that is enough to be worth one.
    pub fn meter(&self, verb: &'static str, total: u64) -> Option<Meter<'_>> {
        Meter::new(self.reporter.as_ref(), verb, total)
    }

    pub fn now(&self) -> u64 {
        self.clock.now()
    }

    pub fn random<const N: usize>(&self) -> Result<[u8; N]> {
        let mut bytes = [0u8; N];
        self.entropy.fill(&mut bytes)?;
        Ok(bytes)
    }

    pub fn random_uuid(&self) -> Result<uuid::Uuid> {
        Ok(uuid::Builder::from_random_bytes(self.random()?).into_uuid())
    }
}

fn process_clock() -> Arc<dyn Clock> {
    // Test builds let the harness pin the time of the processes it starts.
    #[cfg(feature = "test-sim")]
    if let Some(seconds) = std::env::var(crate::testing::sim::CLOCK_VARIABLE)
        .ok()
        .and_then(|v| v.parse().ok())
    {
        let clock = crate::testing::clock::VirtualClock::default();
        clock.set(seconds);
        return Arc::new(clock);
    }
    Arc::new(SystemClock)
}
