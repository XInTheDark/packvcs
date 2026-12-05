//! Deterministic, non-lossy merge of concurrent manifests, computed in memory
//! until a compaction seals it.

mod files;
mod values;

pub use files::merge_files;
pub use values::merge_values;

use crate::ids::ContentId;
use crate::meta::Manifest;

#[derive(Clone, Copy)]
pub struct Tip<'a> {
    pub id: ContentId,
    pub manifest: &'a Manifest,
}

#[cfg(test)]
mod tests;
