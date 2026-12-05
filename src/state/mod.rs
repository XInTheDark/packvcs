//! The state machine of SPEC §2: what a repository's files currently mean.

pub mod ancestry;
pub mod eval;
pub mod graph;
pub mod live;
pub mod manifests;
pub mod merge;
pub mod snapshot;
pub mod watermark;
