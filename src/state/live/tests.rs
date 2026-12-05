use std::sync::Arc;

use super::*;
use crate::backend::RemoteEntry;
use crate::env::ClientId;
use crate::format::envelope::ContainerKind;
use crate::meta::policy::{DIRECT_GRACE_SECONDS, Policy};
use crate::meta::{FileRef, QuarantinedOp};
use crate::state::snapshot::Listing;

fn id(name: &str) -> ContentId {
    ContentId::of(name.as_bytes())
}

fn op(parents: &[&str], pack: Option<&str>, base: &str) -> Arc<Op> {
    Arc::new(Op {
        format_version: 1,
        repo_uuid: uuid::Uuid::nil(),
        client_id: ClientId::generate("t"),
        created_at: 0,
        nonce: uuid::Uuid::nil(),
        base_manifests: vec![id(base)],
        parent_ops: parents.iter().map(|p| id(p)).collect(),
        dag_height: 0,
        atomic_group: false,
        updates: vec![],
        conflict_resolutions: vec![],
        head_symref_update: None,
        policy_update: None,
        packs: pack
            .map(|p| vec![FileRef::new(ContainerKind::Pack, id(p), 4, id("f"))])
            .unwrap_or_default(),
        chunk_packs: vec![],
    })
}

struct Case {
    snapshot: Snapshot,
    manifests: ManifestView,
    effective: Manifest,
}

fn case(ops: &[(&str, Arc<Op>)], packs: &[&str]) -> Case {
    let effective = Manifest::genesis(
        uuid::Uuid::nil(),
        ClientId::generate("t"),
        0,
        "refs/heads/main".into(),
        Policy::new(vec!["*".into()], DIRECT_GRACE_SECONDS),
    );
    let entries = packs
        .iter()
        .map(|p| RemoteEntry {
            path: crate::meta::layout::container_path(ContainerKind::Pack, id(p)),
            size: 4,
            ..Default::default()
        })
        .collect();
    Case {
        snapshot: Snapshot {
            listing: Listing::new(entries),
            manifests: Default::default(),
            ops: ops.iter().map(|(n, o)| (id(n), o.clone())).collect(),
        },
        manifests: ManifestView {
            visible: [id("base")].into(),
            ..Default::default()
        },
        effective,
    }
}

fn run(case: &Case) -> OpView {
    let mut dag = Dag::default();
    declare_listed(&case.snapshot, &mut dag);
    classify(&case.snapshot, &case.manifests, &case.effective, &dag)
}

fn names(view: &OpView) -> Vec<ContentId> {
    view.live.iter().map(|o| o.id).collect()
}

#[test]
fn missing_files_parents_and_bases_make_ops_and_descendants_pending() {
    let scenario = case(
        &[
            ("no-pack", op(&[], Some("lost"), "base")),
            ("child", op(&["no-pack"], None, "base")),
            ("no-parent", op(&["never-seen"], None, "base")),
            ("no-base", op(&[], None, "unknown")),
            ("fine", op(&[], Some("here"), "base")),
        ],
        &["here"],
    );
    let view = run(&scenario);
    assert_eq!(names(&view), vec![id("fine")]);
    assert_eq!(view.pending.len(), 4);
}

#[test]
fn folded_ops_and_their_ancestors_are_superseded() {
    let mut scenario = case(
        &[
            ("a", op(&[], None, "base")),
            ("b", op(&["a"], None, "base")),
        ],
        &[],
    );
    scenario.effective.op_frontier = vec![id("b")];
    let view = run(&scenario);
    assert!(view.live.is_empty() && view.pending.is_empty());
    assert_eq!(view.superseded.len(), 2);
}

#[test]
fn quarantine_covers_descendants_even_after_the_op_file_is_gone() {
    let mut scenario = case(
        &[
            ("child", op(&["bad"], None, "base")),
            ("grandchild", op(&["child"], None, "base")),
            ("other", op(&[], None, "base")),
        ],
        &[],
    );
    scenario.effective.quarantined_ops = vec![QuarantinedOp {
        op_id: id("bad"),
        packs: vec![],
        chunk_packs: vec![],
        quarantined_at: 0,
    }];
    let view = run(&scenario);
    assert_eq!(names(&view), vec![id("other")]);
    assert_eq!(view.quarantined.len(), 2);
}

#[test]
fn live_ops_are_listed_after_their_parents() {
    let scenario = case(
        &[
            ("z", op(&[], None, "base")),
            ("a", op(&["z"], None, "base")),
            ("m", op(&["a"], None, "base")),
        ],
        &[],
    );
    assert_eq!(names(&run(&scenario)), vec![id("z"), id("a"), id("m")]);
}
