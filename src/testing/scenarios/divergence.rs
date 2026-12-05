//! T5: three-way divergence, merges that resolve conflicts, and late arrivals.

use std::collections::BTreeSet;

use super::support::*;
use crate::ids::{ContentId, Oid};
use crate::meta::layout::{FileClass, classify};
use crate::meta::refname::{ConflictOwner, conflict_ref};
use crate::push::PushOptions;
use crate::testing::fuse::FakeMount;
use crate::testing::harness::{Client, World};
use crate::testing::oracle::{assert_clone_oracle, assert_healthy};

struct Fork {
    direct: Client,
    base: Oid,
}

/// A repository whose `main` is compacted at a base commit.
fn compacted_base(world: &World) -> Fork {
    let direct = world.direct("direct");
    world.init(&direct, mixed());
    let base = direct.work.commit_file("base", b"0\n", "c0");
    direct.publish(&[PUSH_MAIN]);
    direct.compact().expect("compact");
    Fork { direct, base }
}

/// A mounted client that has seen the base and nothing later.
fn straggler(world: &World, name: &str, base: Oid) -> (Client, FakeMount) {
    let (client, mount) = stale_mount(world, name);
    client.fetch().expect("fetch");
    branch_at(&client, "main", base);
    (client, mount)
}

fn op_id(mount: &FakeMount) -> ContentId {
    mount
        .pending()
        .iter()
        .find_map(|p| match classify(p) {
            Some(FileClass::Op { id }) => Some(id),
            _ => None,
        })
        .expect("a queued op")
}

const ORDERS: [[usize; 3]; 6] = [
    [0, 1, 2],
    [0, 2, 1],
    [1, 0, 2],
    [1, 2, 0],
    [2, 0, 1],
    [2, 1, 0],
];

fn chain_in_order(world: World, order: [usize; 3], compact_between: bool) {
    let fork = compacted_base(&world);
    let author = world.direct("author");
    author.fetch().expect("fetch");
    branch_at(&author, "main", fork.base);
    let chain: Vec<Oid> = (1..=3)
        .map(|n| {
            author
                .work
                .commit_file("f", format!("{n}\n").as_bytes(), "step")
        })
        .collect();
    let mounts: Vec<FakeMount> = chain
        .iter()
        .enumerate()
        .map(|(n, tip)| {
            let (client, mount) = straggler(&world, &format!("m{n}"), fork.base);
            copy_history(&client, &author, "main");
            client.publish(&[&format!("{tip}:{MAIN}")]);
            mount
        })
        .collect();
    mounts[order[0]].flush();
    if compact_between {
        fork.direct.compact().expect("compact between arrivals");
    }
    mounts[order[1]].flush();
    mounts[order[2]].flush();
    let found = state(&fork.direct);
    let context = format!("order {order:?}, compaction between: {compact_between}");
    assert_eq!(found.refs[MAIN], chain[2], "{context}");
    assert!(
        found.conflicts.is_empty(),
        "{context}: {:?}",
        found.conflicts
    );
    fork.direct.compact().expect("compact");
    let after = assert_healthy(&world);
    assert_eq!(after.refs[MAIN], chain[2], "{context}");
    assert!(after.conflicts.is_empty(), "{context}");
}

pub fn t5a_any_arrival_order(new_world: fn() -> World) {
    for order in ORDERS {
        for compact_between in [false, true] {
            chain_in_order(new_world(), order, compact_between);
        }
    }
}

/// Two siblings of the base, pushed concurrently.
fn diverge(world: &World, fork: &Fork) -> (Oid, Oid, ContentId) {
    let (one, first) = straggler(world, "one", fork.base);
    let (two, second) = straggler(world, "two", fork.base);
    let left = one.work.commit_file("left", b"l\n", "left");
    let right = two.work.commit_file("right", b"r\n", "right");
    one.publish(&[PUSH_MAIN]);
    two.publish(&[PUSH_MAIN]);
    let owner = op_id(&first);
    first.flush();
    second.flush();
    (left, right, owner)
}

pub fn t5b_merge_resolves_before_compaction(world: World) {
    let fork = compacted_base(&world);
    let (left, right, _) = diverge(&world, &fork);
    let found = state(&fork.direct);
    assert_eq!(found.refs[MAIN], fork.base);
    assert_eq!(conflicts_on(&found, MAIN), BTreeSet::from([left, right]));
    let merger = world.direct("merger");
    merger.fetch().expect("fetch");
    branch_at(&merger, "main", left);
    merger
        .work
        .git(&["merge", "--quiet", "--no-edit", &right.to_string()]);
    let merged = merger.work.commit("record the merge");
    let mut specs: Vec<String> = found.conflicts.keys().map(|n| format!(":{n}")).collect();
    specs.push(PUSH_MAIN.to_string());
    let specs: Vec<&str> = specs.iter().map(String::as_str).collect();
    let atomic = PushOptions {
        atomic: true,
        ..PushOptions::default()
    };
    let report = merger.push_with(&specs, &atomic).expect("push the merge");
    assert!(report.all_accepted(), "{:?}", report.results);
    let resolved = state(&fork.direct);
    assert_eq!(resolved.refs[MAIN], merged);
    assert!(resolved.conflicts.is_empty(), "{:?}", resolved.conflicts);
    assert_healthy(&world);
    fork.direct.compact().expect("compact");
    assert!(assert_healthy(&world).conflicts.is_empty());
}

/// A mounted push of `tip` whose op id satisfies `accept`.
fn push_with_id(
    client: &Client,
    mount: &FakeMount,
    tip: Oid,
    accept: impl Fn(ContentId) -> bool,
) -> ContentId {
    for _ in 0..200 {
        client.publish(&[&format!("{tip}:{MAIN}")]);
        let id = op_id(mount);
        if accept(id) {
            return id;
        }
        mount.drop_queued();
    }
    panic!("no suitable op id in 200 attempts");
}

fn late_duplicate(world: World, compact_first: bool) {
    let fork = compacted_base(&world);
    let (one, first) = straggler(&world, "one", fork.base);
    let (two, second) = straggler(&world, "two", fork.base);
    let (late, third) = straggler(&world, "late", fork.base);
    let left = one.work.commit_file("left", b"l\n", "left");
    let right = two.work.commit_file("right", b"r\n", "right");
    copy_history(&late, &one, "main");
    let owner = push_with_id(&one, &first, left, |id| id.0[0] >= 0x80);
    two.publish(&[PUSH_MAIN]);
    push_with_id(&late, &third, left, |id| id < owner);
    first.flush();
    second.flush();
    let name = conflict_ref(MAIN, ConflictOwner::Op(owner));
    assert_eq!(state(&fork.direct).conflicts[&name].oid, left);
    if compact_first {
        fork.direct.compact().expect("compact");
    }
    third.flush();
    let after = state(&fork.direct);
    assert_eq!(after.conflicts[&name].oid, left, "the name changed");
    assert_eq!(conflicts_on(&after, MAIN), BTreeSet::from([left, right]));
    // Once the base is compacted the late push finds exactly the value it
    // expected, and applies; before that it is one more divergent leaf.
    let expected = if compact_first { left } else { fork.base };
    assert_eq!(after.refs[MAIN], expected);
    fork.direct.compact().expect("compact");
    // A client with history and a fresh one must see exactly the same refs.
    fork.direct.fetch().expect("fetch");
    assert_eq!(assert_clone_oracle(&world), state(&fork.direct));
}

pub fn t5c_conflict_names_never_change(new_world: fn() -> World) {
    late_duplicate(new_world(), false);
    late_duplicate(new_world(), true);
}
