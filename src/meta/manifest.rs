//! A manifest: the compacted state of a repository at one point in its history.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use super::config::FORMAT_VERSION;
use super::file_ref::FileRef;
use super::layout::{is_sweepable, op_path};
use super::policy::Policy;
use super::refname::{is_conflict_ref, is_valid_ref};
use crate::env::ClientId;
use crate::error::{Error, Result, corrupt};
use crate::format::envelope::ContainerKind;
use crate::ids::{ContentId, Oid};

/// A divergent value preserved until someone resolves it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Conflict {
    #[serde(rename = "ref")]
    pub target: String,
    pub oid: Oid,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuarantineEntry {
    pub file: FileRef,
    pub quarantined_at: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuarantinedOp {
    pub op_id: ContentId,
    pub packs: Vec<String>,
    pub chunk_packs: Vec<String>,
    pub quarantined_at: u64,
}

impl QuarantinedOp {
    pub fn paths(&self) -> impl Iterator<Item = String> + '_ {
        std::iter::once(op_path(self.op_id))
            .chain(self.packs.iter().cloned())
            .chain(self.chunk_packs.iter().cloned())
    }
}

/// Which grace period governs a tombstone.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TombstoneKind {
    File,
    Manifest,
    Op,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tombstone {
    pub path: String,
    pub kind: TombstoneKind,
    pub tombstoned_at: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrphanCandidate {
    pub path: String,
    pub first_seen_at: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    pub format_version: u32,
    pub repo_uuid: uuid::Uuid,
    pub seq: u64,
    pub created_at: u64,
    pub created_by: ClientId,
    pub parent_manifests: Vec<ContentId>,
    pub refs: BTreeMap<String, Oid>,
    pub head_symref: String,
    pub policy: Policy,
    pub conflicts: BTreeMap<String, Conflict>,
    /// Conflict refs removed on purpose, with the time, so a sibling manifest
    /// cannot bring them back.
    pub resolved_conflicts: BTreeMap<String, u64>,
    pub active_packs: Vec<FileRef>,
    pub active_chunk_packs: Vec<FileRef>,
    pub quarantine_packs: Vec<QuarantineEntry>,
    pub quarantined_ops: Vec<QuarantinedOp>,
    pub pack_index_layers: Vec<FileRef>,
    pub chunk_index_layers: Vec<FileRef>,
    pub history_dag_layers: Vec<FileRef>,
    pub op_frontier: Vec<ContentId>,
    pub tombstones: Vec<Tombstone>,
    pub orphan_candidates: Vec<OrphanCandidate>,
}

impl Manifest {
    /// The first manifest of a new repository.
    pub fn genesis(
        repo_uuid: uuid::Uuid,
        client: ClientId,
        now: u64,
        head_symref: String,
        policy: Policy,
    ) -> Self {
        Manifest {
            format_version: FORMAT_VERSION,
            repo_uuid,
            seq: 0,
            created_at: now,
            created_by: client,
            parent_manifests: Vec::new(),
            refs: BTreeMap::new(),
            head_symref,
            policy,
            conflicts: BTreeMap::new(),
            resolved_conflicts: BTreeMap::new(),
            active_packs: Vec::new(),
            active_chunk_packs: Vec::new(),
            quarantine_packs: Vec::new(),
            quarantined_ops: Vec::new(),
            pack_index_layers: Vec::new(),
            chunk_index_layers: Vec::new(),
            history_dag_layers: Vec::new(),
            op_frontier: Vec::new(),
            tombstones: Vec::new(),
            orphan_candidates: Vec::new(),
        }
    }

    pub fn encode(&self) -> Result<Vec<u8>> {
        serde_json::to_vec(self).map_err(|e| Error::Io(format!("cannot encode manifest: {e}")))
    }

    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let manifest: Manifest = serde_json::from_slice(bytes)
            .map_err(|e| Error::Integrity(format!("malformed manifest: {e}")))?;
        manifest.validate()?;
        Ok(manifest)
    }

    pub fn validate(&self) -> Result<()> {
        if self.format_version != FORMAT_VERSION {
            return corrupt(format!(
                "unsupported manifest format {}",
                self.format_version
            ));
        }
        if let Some(bad) = self.refs.keys().find(|r| !is_valid_ref(r)) {
            return corrupt(format!("manifest lists invalid ref `{bad}`"));
        }
        if let Some(bad) = self.conflicts.keys().find(|r| !is_conflict_ref(r)) {
            return corrupt(format!("`{bad}` is not a conflict ref"));
        }
        for (files, kind) in self.required_groups() {
            files.iter().try_for_each(|f| f.expect(kind))?;
        }
        let quarantine_ok = self.quarantine_packs.iter().all(|q| {
            matches!(
                q.file.kind(),
                Some(ContainerKind::Pack | ContainerKind::ChunkPack)
            )
        });
        if !quarantine_ok {
            return corrupt("quarantine lists a file that is not a pack");
        }
        self.validate_paths()
    }

    fn validate_paths(&self) -> Result<()> {
        // GC deletes exactly these paths, so none may point outside our layout.
        let listed = self
            .tombstones
            .iter()
            .map(|t| &t.path)
            .chain(self.orphan_candidates.iter().map(|o| &o.path))
            .chain(
                self.quarantined_ops
                    .iter()
                    .flat_map(|q| q.packs.iter().chain(&q.chunk_packs)),
            );
        for path in listed {
            if !is_sweepable(path) {
                return corrupt(format!("manifest names a foreign path `{path}`"));
            }
        }
        Ok(())
    }

    fn required_groups(&self) -> [(&Vec<FileRef>, ContainerKind); 5] {
        [
            (&self.active_packs, ContainerKind::Pack),
            (&self.active_chunk_packs, ContainerKind::ChunkPack),
            (&self.pack_index_layers, ContainerKind::ObjectLayer),
            (&self.chunk_index_layers, ContainerKind::ChunkLayer),
            (&self.history_dag_layers, ContainerKind::DagLayer),
        ]
    }

    /// Files that must be present for the manifest to be visible (SPEC §2.3.1).
    pub fn required_files(&self) -> impl Iterator<Item = &FileRef> {
        self.required_groups()
            .into_iter()
            .flat_map(|(files, _)| files)
    }

    /// Every path the manifest keeps alive, tombstones excepted (SPEC §2.3.5).
    pub fn referenced_paths(&self) -> BTreeSet<String> {
        let mut paths: BTreeSet<String> = self.required_files().map(|f| f.path.clone()).collect();
        paths.extend(self.quarantine_packs.iter().map(|q| q.file.path.clone()));
        paths.extend(self.quarantined_ops.iter().flat_map(QuarantinedOp::paths));
        paths.extend(self.op_frontier.iter().map(|id| op_path(*id)));
        paths
    }
}
