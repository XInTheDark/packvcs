use std::collections::BTreeMap;

use super::*;
use crate::env::ClientId;
use crate::format::envelope::ContainerKind;
use crate::meta::policy::{DIRECT_GRACE_SECONDS, Policy};
use crate::meta::refname::{ConflictOwner, conflict_ref};
use crate::meta::{Conflict, FileRef, Tombstone, TombstoneKind};
use crate::state::ancestry::fake::{FakeGraph, oid};
use crate::state::graph::Dag;

const MAIN: &str = "refs/heads/main";

fn id(name: &str) -> ContentId {
    ContentId::of(name.as_bytes())
}

fn graph() -> FakeGraph {
    FakeGraph::new(&[("a", &["c0"]), ("b", &["c0"]), ("a2", &["a"])])
}

fn manifest(seq: u64, main: Option<&str>) -> Manifest {
    let mut m = Manifest::genesis(
        uuid::Uuid::nil(),
        ClientId::generate("t"),
        seq * 10,
        MAIN.into(),
        Policy::new(vec!["*".into()], DIRECT_GRACE_SECONDS),
    );
    m.seq = seq;
    m.refs = main
        .map(|o| (MAIN.to_string(), oid(o)))
        .into_iter()
        .collect();
    m
}

fn file(kind: ContainerKind, name: &str) -> FileRef {
    FileRef::new(kind, id(name), 1, id("footer"))
}

fn merge(base: Option<&Manifest>, left: &Manifest, right: &Manifest) -> Manifest {
    let tips = [
        Tip {
            id: id("left"),
            manifest: left,
        },
        Tip {
            id: id("right"),
            manifest: right,
        },
    ];
    let mut merged = merge_files(&tips, &Dag::default());
    let ancestors: Option<Vec<&Manifest>> = base.map(|b| vec![b]);
    merge_values(&mut merged, &tips, ancestors.as_deref(), &graph()).unwrap();
    merged
}

fn conflicts(m: &Manifest) -> BTreeMap<String, Oid> {
    m.conflicts
        .iter()
        .map(|(n, c)| (n.clone(), c.oid))
        .collect()
}

use crate::ids::Oid;

fn manifest_conflict(owner: &str, target: &str) -> (String, Oid) {
    (
        conflict_ref(MAIN, ConflictOwner::Manifest(id(owner))),
        oid(target),
    )
}

#[test]
fn a_change_on_one_side_wins() {
    let base = manifest(1, Some("c0"));
    let merged = merge(
        Some(&base),
        &manifest(2, Some("a")),
        &manifest(3, Some("c0")),
    );
    assert_eq!(merged.refs[MAIN], oid("a"));
    assert!(merged.conflicts.is_empty());
    assert_eq!(merged.seq, 3);
}

#[test]
fn forward_changes_on_both_sides_take_the_newest() {
    let base = manifest(1, Some("c0"));
    let merged = merge(
        Some(&base),
        &manifest(2, Some("a2")),
        &manifest(3, Some("a")),
    );
    assert_eq!(merged.refs[MAIN], oid("a2"));
}

#[test]
fn divergence_keeps_the_ancestor_value_and_preserves_both_sides() {
    let base = manifest(1, Some("c0"));
    let merged = merge(
        Some(&base),
        &manifest(2, Some("a")),
        &manifest(2, Some("b")),
    );
    assert_eq!(merged.refs[MAIN], oid("c0"));
    let expected = [
        manifest_conflict("left", "a"),
        manifest_conflict("right", "b"),
    ];
    assert_eq!(conflicts(&merged), expected.into_iter().collect());
}

#[test]
fn a_delete_racing_an_update_keeps_the_ref() {
    let base = manifest(1, Some("c0"));
    let merged = merge(Some(&base), &manifest(2, None), &manifest(2, Some("a")));
    assert_eq!(merged.refs[MAIN], oid("c0"));
    assert_eq!(
        conflicts(&merged),
        [manifest_conflict("right", "a")].into_iter().collect()
    );
}

#[test]
fn without_a_common_ancestor_the_highest_rank_wins() {
    let merged = merge(None, &manifest(2, Some("a")), &manifest(3, Some("b")));
    assert_eq!(merged.refs[MAIN], oid("b"));
    assert_eq!(
        conflicts(&merged),
        [manifest_conflict("left", "a")].into_iter().collect()
    );
    let contained = merge(None, &manifest(2, Some("a")), &manifest(3, Some("a2")));
    assert!(contained.conflicts.is_empty());
}

#[test]
fn a_resolved_conflict_stays_resolved() {
    let name = conflict_ref(MAIN, ConflictOwner::Op(id("op")));
    let mut left = manifest(2, Some("c0"));
    left.conflicts.insert(
        name.clone(),
        Conflict {
            target: MAIN.into(),
            oid: oid("a"),
        },
    );
    let mut right = manifest(3, Some("c0"));
    right.resolved_conflicts.insert(name.clone(), 5);
    assert!(merge(None, &left, &right).conflicts.is_empty());
}

#[test]
fn t6a_a_layer_one_side_keeps_is_removed_from_the_other_sides_tombstones() {
    let layer = file(ContainerKind::ObjectLayer, "pidx2");
    let pack = file(ContainerKind::Pack, "p2");
    let mut keeps = manifest(2, None);
    keeps.active_packs = vec![pack.clone()];
    keeps.pack_index_layers = vec![layer.clone()];
    let mut drops = manifest(2, None);
    drops.tombstones = [&layer.path, &pack.path, &"packs/other".to_string()]
        .map(|path| Tombstone {
            path: path.clone(),
            kind: TombstoneKind::File,
            tombstoned_at: 1,
        })
        .to_vec();
    let merged = merge(None, &keeps, &drops);
    assert_eq!(merged.active_packs, vec![pack]);
    assert_eq!(merged.pack_index_layers, vec![layer]);
    assert_eq!(
        merged.tombstones.len(),
        1,
        "only the unreferenced file stays doomed"
    );
}

#[test]
fn disagreeing_policies_resolve_to_the_highest_rank_with_a_warning() {
    let mut left = manifest(2, None);
    left.policy.compaction.designated_compactors = vec!["a".into()];
    let mut right = manifest(3, None);
    right.policy.compaction.designated_compactors = vec!["b".into()];
    let tips = [
        Tip {
            id: id("left"),
            manifest: &left,
        },
        Tip {
            id: id("right"),
            manifest: &right,
        },
    ];
    let mut merged = merge_files(&tips, &Dag::default());
    let warnings = merge_values(&mut merged, &tips, None, &graph()).unwrap();
    assert_eq!(merged.policy, right.policy);
    assert!(warnings[0].contains("policy"));
}
