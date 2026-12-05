//! Deterministic simulation of the storage packvcs runs on (SPEC §5.1).
//!
//! Compiled for unit tests and, behind the `test-sim` feature, for the
//! end-to-end suite that drives real `git` against a simulated Drive.

pub mod clock;
pub mod drive;
pub mod entropy;
pub mod fuse;
pub mod fuzzer;
pub mod harness;
pub mod oracle;
pub mod scenarios;
#[cfg(unix)]
pub mod sim;
