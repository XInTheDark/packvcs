//! An op: one push, uploaded as an immutable JSON file named by its BLAKE3.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use super::config::FORMAT_VERSION;
use super::file_ref::FileRef;
use super::policy::Policy;
use super::refname::{PRIVATE_PREFIX, is_conflict_ref, is_valid_ref};
use crate::env::ClientId;
use crate::error::{Error, Result, corrupt};
use crate::format::envelope::ContainerKind;
use crate::ids::{ContentId, Oid};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateKind {
    Create,
    FastForward,
    Force,
    Cas,
    Delete,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RefUpdate {
    #[serde(rename = "ref")]
    pub name: String,
    /// The value the writer saw.
    pub old_oid: Option<Oid>,
    /// `None` deletes the ref.
    pub new_oid: Option<Oid>,
    pub kind: UpdateKind,
    /// The expected value of a compare-and-swap; `None` means "absent".
    #[serde(default)]
    pub lease_oid: Option<Oid>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConflictResolution {
    #[serde(rename = "ref")]
    pub name: String,
    pub oid: Oid,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeadUpdate {
    pub old_target: String,
    pub new_target: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PolicyUpdate {
    pub old_policy_hash: ContentId,
    pub policy: Policy,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Op {
    pub format_version: u32,
    pub repo_uuid: uuid::Uuid,
    pub client_id: ClientId,
    pub created_at: u64,
    pub nonce: uuid::Uuid,
    pub base_manifests: Vec<ContentId>,
    pub parent_ops: Vec<ContentId>,
    pub dag_height: u64,
    pub atomic_group: bool,
    pub updates: Vec<RefUpdate>,
    #[serde(default)]
    pub conflict_resolutions: Vec<ConflictResolution>,
    #[serde(default)]
    pub head_symref_update: Option<HeadUpdate>,
    #[serde(default)]
    pub policy_update: Option<PolicyUpdate>,
    #[serde(default)]
    pub packs: Vec<FileRef>,
    #[serde(default)]
    pub chunk_packs: Vec<FileRef>,
}

impl Op {
    pub fn encode(&self) -> Result<Vec<u8>> {
        serde_json::to_vec(self).map_err(|e| Error::Io(format!("cannot encode op: {e}")))
    }

    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let op: Op = serde_json::from_slice(bytes)
            .map_err(|e| Error::Integrity(format!("malformed op: {e}")))?;
        op.validate()?;
        Ok(op)
    }

    pub fn validate(&self) -> Result<()> {
        if self.format_version != FORMAT_VERSION {
            return corrupt(format!("unsupported op format {}", self.format_version));
        }
        let mut seen = BTreeSet::new();
        for update in &self.updates {
            let name = &update.name;
            if !is_valid_ref(name) || name.starts_with(PRIVATE_PREFIX) {
                return corrupt(format!("op updates forbidden ref `{name}`"));
            }
            if !seen.insert(name) {
                return corrupt(format!("op updates `{name}` twice"));
            }
        }
        if let Some(bad) = self
            .conflict_resolutions
            .iter()
            .find(|r| !is_conflict_ref(&r.name))
        {
            return corrupt(format!("`{}` is not a conflict ref", bad.name));
        }
        if let Some(head) = &self.head_symref_update
            && !is_valid_ref(&head.new_target)
        {
            return corrupt("op sets HEAD to an invalid ref");
        }
        self.packs
            .iter()
            .try_for_each(|p| p.expect(ContainerKind::Pack))?;
        self.chunk_packs
            .iter()
            .try_for_each(|p| p.expect(ContainerKind::ChunkPack))
    }

    /// Every pack and chunk pack this op uploaded.
    pub fn files(&self) -> impl Iterator<Item = &FileRef> {
        self.packs.iter().chain(&self.chunk_packs)
    }

    /// Ids of the commits or tags the op points refs at.
    pub fn new_tips(&self) -> impl Iterator<Item = Oid> + '_ {
        self.updates.iter().filter_map(|u| u.new_oid)
    }
}
