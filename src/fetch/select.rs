//! Walking from what git wants to the objects it lacks, as the filter and the
//! shallow cut allow.

use std::cell::RefCell;
use std::collections::{BTreeSet, HashSet, VecDeque};

use super::filter::Filter;
use crate::error::{Error, Result};
use crate::format::object::ObjectType;
use crate::format::pvk::ObjectRecord;
use crate::gitcli::BatchReader;
use crate::ids::Oid;
use crate::objects::links::links;
use crate::repo::catalog::Found;
use crate::repo::objects::RemoteObjects;

/// Where a walk starts.
#[derive(Clone, Copy)]
pub(super) struct Root {
    pub oid: Oid,
    /// Named by git itself, so taken whatever the filter says.
    pub wanted: bool,
}

pub(super) struct Selector<'a> {
    objects: &'a RemoteObjects<'a>,
    presence: &'a RefCell<BatchReader>,
    filter: Filter,
    /// Commits whose parents a shallow fetch leaves out.
    boundary: BTreeSet<Oid>,
    /// Looked at already: selected, held locally or filtered out.
    seen: HashSet<Oid>,
    found: Vec<Found<ObjectRecord>>,
}

impl<'a> Selector<'a> {
    pub fn new(
        objects: &'a RemoteObjects<'a>,
        presence: &'a RefCell<BatchReader>,
        filter: Filter,
        boundary: BTreeSet<Oid>,
    ) -> Self {
        Selector {
            objects,
            presence,
            filter,
            boundary,
            seen: HashSet::new(),
            found: Vec::new(),
        }
    }

    /// The objects selected so far.
    pub fn finish(self) -> Vec<Found<ObjectRecord>> {
        self.found
    }

    /// Takes whatever the roots lead to that is not held yet. Objects held
    /// locally are not entered: what they refer to is held too, or is promised
    /// to a partial clone.
    pub fn take(&mut self, roots: impl IntoIterator<Item = Root>) -> Result<()> {
        let mut queue: VecDeque<Root> = roots.into_iter().collect();
        while let Some(next) = queue.pop_front() {
            self.visit(next, &mut queue)?;
        }
        Ok(())
    }

    fn visit(&mut self, root: Root, queue: &mut VecDeque<Root>) -> Result<()> {
        if self.seen.contains(&root.oid) {
            return Ok(());
        }
        if self.presence.borrow_mut().info(root.oid)?.is_some() {
            self.seen.insert(root.oid);
            return Ok(());
        }
        let Some(found) = self.objects.locate(root.oid)? else {
            return self.missing(root);
        };
        let kind = found.record.object_type;
        let omitted = match kind {
            ObjectType::Tree => self.filter.no_trees,
            ObjectType::Blob => self.filter.omits_blob(found.record.resolved_size),
            _ => false,
        };
        if omitted && !root.wanted {
            return Ok(());
        }
        self.seen.insert(root.oid);
        if kind != ObjectType::Blob {
            self.follow(root, &found, queue)?;
        }
        self.found.push(found);
        Ok(())
    }

    fn follow(
        &self,
        from: Root,
        found: &Found<ObjectRecord>,
        queue: &mut VecDeque<Root>,
    ) -> Result<()> {
        let (kind, data) = self.objects.read_stored(found)?;
        let format = self.objects.repo.format();
        for (at, link) in links(kind, &data, format)?.into_iter().enumerate() {
            // A commit links its tree first, then its parents.
            let parent = kind == ObjectType::Commit && at > 0;
            let cut_off = parent && self.boundary.contains(&from.oid);
            let unwanted_file = link.file && self.filter.omits_all_blobs();
            let unwanted_directory =
                self.filter.no_trees && !parent && kind != ObjectType::Tag && !link.file;
            if cut_off || unwanted_file || unwanted_directory {
                continue;
            }
            queue.push_back(Root {
                oid: link.oid,
                // Whoever asks for a tag asks for what it tags.
                wanted: from.wanted && kind == ObjectType::Tag,
            });
        }
        Ok(())
    }

    fn missing(&self, root: Root) -> Result<()> {
        let message = format!("object {} is in no remote pack", root.oid);
        if root.wanted {
            return Err(Error::Integrity(message));
        }
        self.objects.repo.env.warn(message);
        Ok(())
    }
}
