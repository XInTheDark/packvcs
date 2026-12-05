//! Reachability walks over any source of objects.

use std::collections::{BTreeMap, BTreeSet};

use super::links::links;
use crate::error::Result;
use crate::format::object::ObjectType;
use crate::ids::{ObjectFormat, Oid};

pub trait ObjectProvider {
    /// The type of an object, or `None` if this source does not hold it.
    fn object_type(&self, oid: Oid) -> Result<Option<ObjectType>>;

    /// Contents of a held commit, tree or tag.
    fn read(&self, oid: Oid) -> Result<Vec<u8>>;
}

#[derive(Debug, Default)]
pub struct Walk {
    /// Every object reached, with its type and a file name where one is known.
    pub reached: BTreeMap<Oid, (ObjectType, Option<Vec<u8>>)>,
    /// Objects referred to but not held by the source.
    pub missing: BTreeSet<Oid>,
}

/// Follows links from `roots`, not entering anything `stop` accepts. Blobs are
/// recorded but never read.
pub fn walk(
    provider: &dyn ObjectProvider,
    format: ObjectFormat,
    roots: impl IntoIterator<Item = Oid>,
    mut stop: impl FnMut(Oid) -> Result<bool>,
) -> Result<Walk> {
    let mut result = Walk::default();
    let mut queue: Vec<(Oid, Option<Vec<u8>>)> = roots.into_iter().map(|o| (o, None)).collect();
    while let Some((oid, name)) = queue.pop() {
        if result.reached.contains_key(&oid) || result.missing.contains(&oid) || stop(oid)? {
            continue;
        }
        let Some(kind) = provider.object_type(oid)? else {
            result.missing.insert(oid);
            continue;
        };
        if kind != ObjectType::Blob {
            let data = provider.read(oid)?;
            queue.extend(
                links(kind, &data, format)?
                    .into_iter()
                    .map(|l| (l.oid, l.name)),
            );
        }
        result.reached.insert(oid, (kind, name));
    }
    Ok(result)
}
