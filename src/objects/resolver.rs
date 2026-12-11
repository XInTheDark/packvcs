//! Resolving delta chains in many packs, keeping recently built bases.

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

use super::pack_entry::{self, EntryKind, MAX_OBJECT};
use crate::error::{Result, corrupt};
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
    /// The object at `offset` of the pack `id` identifies. `entry_at` gives the
    /// bytes of the entry at an offset, which may run past its end.
    pub fn resolve<'p>(
        &self,
        id: ContentId,
        entry_at: impl Fn(u64) -> Result<Cow<'p, [u8]>>,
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
            let bytes = entry_at(at)?;
            let entry = pack_entry::parse_entry(&bytes, at, format)?;
            let data = pack_entry::inflate_entry(&bytes, at, &entry)?;
            match entry.kind {
                EntryKind::Whole(kind) => {
                    let value = Arc::new((kind, data));
                    self.cache.borrow_mut().insert((id, at), value.clone());
                    break value;
                }
                EntryKind::Delta { base_offset } => {
                    chain.push((at, data));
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

/// An entry source over a whole pack held in memory.
pub fn within<'p>(pack: &'p [u8]) -> impl Fn(u64) -> Result<Cow<'p, [u8]>> {
    move |offset| match usize::try_from(offset).ok().and_then(|o| pack.get(o..)) {
        Some(rest) => Ok(Cow::Borrowed(rest)),
        None => corrupt("pack entry offset is outside the pack"),
    }
}
