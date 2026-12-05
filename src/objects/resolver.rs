//! Resolving delta chains in many packs, keeping recently built bases.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

use super::pack_entry::{self, EntryKind, MAX_OBJECT};
use crate::error::Result;
use crate::format::object::ObjectType;
use crate::ids::{ContentId, ObjectFormat};

/// Resolved objects kept as possible delta bases, in bytes.
const CACHE_LIMIT: usize = 96 << 20;

pub type Resolved = Arc<(ObjectType, Vec<u8>)>;

#[derive(Default)]
struct Cache {
    entries: HashMap<(ContentId, u64), Resolved>,
    bytes: usize,
}

impl Cache {
    fn insert(&mut self, key: (ContentId, u64), value: Resolved) {
        if self.bytes + value.1.len() > CACHE_LIMIT {
            self.entries.clear();
            self.bytes = 0;
        }
        self.bytes += value.1.len();
        self.entries.insert(key, value);
    }
}

#[derive(Default)]
pub struct Resolver {
    cache: RefCell<Cache>,
}

impl Resolver {
    /// The object at `offset` of `pack`, which `id` identifies.
    pub fn resolve(
        &self,
        id: ContentId,
        pack: &[u8],
        offset: u64,
        format: ObjectFormat,
    ) -> Result<Resolved> {
        let mut chain = Vec::new();
        let mut at = offset;
        // Base offsets strictly decrease, so this ends.
        let mut value = loop {
            if let Some(hit) = self.cache.borrow().entries.get(&(id, at)) {
                break hit.clone();
            }
            let entry = pack_entry::parse(pack, at, format)?;
            match entry.kind {
                EntryKind::Whole(kind) => {
                    let value = Arc::new((kind, pack_entry::inflate(pack, at, &entry)?));
                    self.cache.borrow_mut().insert((id, at), value.clone());
                    break value;
                }
                EntryKind::Delta { base_offset } => {
                    chain.push((at, pack_entry::inflate(pack, at, &entry)?));
                    at = base_offset;
                }
            }
        };
        for (at, delta) in chain.into_iter().rev() {
            let data = super::delta::apply(&value.1, &delta, MAX_OBJECT)?;
            value = Arc::new((value.0, data));
            self.cache.borrow_mut().insert((id, at), value.clone());
        }
        Ok(value)
    }
}
