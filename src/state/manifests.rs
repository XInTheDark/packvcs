//! Which manifests are usable and which of those are current (SPEC §2.3).

use std::collections::BTreeSet;

use super::graph::Dag;
use super::snapshot::{Listing, Snapshot};
use crate::ids::ContentId;
use crate::meta::Manifest;

#[derive(Clone, Debug, Default)]
pub struct ManifestView {
    /// `M_vis`: every required file is present.
    pub visible: BTreeSet<ContentId>,
    /// `M_pending`: listed but not yet usable.
    pub pending: BTreeSet<ContentId>,
    /// Strict ancestors of some visible manifest.
    pub superseded: BTreeSet<ContentId>,
    /// `M_tips`, ordered by `(seq, id)`.
    pub tips: Vec<ContentId>,
}

/// Whether every file the manifest needs is present.
pub fn is_usable(manifest: &Manifest, listing: &Listing) -> bool {
    manifest.required_files().all(|f| listing.is_available(f))
}

/// Splits the snapshot's manifests into visible and pending.
pub fn visibility(snapshot: &Snapshot) -> (BTreeSet<ContentId>, BTreeSet<ContentId>) {
    snapshot
        .manifests
        .keys()
        .partition(|id| is_usable(&snapshot.manifests[*id], &snapshot.listing))
}

/// Adds the parent links declared by every listed manifest, pending ones included.
pub fn declare_listed(snapshot: &Snapshot, dag: &mut Dag) {
    for (id, manifest) in &snapshot.manifests {
        dag.insert(*id, manifest.seq, &manifest.parent_manifests);
    }
}

/// `dag` must already hold the listed manifests and the history layers of the
/// visible ones.
pub fn analyze(snapshot: &Snapshot, dag: &Dag) -> ManifestView {
    let (visible, pending) = visibility(snapshot);
    let superseded = dag.ancestors(&visible);
    let mut tips: Vec<ContentId> = visible.difference(&superseded).copied().collect();
    tips.sort_by_key(|id| (snapshot.manifests[id].seq, *id));
    ManifestView {
        visible,
        pending,
        superseded,
        tips,
    }
}

impl ManifestView {
    /// Whether `id` is current or is known to have been replaced.
    pub fn accounts_for(&self, id: &ContentId) -> bool {
        self.tips.contains(id) || self.superseded.contains(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::RemoteEntry;
    use crate::env::ClientId;
    use crate::format::envelope::ContainerKind;
    use crate::meta::FileRef;
    use crate::meta::policy::{DIRECT_GRACE_SECONDS, Policy};
    use std::sync::Arc;

    fn id(name: &str) -> ContentId {
        ContentId::of(name.as_bytes())
    }

    fn manifest(seq: u64, parents: &[&str], packs: &[&str]) -> Arc<Manifest> {
        let mut m = Manifest::genesis(
            uuid::Uuid::nil(),
            ClientId::generate("t"),
            0,
            "refs/heads/main".into(),
            Policy::new(vec!["*".into()], DIRECT_GRACE_SECONDS),
        );
        m.seq = seq;
        m.parent_manifests = parents.iter().map(|p| id(p)).collect();
        m.active_packs = packs
            .iter()
            .map(|p| FileRef::new(ContainerKind::Pack, id(p), 10, id("footer")))
            .collect();
        Arc::new(m)
    }

    fn view(manifests: &[(&str, Arc<Manifest>)], present: &[(&str, u64)]) -> ManifestView {
        let entries = present
            .iter()
            .map(|(p, size)| RemoteEntry {
                path: crate::meta::layout::container_path(ContainerKind::Pack, id(p)),
                size: *size,
                ..Default::default()
            })
            .collect();
        let snapshot = Snapshot {
            listing: Listing::new(entries),
            manifests: manifests.iter().map(|(n, m)| (id(n), m.clone())).collect(),
            ops: Default::default(),
        };
        let mut dag = Dag::default();
        declare_listed(&snapshot, &mut dag);
        analyze(&snapshot, &dag)
    }

    #[test]
    fn a_manifest_with_a_missing_or_short_pack_is_pending_and_supersedes_nothing() {
        let chain = [
            ("m1", manifest(1, &[], &["p"])),
            ("m2", manifest(2, &["m1"], &["q"])),
        ];
        let lagging = view(&chain, &[("p", 10), ("q", 9)]);
        assert_eq!(lagging.tips, vec![id("m1")]);
        assert!(lagging.pending.contains(&id("m2")));
        let complete = view(&chain, &[("p", 10), ("q", 10)]);
        assert_eq!(complete.tips, vec![id("m2")]);
        assert!(complete.accounts_for(&id("m1")));
    }

    #[test]
    fn a_pending_manifest_still_links_older_ancestry() {
        let chain = [
            ("m1", manifest(1, &[], &[])),
            ("m2", manifest(2, &["m1"], &["gone"])),
            ("m3", manifest(3, &["m2"], &[])),
        ];
        let result = view(&chain, &[]);
        assert_eq!(result.tips, vec![id("m3")]);
    }

    #[test]
    fn forked_manifests_are_both_tips_ordered_by_sequence() {
        let fork = [
            ("root", manifest(1, &[], &[])),
            ("b", manifest(3, &["root"], &[])),
            ("a", manifest(2, &["root"], &[])),
        ];
        assert_eq!(view(&fork, &[]).tips, vec![id("a"), id("b")]);
    }
}
