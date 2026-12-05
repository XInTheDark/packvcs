//! A summary of a repository's current state.

use std::collections::BTreeMap;

use crate::backend::DurabilityClass;
use crate::compact::live_leases;
use crate::error::Result;
use crate::ids::{ContentId, ObjectFormat};
use crate::meta::lease::Lease;
use crate::meta::{Conflict, FileRef};
use crate::repo::{Guard, Repository};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FileTotal {
    pub count: usize,
    pub bytes: u64,
}

fn total<'a>(files: impl IntoIterator<Item = &'a FileRef>) -> FileTotal {
    files
        .into_iter()
        .fold(FileTotal::default(), |sum, f| FileTotal {
            count: sum.count + 1,
            bytes: sum.bytes.saturating_add(f.file_size),
        })
}

#[derive(Clone, Debug)]
pub struct Status {
    pub repo_uuid: uuid::Uuid,
    pub object_format: ObjectFormat,
    pub durability: DurabilityClass,
    pub head: String,
    pub refs: usize,
    pub conflicts: BTreeMap<String, Conflict>,
    pub manifest_sequence: u64,
    /// More than one means concurrent compactions await sealing.
    pub manifest_tips: Vec<ContentId>,
    pub live_ops: usize,
    pub pending_ops: usize,
    pub quarantined_ops: usize,
    pub packs: FileTotal,
    pub chunk_packs: FileTotal,
    pub quarantine: FileTotal,
    pub awaiting_deletion: usize,
    pub compactors: Vec<String>,
    pub client_id: String,
    pub may_compact: bool,
    pub leases: Vec<Lease>,
}

pub fn status(repo: &Repository) -> Result<Status> {
    let view = repo.view(Guard::Reader)?;
    let m = &view.effective;
    let state = view.state();
    let me = repo.env.client_id.as_str();
    Ok(Status {
        repo_uuid: repo.config.repo_uuid,
        object_format: repo.format(),
        durability: repo.backend().durability_class(),
        head: state.head.clone(),
        refs: state.refs.len(),
        conflicts: state.conflicts.clone(),
        manifest_sequence: m.seq,
        manifest_tips: view.manifests.tips.clone(),
        live_ops: view.ops.live.len(),
        pending_ops: view.ops.pending.len(),
        quarantined_ops: view.ops.quarantined.len(),
        packs: total(&m.active_packs),
        chunk_packs: total(&m.active_chunk_packs),
        quarantine: total(m.quarantine_packs.iter().map(|q| &q.file)),
        awaiting_deletion: m.tombstones.len() + m.orphan_candidates.len(),
        compactors: state.policy.compaction.designated_compactors.clone(),
        client_id: me.to_string(),
        may_compact: m.policy.allows_compactor(me),
        leases: live_leases(repo)?,
    })
}
