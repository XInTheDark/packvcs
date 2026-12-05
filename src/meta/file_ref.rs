//! A manifest's or op's declaration of one remote container.

use serde::{Deserialize, Serialize};

use super::layout::{FileClass, classify};
use crate::error::{Result, corrupt};
use crate::format::envelope::ContainerKind;
use crate::ids::ContentId;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct FileRef {
    pub path: String,
    pub file_size: u64,
    pub footer_blake3: ContentId,
}

impl FileRef {
    pub fn new(kind: ContainerKind, id: ContentId, file_size: u64, footer: ContentId) -> Self {
        FileRef {
            path: super::layout::container_path(kind, id),
            file_size,
            footer_blake3: footer,
        }
    }

    /// The container's content id, taken from its name.
    pub fn id(&self) -> Result<ContentId> {
        match classify(&self.path) {
            Some(FileClass::Container { id, .. }) => Ok(id),
            _ => corrupt(format!("`{}` is not a container path", self.path)),
        }
    }

    pub fn kind(&self) -> Option<ContainerKind> {
        match classify(&self.path) {
            Some(FileClass::Container { kind, .. }) => Some(kind),
            _ => None,
        }
    }

    pub(super) fn expect(&self, kind: ContainerKind) -> Result<()> {
        if self.kind() != Some(kind) {
            return corrupt(format!("`{}` is not a {kind:?} file", self.path));
        }
        Ok(())
    }
}
