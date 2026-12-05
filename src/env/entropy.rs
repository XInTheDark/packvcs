//! Where unpredictable bytes come from: nonces and identifiers that must differ
//! between uploads. Tests substitute a seeded source so that histories replay.

use crate::error::{Error, Result};

pub trait Entropy: Send + Sync {
    fn fill(&self, out: &mut [u8]) -> Result<()>;
}

/// The operating system's random source.
pub struct SystemEntropy;

impl Entropy for SystemEntropy {
    fn fill(&self, out: &mut [u8]) -> Result<()> {
        getrandom::fill(out).map_err(|e| Error::Io(format!("no randomness: {e}")))
    }
}
