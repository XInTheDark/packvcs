//! State-machine scenarios, including the fault-matrix cases decided purely here.

use std::collections::BTreeMap;
use std::sync::Arc;

use proptest::prelude::*;

use super::*;
use crate::env::ClientId;
use crate::meta::policy::DIRECT_GRACE_SECONDS;
use crate::meta::refname::{ConflictOwner, conflict_ref};
use crate::meta::{ConflictResolution, HeadUpdate, PolicyUpdate, RefUpdate, UpdateKind};
use crate::state::ancestry::Ancestry;
use crate::state::ancestry::fake::{FakeGraph, oid};

const MAIN: &str = "refs/heads/main";
const DEV: &str = "refs/heads/dev";

/// `a`, `b` and `m` diverge from `c0`; `m` merges `a` and `b`; `c1 < c2 < c3`.
fn graph() -> FakeGraph {
    FakeGraph::new(&[
        ("a", &["c0"]),
        ("b", &["c0"]),
        ("y", &["c0"]),
        ("m", &["a", "b"]),
        ("a2", &["a"]),
        ("c1", &["c0"]),
        ("c2", &["c1"]),
        ("c3", &["c2"]),
    ])
}

fn state(refs: &[(&str, &str)]) -> RefState {
    RefState {
        refs: refs.iter().map(|(r, o)| (r.to_string(), oid(o))).collect(),
        conflicts: BTreeMap::new(),
        head: MAIN.to_string(),
        policy: Policy::new(vec!["host-1".into()], DIRECT_GRACE_SECONDS),
    }
}

fn id(name: &str) -> ContentId {
    ContentId::of(name.as_bytes())
}

#[derive(Clone)]
struct Builder {
    name: String,
    op: Op,
}

fn op(name: &str, parents: &[&str]) -> Builder {
    Builder {
        name: name.into(),
        op: Op {
            format_version: 1,
            repo_uuid: uuid::Uuid::nil(),
            client_id: ClientId::generate("t"),
            created_at: 0,
            nonce: uuid::Uuid::nil(),
            base_manifests: vec![],
            parent_ops: parents.iter().map(|p| id(p)).collect(),
            dag_height: 0,
            atomic_group: false,
            updates: vec![],
            conflict_resolutions: vec![],
            head_symref_update: None,
            policy_update: None,
            packs: vec![],
            chunk_packs: vec![],
        },
    }
}

impl Builder {
    fn update(
        mut self,
        name: &str,
        old: Option<&str>,
        new: Option<&str>,
        kind: UpdateKind,
    ) -> Self {
        self.op.updates.push(RefUpdate {
            name: name.into(),
            old_oid: old.map(oid),
            new_oid: new.map(oid),
            kind,
            lease_oid: (kind == UpdateKind::Cas).then(|| old.map(oid)).flatten(),
        });
        self
    }

    fn forward(self, old: &str, new: &str) -> Self {
        self.update(MAIN, Some(old), Some(new), UpdateKind::FastForward)
    }

    fn resolves(mut self, owner: &str, target: &str) -> Self {
        self.op.conflict_resolutions.push(ConflictResolution {
            name: main_conflict(owner),
            oid: oid(target),
        });
        self
    }

    fn atomic(mut self) -> Self {
        self.op.atomic_group = true;
        self
    }

    fn build(self) -> LiveOp {
        LiveOp {
            id: id(&self.name),
            op: Arc::new(self.op),
        }
    }
}

fn main_conflict(owner: &str) -> String {
    conflict_ref(MAIN, ConflictOwner::Op(id(owner)))
}

fn run(base: &RefState, ops: &[Builder]) -> Resolution {
    let live: Vec<LiveOp> = ops.iter().cloned().map(Builder::build).collect();
    resolve(base, &live, &graph()).unwrap()
}

fn main_of(result: &Resolution) -> Option<Oid> {
    result.state.refs.get(MAIN).copied()
}

fn conflicts(result: &Resolution) -> Vec<(String, Oid)> {
    result
        .state
        .conflicts
        .iter()
        .map(|(n, c)| (n.clone(), c.oid))
        .collect()
}

fn expected(entries: &[(&str, &str)]) -> Vec<(String, Oid)> {
    let mut list: Vec<_> = entries
        .iter()
        .map(|(owner, target)| (main_conflict(owner), oid(target)))
        .collect();
    list.sort();
    list
}

#[test]
fn a_causal_chain_fast_forwards() {
    let result = run(
        &state(&[(MAIN, "c0")]),
        &[
            op("o1", &[]).forward("c0", "c1"),
            op("o2", &["o1"]).forward("c1", "c2"),
        ],
    );
    assert_eq!(main_of(&result), Some(oid("c2")));
    assert!(conflicts(&result).is_empty());
}

#[test]
fn t5a_three_concurrent_forwards_resolve_to_the_newest_in_any_order() {
    let ops = [
        op("o1", &[]).forward("c0", "c1"),
        op("o2", &[]).forward("c0", "c2"),
        op("o3", &[]).forward("c0", "c3"),
    ];
    for order in [
        [0, 1, 2],
        [0, 2, 1],
        [1, 0, 2],
        [1, 2, 0],
        [2, 0, 1],
        [2, 1, 0],
    ] {
        let shuffled: Vec<Builder> = order.iter().map(|&i| ops[i].clone()).collect();
        let result = run(&state(&[(MAIN, "c0")]), &shuffled);
        assert_eq!(main_of(&result), Some(oid("c3")), "{order:?}");
        assert!(conflicts(&result).is_empty(), "{order:?}");
    }
}

#[test]
fn t5a_stale_forwards_after_compaction_are_promoted_or_subsumed() {
    let ahead = run(
        &state(&[(MAIN, "c1")]),
        &[op("o3", &[]).forward("c0", "c3")],
    );
    assert_eq!(main_of(&ahead), Some(oid("c3")));
    let behind = run(
        &state(&[(MAIN, "c3")]),
        &[op("o1", &[]).forward("c0", "c1")],
    );
    assert_eq!(main_of(&behind), Some(oid("c3")));
    assert!(conflicts(&ahead).is_empty() && conflicts(&behind).is_empty());
}

fn diverged() -> [Builder; 2] {
    [
        op("o1", &[]).forward("c0", "a"),
        op("o2", &[]).forward("c0", "b"),
    ]
}

#[test]
fn divergent_pushes_keep_the_base_and_preserve_both() {
    let result = run(&state(&[(MAIN, "c0")]), &diverged());
    assert_eq!(main_of(&result), Some(oid("c0")));
    assert_eq!(conflicts(&result), expected(&[("o1", "a"), ("o2", "b")]));
}

#[test]
fn issue_a1_a_push_on_top_of_a_conflict_does_not_discard_it() {
    let [o1, o2] = diverged();
    let later = op("o3", &["o1", "o2"]).forward("c0", "y");
    let result = run(&state(&[(MAIN, "c0")]), &[o1, o2, later]);
    assert_eq!(main_of(&result), Some(oid("y")));
    assert_eq!(conflicts(&result), expected(&[("o1", "a"), ("o2", "b")]));
}

#[test]
fn t5b_an_uncompacted_merge_resolves_both_conflicts() {
    let [o1, o2] = diverged();
    let merge = op("om", &["o1", "o2"])
        .forward("c0", "m")
        .resolves("o1", "a")
        .resolves("o2", "b")
        .atomic();
    let result = run(&state(&[(MAIN, "c0")]), &[o1, o2, merge]);
    assert_eq!(main_of(&result), Some(oid("m")));
    assert!(conflicts(&result).is_empty());
}

#[test]
fn t5b_a_merge_resolves_conflicts_already_compacted() {
    let compacted = run(&state(&[(MAIN, "c0")]), &diverged()).state;
    let merge = op("om", &[])
        .forward("c0", "m")
        .resolves("o1", "a")
        .resolves("o2", "b")
        .atomic();
    let result = run(&compacted, &[merge]);
    assert_eq!(main_of(&result), Some(oid("m")));
    assert!(conflicts(&result).is_empty());
}

#[test]
fn t5c_a_late_duplicate_never_renames_an_existing_conflict() {
    let before = run(&state(&[(MAIN, "c0")]), &diverged());
    let [o1, o2] = diverged();
    let duplicate = op("dup", &[]).forward("c0", "a");
    let after = run(&state(&[(MAIN, "c0")]), &[duplicate.clone(), o1, o2]);
    for entry in conflicts(&before) {
        assert!(conflicts(&after).contains(&entry));
    }
    let compacted = run(&before.state, &[duplicate]);
    assert_eq!(
        conflicts(&compacted),
        conflicts(&before),
        "an already preserved value"
    );
}

#[test]
fn a_stale_divergent_push_over_a_compacted_ref_is_diverted() {
    for kind in [UpdateKind::FastForward, UpdateKind::Force, UpdateKind::Cas] {
        let late = op("late", &[]).update(MAIN, Some("c0"), Some("a"), kind);
        let result = run(&state(&[(MAIN, "b")]), &[late]);
        assert_eq!(main_of(&result), Some(oid("b")), "{kind:?}");
        assert_eq!(conflicts(&result), expected(&[("late", "a")]), "{kind:?}");
    }
}

#[test]
fn updates_that_are_already_true_leave_no_trace() {
    let force = op("f", &[]).update(MAIN, Some("c0"), Some("a"), UpdateKind::Force);
    let delete = op("d", &[]).update(DEV, Some("c0"), None, UpdateKind::Delete);
    let result = run(&state(&[(MAIN, "a")]), &[force, delete]);
    assert_eq!(main_of(&result), Some(oid("a")));
    assert!(conflicts(&result).is_empty() && result.warnings.is_empty());
}

#[test]
fn a_stale_delete_is_refused_with_a_warning() {
    let delete = op("d", &[]).update(MAIN, Some("c0"), None, UpdateKind::Delete);
    let result = run(&state(&[(MAIN, "a")]), &[delete]);
    assert_eq!(main_of(&result), Some(oid("a")));
    assert!(result.warnings[0].contains("delete of refs/heads/main"));
}

#[test]
fn a_delete_racing_a_forward_keeps_the_ref_and_preserves_the_work() {
    let delete = op("d", &[]).update(MAIN, Some("c0"), None, UpdateKind::Delete);
    let result = run(
        &state(&[(MAIN, "c0")]),
        &[delete, op("o1", &[]).forward("c0", "a")],
    );
    assert_eq!(main_of(&result), Some(oid("c0")));
    assert_eq!(conflicts(&result), expected(&[("o1", "a")]));
}

#[test]
fn a_superseded_diverted_value_is_kept_only_if_not_contained() {
    let base = state(&[(MAIN, "b")]);
    let chain = [
        op("o1", &[]).forward("c0", "a"),
        op("o2", &["o1"]).forward("a", "a2"),
    ];
    assert_eq!(conflicts(&run(&base, &chain)), expected(&[("o2", "a2")]));
    let rewrite = [
        op("o1", &[]).forward("c0", "a"),
        op("o2", &["o1"]).update(MAIN, Some("c0"), Some("y"), UpdateKind::Force),
    ];
    assert_eq!(
        conflicts(&run(&base, &rewrite)),
        expected(&[("o1", "a"), ("o2", "y")])
    );
}

#[test]
fn an_atomic_op_with_one_stale_ref_changes_nothing() {
    let both = op("o", &[])
        .forward("c0", "a")
        .update(DEV, None, Some("c1"), UpdateKind::Create)
        .atomic();
    let result = run(&state(&[(MAIN, "b")]), &[both]);
    assert_eq!(main_of(&result), Some(oid("b")));
    assert!(!result.state.refs.contains_key(DEV));
    assert_eq!(conflicts(&result).len(), 2, "both values are preserved");
}

#[test]
fn t9b_colliding_atomic_ops_are_rejected_together() {
    let mut base = state(&[(MAIN, "c0")]);
    let old = main_conflict("old");
    base.conflicts.insert(
        old.clone(),
        Conflict {
            target: MAIN.into(),
            oid: oid("c1"),
        },
    );
    let first = op("o1", &[])
        .forward("c0", "a")
        .resolves("old", "c1")
        .atomic();
    let second = op("o2", &[])
        .forward("c0", "b")
        .update(DEV, None, Some("y"), UpdateKind::Create)
        .atomic();
    for ops in [[first.clone(), second.clone()], [second, first]] {
        let result = run(&base, &ops);
        assert_eq!(main_of(&result), Some(oid("c0")));
        assert!(!result.state.refs.contains_key(DEV));
        assert!(
            result.state.conflicts.contains_key(&old),
            "resolution rejected"
        );
        assert_eq!(result.rejected.len(), 2);
        assert_eq!(result.state.conflicts.len(), 4);
    }
}

#[test]
fn concurrent_head_changes_keep_the_base() {
    let head = |name: &str, target: &str| {
        let mut builder = op(name, &[]);
        builder.op.head_symref_update = Some(HeadUpdate {
            old_target: MAIN.into(),
            new_target: target.into(),
        });
        builder
    };
    let one = run(&state(&[]), &[head("h1", DEV)]);
    assert_eq!(one.state.head, DEV);
    let two = run(&state(&[]), &[head("h1", DEV), head("h2", "refs/heads/x")]);
    assert_eq!(two.state.head, MAIN);
    assert!(two.warnings.iter().any(|w| w.contains("concurrent")));
}

#[test]
fn a_policy_update_applies_only_on_its_lease() {
    let base = state(&[]);
    let mut next = base.policy.clone();
    next.compaction.designated_compactors = vec!["host-2".into()];
    let update = |name: &str, lease: ContentId| {
        let mut builder = op(name, &[]);
        builder.op.policy_update = Some(PolicyUpdate {
            old_policy_hash: lease,
            policy: next.clone(),
        });
        builder
    };
    let good = run(&base, &[update("p", base.policy.hash().unwrap())]);
    assert_eq!(good.state.policy, next);
    let stale = run(&base, &[update("p", id("other"))]);
    assert_eq!(stale.state.policy, base.policy);
}

/// A random causal history over a few commits.
fn arbitrary_history() -> impl Strategy<Value = Vec<(u8, u8, u8, Vec<bool>)>> {
    proptest::collection::vec(
        (
            0u8..6,
            0u8..7,
            0u8..4,
            proptest::collection::vec(any::<bool>(), 6),
        ),
        1..6,
    )
}

fn materialize(history: &[(u8, u8, u8, Vec<bool>)]) -> Vec<Builder> {
    let commits = ["c0", "c1", "c2", "a", "b", "m"];
    let kinds = [
        UpdateKind::FastForward,
        UpdateKind::Force,
        UpdateKind::Cas,
        UpdateKind::Delete,
    ];
    let mut ops = Vec::new();
    for (index, (old, new, kind, sees)) in history.iter().enumerate() {
        let parents: Vec<String> = (0..index)
            .filter(|p| sees[*p])
            .map(|p| format!("o{p}"))
            .collect();
        let parents: Vec<&str> = parents.iter().map(String::as_str).collect();
        let kind = kinds[*kind as usize];
        let new = commits
            .get(*new as usize)
            .copied()
            .filter(|_| kind != UpdateKind::Delete);
        let builder = op(&format!("o{index}"), &parents).update(
            MAIN,
            Some(commits[*old as usize]),
            new,
            kind,
        );
        ops.push(if index % 2 == 0 {
            builder.atomic()
        } else {
            builder
        });
    }
    ops
}

/// Lists ops after their parents, preferring later ones first.
fn reordered(ops: &[Builder]) -> Vec<Builder> {
    let mut placed: Vec<Builder> = Vec::new();
    let mut waiting: Vec<Builder> = ops.to_vec();
    while !waiting.is_empty() {
        let at = waiting
            .iter()
            .rposition(|o| {
                o.op.parent_ops
                    .iter()
                    .all(|p| placed.iter().any(|q| id(&q.name) == *p))
            })
            .unwrap();
        placed.push(waiting.remove(at));
    }
    placed
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(400))]

    /// The result depends on the causal history, not on listing order.
    #[test]
    fn resolution_is_independent_of_listing_order(history in arbitrary_history()) {
        let ops = materialize(&history);
        let base = state(&[(MAIN, "c0")]);
        let first = run(&base, &ops);
        let second = run(&base, &reordered(&ops));
        prop_assert_eq!(first.state, second.state);
        prop_assert_eq!(first.rejected, second.rejected);
    }

    /// Without explicit resolutions, a conflict once visible is never lost.
    #[test]
    fn conflicts_only_accumulate_as_ops_arrive(history in arbitrary_history()) {
        let ops: Vec<Builder> = materialize(&history)
            .into_iter()
            .map(|mut b| { b.op.atomic_group = false; b })
            .collect();
        let base = state(&[(MAIN, "c0")]);
        for end in 1..ops.len() {
            let earlier = run(&base, &ops[..end]);
            // A pusher that saw everything so far.
            let names: Vec<String> = ops[..end].iter().map(|o| o.name.clone()).collect();
            let names: Vec<&str> = names.iter().map(String::as_str).collect();
            let mut extended = ops[..end].to_vec();
            extended.push(op("next", &names).forward("c0", "y"));
            let later = run(&base, &extended);
            let commits = graph();
            for (name, conflict) in &earlier.state.conflicts {
                let still_reachable = later
                    .state
                    .refs
                    .values()
                    .chain(later.state.conflicts.values().map(|c| &c.oid))
                    .any(|tip| commits.is_ancestor(conflict.oid, *tip).unwrap());
                prop_assert!(still_reachable, "lost {}", name);
            }
        }
    }
}
