//! Publishing an op: the only way anything but compaction changes a repository.

use crate::error::Result;
use crate::ids::ContentId;
use crate::meta::config::FORMAT_VERSION;
use crate::meta::layout::op_path;
use crate::meta::{ConflictResolution, FileRef, HeadUpdate, Op, PolicyUpdate, RefUpdate};
use crate::repo::{RepoView, Repository};

/// The contents of a new op; its causal position comes from the view.
#[derive(Default)]
pub struct Draft {
    pub atomic: bool,
    pub updates: Vec<RefUpdate>,
    pub resolutions: Vec<ConflictResolution>,
    pub head: Option<HeadUpdate>,
    pub policy: Option<PolicyUpdate>,
    pub packs: Vec<FileRef>,
    pub chunk_packs: Vec<FileRef>,
}

/// Uploads the op after everything it refers to is in place.
pub fn submit(repo: &Repository, view: &RepoView, draft: Draft) -> Result<ContentId> {
    let parents = view.op_parents();
    let op = Op {
        format_version: FORMAT_VERSION,
        repo_uuid: repo.config.repo_uuid,
        client_id: repo.env.client_id.clone(),
        created_at: repo.env.now(),
        nonce: repo.env.random_uuid()?,
        base_manifests: {
            let mut tips = view.manifests.tips.clone();
            tips.sort();
            tips
        },
        dag_height: view.dag_height(&parents),
        parent_ops: parents,
        atomic_group: draft.atomic,
        updates: draft.updates,
        conflict_resolutions: draft.resolutions,
        head_symref_update: draft.head,
        policy_update: draft.policy,
        packs: draft.packs,
        chunk_packs: draft.chunk_packs,
    };
    op.validate()?;
    let bytes = op.encode()?;
    let id = ContentId::of(&bytes);
    repo.upload_bytes(&op_path(id), &bytes)?;
    Ok(id)
}
