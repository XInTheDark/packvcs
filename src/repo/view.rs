//! One consistent reading of a repository: `M_eff`, `O_live` and the effective
//! refs (SPEC §2.3 to §2.5).

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use super::catalog::{ChunkCatalog, ObjectCatalog, Sources};
use super::load::History;
use super::objects::RemoteObjects;
use super::remote::Repository;
use crate::error::{Error, Result, corrupt};
use crate::ids::ContentId;
use crate::meta::Manifest;
use crate::state::eval::{self, RefState, Resolution};
use crate::state::live::{self, OpView};
use crate::state::manifests::{self, ManifestView};
use crate::state::merge::{Tip, merge_files, merge_values};
use crate::state::snapshot::{Listing, Snapshot};
use crate::state::watermark::{Watermark, WatermarkStore};

/// Waits between listings while a lagging remote catches up: 30 seconds in all.
const LAG_BACKOFF: [u64; 5] = [1, 2, 4, 8, 15];

/// Which watermarks a reading must respect.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Guard {
    /// Never fall behind a manifest already seen.
    Reader,
    /// Also never fork from before the last manifest written here.
    Compactor,
}

pub struct RepoView {
    pub snapshot: Snapshot,
    pub listing: Arc<Listing>,
    pub history: History,
    pub manifests: ManifestView,
    /// The single tip, or the in-memory merge of several.
    pub effective: Manifest,
    pub ops: OpView,
    pub resolution: Resolution,
}

impl RepoView {
    pub fn state(&self) -> &RefState {
        &self.resolution.state
    }

    pub fn object_catalog(&self) -> ObjectCatalog {
        ObjectCatalog::new(Sources::objects(
            &self.effective,
            &self.ops.live,
            self.listing.clone(),
        ))
    }

    pub fn chunk_catalog(&self) -> ChunkCatalog {
        ChunkCatalog::new(Sources::chunks(
            &self.effective,
            &self.ops.live,
            self.listing.clone(),
        ))
    }

    /// `OpAntichain(M_eff.op_frontier ∪ O_live)`: the parents of a new op.
    pub fn op_parents(&self) -> Vec<ContentId> {
        let mut candidates: BTreeSet<ContentId> =
            self.effective.op_frontier.iter().copied().collect();
        candidates.extend(self.ops.live.iter().map(|o| o.id));
        self.history
            .ops
            .antichain(&candidates)
            .into_iter()
            .collect()
    }

    pub fn dag_height(&self, parents: &[ContentId]) -> u64 {
        parents
            .iter()
            .map(|p| self.history.ops.rank(p).unwrap_or(0) + 1)
            .max()
            .unwrap_or(0)
    }
}

impl Repository {
    fn watermarks(&self) -> WatermarkStore {
        WatermarkStore::new(&self.env.dirs.state, self.config.repo_uuid)
    }

    /// Lists until the watermarks are satisfied, then resolves the state.
    pub fn view(&self, guard: Guard) -> Result<RepoView> {
        let mark = self.watermarks().load()?;
        let mut waits = LAG_BACKOFF.iter();
        loop {
            let (snapshot, history) = self.snapshot()?;
            let found = manifests::analyze(&snapshot, &history.manifests);
            let Some(problem) = lag(&found, &mark, guard) else {
                let view = self.resolve(snapshot, history, found)?;
                self.remember_seen(&view.manifests)?;
                return Ok(view);
            };
            let Some(wait) = waits.next() else {
                return Err(gave_up(&problem, &snapshot, &found));
            };
            self.env.clock.sleep(Duration::from_secs(*wait));
        }
    }

    fn remember_seen(&self, found: &ManifestView) -> Result<()> {
        let tips: BTreeSet<ContentId> = found.tips.iter().copied().collect();
        self.watermarks().update(|mark| {
            // Another process may have recorded something newer meanwhile.
            mark.highest_seen.retain(|id| !found.accounts_for(id));
            mark.highest_seen.extend(tips);
        })
    }

    pub fn record_written(&self, id: ContentId) -> Result<()> {
        self.watermarks().update(|mark| {
            mark.last_written = Some(id);
            mark.highest_seen = [id].into();
        })
    }

    pub fn reset_watermarks(&self) -> Result<()> {
        self.watermarks().reset()
    }

    fn resolve(
        &self,
        snapshot: Snapshot,
        history: History,
        found: ManifestView,
    ) -> Result<RepoView> {
        let listing = Arc::new(snapshot.listing.clone());
        let effective = self.effective_manifest(&snapshot, &history, &found, listing.clone())?;
        let ops = live::classify(&snapshot, &found, &effective, &history.ops);
        let catalog = ObjectCatalog::new(Sources::objects(&effective, &ops.live, listing.clone()));
        let base = RefState {
            refs: effective.refs.clone(),
            conflicts: effective.conflicts.clone(),
            head: effective.head_symref.clone(),
            policy: effective.policy.clone(),
        };
        let resolution = eval::resolve(&base, &ops.live, &RemoteObjects::new(self, &catalog))?;
        let view = RepoView {
            snapshot,
            listing,
            history,
            manifests: found,
            effective,
            ops,
            resolution,
        };
        self.report(&view);
        Ok(view)
    }

    fn effective_manifest(
        &self,
        snapshot: &Snapshot,
        history: &History,
        found: &ManifestView,
        listing: Arc<Listing>,
    ) -> Result<Manifest> {
        let tips: Vec<Tip<'_>> = found
            .tips
            .iter()
            .map(|id| Tip {
                id: *id,
                manifest: &snapshot.manifests[id],
            })
            .collect();
        match tips[..] {
            [] => corrupt("the repository has no usable manifest"),
            [only] => Ok(only.manifest.clone()),
            _ => self.merge_tips(snapshot, history, &tips, listing),
        }
    }

    fn merge_tips(
        &self,
        snapshot: &Snapshot,
        history: &History,
        tips: &[Tip<'_>],
        listing: Arc<Listing>,
    ) -> Result<Manifest> {
        let mut merged = merge_files(tips, &history.ops);
        let ids: Vec<ContentId> = tips.iter().map(|t| t.id).collect();
        let ancestors = self.common_ancestors(snapshot, history, &ids)?;
        let common: Option<Vec<&Manifest>> = ancestors.as_ref().map(|found| found.iter().collect());
        let catalog = ObjectCatalog::new(Sources::objects(&merged, &[], listing));
        let objects = RemoteObjects::new(self, &catalog);
        for warning in merge_values(&mut merged, tips, common.as_deref(), &objects)? {
            self.env.warn(warning);
        }
        Ok(merged)
    }

    /// The maximal common ancestors of `tips`, or `None` if any has been swept.
    fn common_ancestors(
        &self,
        snapshot: &Snapshot,
        history: &History,
        tips: &[ContentId],
    ) -> Result<Option<Vec<Manifest>>> {
        let mut found = Vec::new();
        for id in history.manifests.maximal_common_ancestors(tips) {
            match self.listed_manifest(&snapshot.listing, id)? {
                Some(manifest) => found.push(manifest),
                None => return Ok(None),
            }
        }
        Ok(Some(found))
    }

    fn report(&self, view: &RepoView) {
        for id in view
            .manifests
            .pending
            .difference(&view.manifests.superseded)
        {
            self.env.warn(format!(
                "manifest {} is waiting for files that have not arrived",
                id.short()
            ));
        }
        for id in &view.ops.pending {
            self.env.warn(format!(
                "push {} is waiting for files that have not arrived",
                id.short()
            ));
        }
        let listed: BTreeSet<ContentId> = view
            .effective
            .quarantined_ops
            .iter()
            .map(|q| q.op_id)
            .collect();
        for id in view.ops.quarantined.difference(&listed) {
            self.env.warn(format!(
                "push {} is blocked because it builds on a quarantined push",
                id.short()
            ));
        }
        for warning in &view.resolution.warnings {
            self.env.warn(warning);
        }
    }
}

fn gave_up(problem: &str, snapshot: &Snapshot, found: &ManifestView) -> Error {
    let waiting = found
        .pending
        .difference(&found.superseded)
        .flat_map(|id| snapshot.manifests[id].required_files());
    let files = snapshot
        .listing
        .describe_unavailable(waiting)
        .map(|text| format!(" ({text})"))
        .unwrap_or_default();
    Error::Transient(format!(
        "{problem}{files}; if the repository was deliberately rolled back, run \
         `packvcs doctor --reset-watermarks`"
    ))
}

/// Why this listing cannot be used yet.
fn lag(found: &ManifestView, mark: &Watermark, guard: Guard) -> Option<String> {
    if found.tips.is_empty() {
        return Some("the remote lists no usable manifest".into());
    }
    if guard == Guard::Compactor
        && let Some(written) = mark.last_written.filter(|id| !found.accounts_for(id))
    {
        return Some(format!(
            "manifest {} written here is missing from the listing",
            written.short()
        ));
    }
    let missing = mark
        .highest_seen
        .iter()
        .find(|id| !found.accounts_for(id))?;
    Some(format!(
        "manifest {} seen earlier is missing or incomplete in the listing",
        missing.short()
    ))
}
