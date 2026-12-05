//! The universal invariants (SPEC §5.2.3), judged from outside the engine: a
//! separate repository collects every commit anyone made.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use crate::ids::{ContentId, Oid};
use crate::meta::layout::{FileClass, classify};
use crate::meta::refname::{ConflictOwner, conflict_ref};
use crate::meta::{Op, UpdateKind};
use crate::repo::{Guard, RepoView};
use crate::state::eval::{LiveOp, RefState};
use crate::testing::harness::{Client, Scratch, World};

/// A value some push deliberately removed from a ref.
struct Discard {
    op: ContentId,
    /// The part of a conflict ref name that identifies the ref.
    slot: String,
    value: Oid,
}

fn slot_of(conflict: &str) -> &str {
    conflict.rsplit_once('/').map_or(conflict, |(slot, _)| slot)
}

fn slot(target: &str) -> String {
    let owner = ConflictOwner::Manifest(ContentId::of(b""));
    slot_of(&conflict_ref(target, owner)).to_string()
}

pub(super) struct Ledger {
    /// Holds the objects of every client.
    all: Scratch,
    /// Commits that visible pushes published and nobody discarded.
    protected: BTreeSet<Oid>,
    seen: BTreeSet<ContentId>,
    /// Refs of the last manifest the only compactor wrote.
    finalized: BTreeMap<String, Oid>,
    /// Explicit rewrites since then: the ref and the value discarded.
    rewritten: Vec<(String, Oid)>,
    discards: Vec<Discard>,
    parents: BTreeMap<ContentId, Vec<ContentId>>,
}

impl Ledger {
    pub fn new(all: Scratch) -> Self {
        Ledger {
            all,
            protected: BTreeSet::new(),
            seen: BTreeSet::new(),
            finalized: BTreeMap::new(),
            rewritten: Vec::new(),
            discards: Vec::new(),
            parents: BTreeMap::new(),
        }
    }

    pub fn collect(&self, name: &str, client: &Client) {
        let source = client.work.root.display().to_string();
        let spec = format!("+refs/*:refs/clients/{name}/*");
        self.all
            .git(&["fetch", "--quiet", "--no-tags", &source, &spec]);
    }

    fn peeled(&self, oid: Oid) -> Option<Oid> {
        let output = self.all.output(&[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{oid}^{{commit}}"),
        ]);
        output
            .status
            .success()
            .then(|| String::from_utf8_lossy(&output.stdout).trim().parse().ok())
            .flatten()
    }

    fn reachable(&self, tips: impl IntoIterator<Item = Oid>) -> BTreeSet<Oid> {
        let tips: Vec<String> = tips
            .into_iter()
            .filter_map(|t| self.peeled(t))
            .map(|t| t.to_string())
            .collect();
        if tips.is_empty() {
            return BTreeSet::new();
        }
        let mut args = vec!["rev-list"];
        args.extend(tips.iter().map(String::as_str));
        let listed = self.all.git(&args);
        listed.lines().map(|l| l.parse().expect("commit")).collect()
    }

    fn discard(&mut self, op: ContentId, slot: String, value: Oid) {
        for commit in self.reachable([value]) {
            self.protected.remove(&commit);
        }
        self.discards.push(Discard { op, slot, value });
    }

    fn descends(&self, op: ContentId, ancestor: ContentId) -> bool {
        let mut waiting = vec![op];
        let mut visited = BTreeSet::new();
        while let Some(id) = waiting.pop() {
            if id == ancestor {
                return true;
            }
            if visited.insert(id) {
                waiting.extend(self.parents.get(&id).into_iter().flatten());
            }
        }
        false
    }

    /// Whether a push that did not know of it only repeats what another push
    /// removed from the same ref. One that surfaces late is as good as made
    /// before the removal.
    fn overtaken(&self, op: ContentId, slot: &str, value: Oid) -> bool {
        let Some(commit) = self.peeled(value) else {
            return false;
        };
        self.discards.iter().any(|d| {
            d.slot == slot
                && !self.descends(op, d.op)
                && self.reachable([d.value]).contains(&commit)
        })
    }

    fn learn(&mut self, live: &LiveOp) {
        self.parents.insert(live.id, live.op.parent_ops.clone());
        for update in &live.op.updates {
            let discards = matches!(
                update.kind,
                UpdateKind::Force | UpdateKind::Delete | UpdateKind::Cas
            );
            if let (true, Some(old)) = (discards, update.old_oid) {
                self.discard(live.id, slot(&update.name), old);
                self.rewritten.push((update.name.clone(), old));
            }
        }
        for resolution in &live.op.conflict_resolutions {
            self.discard(
                live.id,
                slot_of(&resolution.name).to_string(),
                resolution.oid,
            );
        }
        for update in &live.op.updates {
            if let Some(new) = update.new_oid
                && !self.overtaken(live.id, &slot(&update.name), new)
            {
                self.protected.extend(self.peeled(new));
            }
        }
    }

    /// Records every push that has become complete on the drive: all its files
    /// and, transitively, its parents. Read from the drive itself, so nothing
    /// the engine compacts or hides can escape notice.
    pub fn observe(&mut self, world: &World) {
        let objects = world.drive.visible();
        let sized = |path: &str, size: u64| {
            objects
                .iter()
                .any(|o| o.path == path && o.data.len() as u64 == size)
        };
        let mut waiting: Vec<LiveOp> = objects
            .iter()
            .filter_map(|o| match classify(&o.path) {
                Some(FileClass::Op { id }) if ContentId::of(&o.data) == id => {
                    Some((id, Op::decode(&o.data).expect("a stored op")))
                }
                _ => None,
            })
            .filter(|(id, _)| !self.seen.contains(id))
            .filter(|(_, op)| op.files().all(|f| sized(&f.path, f.file_size)))
            .map(|(id, op)| LiveOp {
                id,
                op: Arc::new(op),
            })
            .collect();
        loop {
            let next = waiting
                .iter()
                .position(|o| o.op.parent_ops.iter().all(|p| self.seen.contains(p)));
            let Some(at) = next else {
                return;
            };
            let op = waiting.swap_remove(at);
            if self.seen.insert(op.id) {
                self.learn(&op);
            }
        }
    }

    /// Invariant 1: published work stays reachable. Invariant 2: a single
    /// compactor's refs never move backwards unless someone asked for it.
    pub fn check(&mut self, view: &RepoView, trace: &str) {
        let state = view.state();
        let tips = state
            .refs
            .values()
            .copied()
            .chain(state.conflicts.values().map(|c| c.oid));
        for tip in tips.clone() {
            assert!(
                self.peeled(tip).is_some(),
                "a ref names an unknown object {tip}\n{trace}"
            );
        }
        let reachable = self.reachable(tips);
        let lost: Vec<&Oid> = self.protected.difference(&reachable).collect();
        assert!(
            lost.is_empty(),
            "published commits were lost: {lost:?}\n{state:#?}\n{trace}"
        );
        self.check_finality(state, trace);
    }

    fn check_finality(&self, state: &RefState, trace: &str) {
        for (name, value) in &self.finalized {
            let kept = state.refs.get(name).is_some_and(|now| {
                self.reachable([*now])
                    .contains(&self.peeled(*value).unwrap_or(*value))
            });
            let explained = self.rewritten.iter().any(|(r, old)| {
                r == name
                    && self
                        .reachable([*old])
                        .contains(&self.peeled(*value).unwrap_or(*value))
            });
            let unchanged = state.refs.get(name) == Some(value);
            assert!(
                unchanged || kept || explained,
                "{name} regressed from {value} to {:?}\n{trace}",
                state.refs.get(name)
            );
        }
    }

    /// Records what the single compactor just made final.
    pub fn finalize(&mut self, compactor: &Client) {
        let view = compactor.open().and_then(|r| r.view(Guard::Reader));
        let view = view.expect("view after compaction");
        self.finalized = view.effective.refs.clone();
        self.rewritten.clear();
        // Ops still on top may already rewrite what the manifest holds.
        for op in &view.ops.live {
            for update in &op.op.updates {
                if let (false, Some(old)) = (update.kind == UpdateKind::FastForward, update.old_oid)
                {
                    self.rewritten.push((update.name.clone(), old));
                }
            }
        }
    }
}
