//! T10 and issue A1: history survives repacking and deletion of old files.

use std::collections::BTreeSet;

use super::support::*;
use crate::compact::{Options, Task};
use crate::ids::Oid;
use crate::repo::{Guard, InitOptions};
use crate::testing::clock::DAY;
use crate::testing::harness::{Client, World};
use crate::testing::oracle::assert_healthy;

/// A stored file's name and contents.
type Saved = (String, Vec<u8>);

fn save_one_new(world: &World, dir: &str, known: &BTreeSet<String>) -> Saved {
    let new = under(world, dir)
        .difference(known)
        .next()
        .expect("a new file")
        .clone();
    let bytes = world.drive.read(&new).expect("stored").to_vec();
    (new, bytes)
}

/// Fifty pushes folded by five compactions. Keeps an early op and manifest to
/// bring back later, and returns the final tip.
fn fifty_pushes(world: &World, direct: &Client) -> (Vec<Saved>, Oid) {
    let mut saved = Vec::new();
    let mut tip = None;
    for round in 0..5 {
        for step in 0..10 {
            let known = under(world, "ops");
            let content = format!("{round}.{step}\n");
            tip = Some(direct.work.commit_file("f", content.as_bytes(), "x"));
            direct.publish(&[PUSH_MAIN]);
            if (round, step) == (0, 9) {
                saved.push(save_one_new(world, "ops", &known));
            }
        }
        let known = under(world, "manifests");
        let options = Options {
            full: round % 2 == 1,
            ..Options::default()
        };
        direct.maintain(Task::Compact, &options).expect("compact");
        if round == 1 {
            saved.push(save_one_new(world, "manifests", &known));
        }
    }
    (saved, tip.expect("a tip"))
}

/// Superseded ops and manifests that reappear after deletion change nothing.
pub fn t10_resurrected_files(world: World) {
    let direct = world.direct("direct");
    world.init(&direct, InitOptions::default());
    let (saved, tip) = fifty_pushes(&world, &direct);
    for _ in 0..2 {
        world.clock.advance(40 * DAY);
        direct.gc().expect("gc");
    }
    let left = stored(&world);
    assert!(
        saved.iter().all(|(path, _)| !left.contains(path)),
        "old files remain"
    );
    for (path, bytes) in &saved {
        world.drive.write(path, bytes.clone(), 0);
    }
    let fresh = world.direct("fresh");
    let view = fresh
        .open()
        .and_then(|r| r.view(Guard::Reader))
        .expect("view");
    assert!(view.ops.live.is_empty(), "a folded op came back to life");
    assert_eq!(
        view.manifests.tips.len(),
        1,
        "an old manifest became current"
    );
    assert_eq!(view.state().refs[MAIN], tip);
    direct.compact().expect("compact");
    assert_eq!(assert_healthy(&world).refs[MAIN], tip);
}

/// Old manifests and folded ops stay listed for their grace period. A reader
/// new to the repository does not pay for them.
pub fn t10b_superseded_metadata_is_not_downloaded(world: World) {
    let direct = world.direct("direct");
    world.init(&direct, InitOptions::default());
    for n in 0..4 {
        direct
            .work
            .commit_file("f", format!("{n}\n").as_bytes(), "x");
        direct.publish(&[PUSH_MAIN]);
        direct.compact().expect("compact");
    }
    assert!(under(&world, "manifests").len() > 4);
    assert_eq!(under(&world, "ops").len(), 4);
    let fresh = world.direct("fresh");
    world.drive.reset_stats();
    let view = fresh
        .open()
        .and_then(|r| r.view(Guard::Reader))
        .expect("view");
    let stats = world.drive.stats();
    assert_eq!(stats.downloaded_from("ops"), 0);
    let current = newest_manifest_size(&world);
    assert_eq!(stats.downloaded_from("manifests"), current);
    assert_eq!(view.state().refs.len(), 1);
    assert_healthy(&world);
}

fn newest_manifest_size(world: &World) -> u64 {
    // Names carry the zero-padded sequence number first.
    let newest = under(world, "manifests").into_iter().max().expect("one");
    world.drive.read(&newest).expect("stored").len() as u64
}

/// Issue A1: a push made on top of unresolved conflicts keeps them.
pub fn a1_conflicts_survive_later_pushes(world: World) {
    let direct = world.direct("direct");
    world.init(&direct, mixed());
    let base = direct.work.commit_file("f", b"0\n", "c0");
    direct.publish(&[PUSH_MAIN]);
    direct.compact().expect("compact");
    let mut diverged = BTreeSet::new();
    let mounts = ["one", "two"].map(|name| {
        let (client, mount) = stale_mount(&world, name);
        client.fetch().expect("fetch");
        branch_at(&client, "main", base);
        diverged.insert(client.work.commit_file(name, name.as_bytes(), name));
        client.publish(&[PUSH_MAIN]);
        mount
    });
    mounts.iter().for_each(|m| m.flush());
    let later = world.direct("later");
    later.fetch().expect("fetch");
    branch_at(&later, "main", base);
    let next = later.work.commit_file("later", b"l\n", "unrelated");
    later.publish(&[PUSH_MAIN]);
    let found = state(&direct);
    assert_eq!(found.refs[MAIN], next);
    assert_eq!(
        conflicts_on(&found, MAIN),
        diverged,
        "the diverged commits vanished"
    );
    direct.compact().expect("compact");
    world.clock.advance(60 * DAY);
    direct.gc().expect("gc");
    assert_eq!(conflicts_on(&assert_healthy(&world), MAIN), diverged);
}

/// Issue A2: retrying a push must not reuse a name that `gc` may be deleting.
pub fn a2_retried_pushes_get_new_names(world: World) {
    let direct = world.direct("direct");
    world.init(&direct, InitOptions::default());
    direct
        .work
        .commit_file("big.bin", &noise(21, 3 << 20), "data");
    world.drive.inject(crate::testing::drive::Fault {
        count: 1,
        ..crate::testing::drive::Fault::on(crate::testing::drive::Call::Put, "ops/")
    });
    let failed = direct.push(&[PUSH_MAIN]);
    assert!(
        !failed.is_ok_and(|r| r.all_accepted()),
        "the op upload fails"
    );
    let abandoned: BTreeSet<String> = under(&world, "packs")
        .into_iter()
        .chain(under(&world, "chunks"))
        .collect();
    assert_eq!(abandoned.len(), 2);
    direct.publish(&[PUSH_MAIN]);
    let now: BTreeSet<String> = under(&world, "packs")
        .into_iter()
        .chain(under(&world, "chunks"))
        .collect();
    assert_eq!(now.len(), 4, "the retry reused an abandoned name: {now:?}");
    for _ in 0..2 {
        world.clock.advance(4 * DAY);
        direct.gc().expect("gc");
    }
    assert!(abandoned.is_disjoint(&stored(&world)));
    assert_healthy(&world);
}
