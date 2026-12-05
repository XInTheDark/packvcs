//! packvcs: Git repositories stored on Google Drive and other `rclone` remotes,
//! or on a mounted directory, without a server.
//!
//! The design is specified in `docs/SPEC.md`.

pub mod admin;
pub mod backend;
pub mod cdc;
pub mod clock;
pub mod compact;
pub mod digest;
pub mod env;
pub mod error;
pub mod fetch;
pub mod format;
pub mod gitcli;
pub mod helper;
pub mod ids;
pub mod meta;
pub mod objects;
pub mod pack;
pub mod push;
pub mod repo;
pub mod state;
#[cfg(any(test, feature = "test-sim"))]
pub mod testing;
pub mod verify;

pub use error::{Error, Result};
