//! Reading one snapshot of the remote: its listing, its history layers, and
//! only the manifests and ops that can still matter.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use super::remote::Repository;
use crate::backend::parallel;
use crate::error::{Error, Result};
use crate::ids::ContentId;
use crate::meta::layout::{FileClass, MANIFESTS, OPS, classify};
use crate::meta::{Manifest, Op};
use crate::state::graph::Dag;
use crate::state::manifests;
use crate::state::snapshot::{Listing, Snapshot};

/// History DAGs gathered from layers and listed files.
#[derive(Clone, Debug, Default)]
pub struct History {
    pub manifests: Dag,
    pub ops: Dag,
}

impl Repository {
    /// Superseded manifests and folded ops stay listed for their grace period.
    /// The history layers already record their links, so their files are not
    /// downloaded.
    pub fn snapshot(&self) -> Result<(Snapshot, History)> {
        let listing = Listing::new(self.backend().list_tree()?);
        let mut history = History::default();
        let manifests = self.load_manifests(&listing, &mut history)?;
        let ops = self.load_ops(&listing, &history.ops)?;
        let snapshot = Snapshot {
            listing,
            manifests,
            ops,
        };
        crate::state::live::declare_listed(&snapshot, &mut history.ops);
        Ok((snapshot, history))
    }

    /// The bytes of a listed metadata file named by its hash. `None` if the
    /// file is damaged or vanished; neither makes it visible.
    fn metadata_file(
        &self,
        path: &str,
        id: ContentId,
        listing: &Listing,
    ) -> Result<Option<Vec<u8>>> {
        match self.fetch_file(path, id, None, Some(listing)) {
            Ok(local) => Ok(Some(std::fs::read(local)?)),
            Err(Error::Integrity(message)) => {
                self.env.warn(format!("ignoring {path}: {message}"));
                Ok(None)
            }
            Err(e) => match self.backend().stat(path, false)? {
                None => Ok(None),
                Some(_) => Err(e),
            },
        }
    }

    fn load_manifest(
        &self,
        path: &str,
        seq: u64,
        id: ContentId,
        listing: &Listing,
    ) -> Result<Option<Manifest>> {
        let Some(bytes) = self.metadata_file(path, id, listing)? else {
            return Ok(None);
        };
        match Manifest::decode(&bytes) {
            Ok(m) if m.seq == seq && m.repo_uuid == self.config.repo_uuid => return Ok(Some(m)),
            Ok(_) => self
                .env
                .warn(format!("ignoring {path}: it belongs elsewhere")),
            Err(e) => self.env.warn(format!("ignoring {path}: {e}")),
        }
        Ok(None)
    }

    /// A listed manifest by id, whether or not the snapshot needed it.
    pub(super) fn listed_manifest(
        &self,
        listing: &Listing,
        id: ContentId,
    ) -> Result<Option<Manifest>> {
        match listed_manifests(listing).find(|(_, listed, _)| *listed == id) {
            Some((seq, _, path)) => self.load_manifest(path, seq, id, listing),
            None => Ok(None),
        }
    }

    /// Reads newest first, so that whatever a usable manifest supersedes is
    /// known before its turn comes. Fills `history` from the usable ones.
    fn load_manifests(
        &self,
        listing: &Listing,
        history: &mut History,
    ) -> Result<BTreeMap<ContentId, Arc<Manifest>>> {
        let mut listed: Vec<_> = listed_manifests(listing).collect();
        listed.sort_unstable_by(|a, b| b.cmp(a));
        let mut found = BTreeMap::new();
        let mut superseded = BTreeSet::new();
        let mut read = BTreeSet::new();
        for (seq, id, path) in listed {
            if superseded.contains(&id) {
                continue;
            }
            let Some(manifest) = self.load_manifest(path, seq, id, listing)? else {
                continue;
            };
            history
                .manifests
                .insert(id, seq, &manifest.parent_manifests);
            if manifests::is_usable(&manifest, listing) {
                self.read_history(&manifest, listing, &mut read, history)?;
                superseded.extend(history.manifests.ancestors([&id]));
            }
            found.insert(id, Arc::new(manifest));
        }
        Ok(found)
    }

    fn read_history(
        &self,
        manifest: &Manifest,
        listing: &Listing,
        read: &mut BTreeSet<String>,
        history: &mut History,
    ) -> Result<()> {
        let unread = manifest.history_dag_layers.iter();
        self.download_all(unread.filter(|f| !read.contains(&f.path)), Some(listing))?;
        for file in &manifest.history_dag_layers {
            if read.insert(file.path.clone()) {
                let edges = self.history_layer(file, Some(listing))?;
                history.manifests.extend(&edges.manifests);
                history.ops.extend(&edges.ops);
            }
        }
        Ok(())
    }

    /// `folded` holds the ops history layers record, which only folded ops are.
    fn load_ops(&self, listing: &Listing, folded: &Dag) -> Result<BTreeMap<ContentId, Arc<Op>>> {
        let wanted: Vec<(&str, ContentId)> = listing
            .paths_in(OPS)
            .filter_map(|path| match classify(path) {
                Some(FileClass::Op { id }) if !folded.contains(&id) => Some((path, id)),
                _ => None,
            })
            .collect();
        let read = parallel::each(self.backend().parallelism(), &wanted, |&(path, id)| {
            self.metadata_file(path, id, listing)
        })?;
        let mut found = BTreeMap::new();
        for ((path, id), bytes) in wanted.into_iter().zip(read) {
            let Some(bytes) = bytes else {
                continue;
            };
            match Op::decode(&bytes) {
                Ok(op) if op.repo_uuid == self.config.repo_uuid => {
                    found.insert(id, Arc::new(op));
                }
                Ok(_) => self
                    .env
                    .warn(format!("ignoring {path}: it belongs elsewhere")),
                Err(e) => self.env.warn(format!("ignoring {path}: {e}")),
            }
        }
        Ok(found)
    }
}

fn listed_manifests(listing: &Listing) -> impl Iterator<Item = (u64, ContentId, &str)> {
    listing
        .paths_in(MANIFESTS)
        .filter_map(|path| match classify(path) {
            Some(FileClass::Manifest { seq, id }) => Some((seq, id, path)),
            _ => None,
        })
}
