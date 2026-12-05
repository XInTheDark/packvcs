//! Cheaply cloneable file contents, either owned or memory-mapped.

use std::fs::File;
use std::ops::Deref;
use std::path::Path;
use std::sync::Arc;

use crate::error::{Context, Result};

enum Backing {
    Owned(Vec<u8>),
    Mapped(memmap2::Mmap),
}

#[derive(Clone)]
pub struct SharedBytes(Arc<Backing>);

impl SharedBytes {
    /// Maps an immutable file. Callers must only pass files that are never
    /// modified in place: cache entries and staged containers are written once.
    pub fn map(path: &Path) -> Result<Self> {
        let file = File::open(path).context(path.display())?;
        if file.metadata()?.len() == 0 {
            return Ok(SharedBytes::from(Vec::new()));
        }
        // SAFETY: the mapped files are content-addressed and created by atomic
        // rename; eviction unlinks them, which leaves existing mappings valid.
        #[allow(unsafe_code)]
        let map = unsafe { memmap2::Mmap::map(&file) }.context(path.display())?;
        Ok(SharedBytes(Arc::new(Backing::Mapped(map))))
    }
}

impl From<Vec<u8>> for SharedBytes {
    fn from(bytes: Vec<u8>) -> Self {
        SharedBytes(Arc::new(Backing::Owned(bytes)))
    }
}

impl Deref for SharedBytes {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        match &*self.0 {
            Backing::Owned(bytes) => bytes,
            Backing::Mapped(map) => map,
        }
    }
}
