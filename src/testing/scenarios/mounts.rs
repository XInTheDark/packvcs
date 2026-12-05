//! T3: what mounted clients may not do, what they survive, and clock trouble.

use std::collections::BTreeSet;

use super::support::*;
use crate::clock::Clock;
use crate::compact::Task;
use crate::repo::InitOptions;
use crate::testing::clock::{DAY, HOUR};
use crate::testing::drive::Call;
use crate::testing::harness::{Client, World};
use crate::testing::oracle::assert_healthy;

pub fn t3a_mount_guards(world: World) {
    let direct = world.direct("direct");
    let (laptop, mount) = quick_mount(&world, "laptop");
    let options = InitOptions {
        grace_seconds: Some(72 * HOUR),
        ..InitOptions::default()
    };
    world.init(&direct, options);
    for task in [Task::Compact, Task::Gc] {
        let refused = laptop.maintain(task, &Default::default()).unwrap_err();
        assert_eq!(refused.exit_code(), 2, "{refused}");
    }
    laptop.work.commit_file("f", b"1\n", "c1");
    let uploads = world.drive.stats().calls(Call::Put);
    let report = laptop.push(&[PUSH_MAIN]).expect("push");
    let why = report.results[0].1.clone().expect("rejected");
    assert!(why.contains("FUSE push blocked"), "{why}");
    assert!(mount.pending().is_empty());
    assert_eq!(world.drive.stats().calls(Call::Put), uploads);
}

/// A reader whose listing is out of date still finds every pack it names.
pub fn t3b_stale_listing(world: World) {
    let direct = world.direct("direct");
    let (reader, _mount) = quick_mount(&world, "reader");
    world.init(&direct, mixed());
    let old = direct.work.commit_file("f", b"1\n", "c1");
    direct.publish(&[PUSH_MAIN]);
    direct.compact().expect("compact");
    assert_eq!(main_of(&reader), old);
    direct.work.commit_file("g", b"2\n", "c2");
    direct.publish(&[PUSH_MAIN]);
    let full = crate::compact::Options {
        full: true,
        ..Default::default()
    };
    direct
        .maintain(Task::Compact, &full)
        .expect("compact everything");
    direct.gc().expect("gc");
    reader.fetch().expect("fetch from the stale listing");
    assert_eq!(reader.work.rev("refs/remotes/origin/main"), old);
    reader.work.git(&["fsck", "--full", "--strict"]);
    let retired = under(&world, "packs");
    world.clock.advance(13 * DAY);
    direct.gc().expect("gc");
    assert!(
        retired.is_subset(&stored(&world)),
        "deleted before its grace ended"
    );
    assert_healthy(&world);
}

fn ready_to_compact(client: &Client, name: &str) {
    client.work.commit_file(name, name.as_bytes(), name);
    client.publish(&[PUSH_MAIN]);
}

pub fn t3c_clock_checks(world: World) {
    let direct = world.direct("direct");
    world.init(&direct, mixed());
    ready_to_compact(&direct, "one");
    direct.compact().expect("compact");
    ready_to_compact(&direct, "two");
    world
        .skewed("slow", -200)
        .compact()
        .expect("a slightly slow clock is tolerated");
    ready_to_compact(&direct, "three");
    for (name, offset) in [("behind", -(HOUR as i64)), ("ahead", 5 * DAY as i64)] {
        let wrong = world.skewed(name, offset);
        let before: BTreeSet<String> = stored(&world);
        let refused = wrong.compact().unwrap_err();
        assert_eq!(refused.exit_code(), 3, "{name}: {refused}");
        assert!(
            before.is_subset(&stored(&world)),
            "{name} deleted something"
        );
        assert_eq!(under(&world, "manifests"), only_manifests(&before));
        world.clock.advance(HOUR);
    }
    world.clock.advance(30 * DAY);
    let resumed = world.clock.now();
    direct
        .compact()
        .expect("a month of idleness with a good clock is fine");
    assert!(effective(&direct).created_at >= resumed);
    assert_healthy(&world);
}

fn only_manifests(files: &BTreeSet<String>) -> BTreeSet<String> {
    files
        .iter()
        .filter(|f| f.starts_with("manifests/"))
        .cloned()
        .collect()
}
