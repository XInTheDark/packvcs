//! A repository as read from its remote: caching, indexes and resolved state.

pub mod cache;
pub mod catalog;
mod index;
mod init;
mod load;
pub mod objects;
mod remote;
mod sections;
mod view;

pub use index::Layer;
pub use init::{InitOptions, Initialized, init};
pub use load::History;
pub use remote::{DEFAULT_RANGE_THRESHOLD, Repository};
pub use view::{Guard, RepoView};
