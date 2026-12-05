//! Textual metadata: configuration, manifests, ops, leases and their names.

pub mod config;
pub mod file_ref;
pub mod jcs;
pub mod layout;
pub mod lease;
pub mod manifest;
pub mod op;
pub mod policy;
pub mod refname;

pub use config::{CdcConfig, RepoConfig};
pub use file_ref::FileRef;
pub use manifest::{
    Conflict, Manifest, OrphanCandidate, QuarantineEntry, QuarantinedOp, Tombstone, TombstoneKind,
};
pub use op::{ConflictResolution, HeadUpdate, Op, PolicyUpdate, RefUpdate, UpdateKind};
pub use policy::Policy;
