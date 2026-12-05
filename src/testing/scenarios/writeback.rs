//! T1: mounted clients whose writes arrive late and out of order.

use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use super::support::*;
use crate::clock::Clock;
use crate::testing::clock::HOUR;
use crate::testing::harness::World;
use crate::testing::oracle::assert_healthy;

/// A pack delayed by four days neither blocks readers nor rolls `main` back.
pub fn t1a_delayed_writeback(world: World) {
    let direct = world.direct("direct");
    let (laptop, mount) = quick_mount(&world, "laptop");
    world.init(&direct, mixed());
    let c0 = direct.work.commit_file("base", b"0\n", "c0");
    direct.publish(&[PUSH_MAIN]);
    laptop.fetch().expect("fetch");
    branch_at(&laptop, "main", c0);
    let c1 = laptop.work.commit_file("laptop", b"1\n", "c1");
    let start = world.clock.now();
    laptop.publish(&[PUSH_MAIN]);
    mount.flush_where(|p| p.starts_with("ops/"));
    let c2 = direct.work.commit_file("direct", b"2\n", "c2");
    direct.publish(&[PUSH_MAIN]);
    world.clock.set(start + 2 * HOUR);
    direct.compact().expect("compact");
    for hours in [24, 72] {
        world.clock.set(start + hours * HOUR);
        direct.gc().expect("gc");
    }
    world.clock.set(start + 96 * HOUR);
    assert_eq!(main_of(&direct), c2);
    mount.flush();
    let began = Instant::now();
    let found = state(&direct);
    assert!(began.elapsed() < Duration::from_secs(2));
    assert_eq!(found.refs[MAIN], c2);
    assert_eq!(conflicts_on(&found, MAIN), BTreeSet::from([c1]));
    assert_healthy(&world);
    direct.compact().expect("compact");
    assert_eq!(
        conflicts_on(&assert_healthy(&world), MAIN),
        BTreeSet::from([c1])
    );
}

/// A child op that arrives before its parent waits for it, without conflicts.
pub fn t1b_child_before_parent(world: World) {
    let direct = world.direct("direct");
    let (laptop, mount) = quick_mount(&world, "laptop");
    world.init(&direct, mixed());
    let c2 = direct.work.commit_file("base", b"2\n", "c2");
    direct.publish(&[PUSH_MAIN]);
    laptop.fetch().expect("fetch");
    branch_at(&laptop, "main", c2);
    laptop.work.commit_file("three", b"3\n", "c3");
    laptop.publish(&[PUSH_MAIN]);
    let first: BTreeSet<String> = mount.pending().into_iter().collect();
    let c4 = laptop.work.commit_file("four", b"4\n", "c4");
    laptop.publish(&[PUSH_MAIN]);
    world.clock.advance(10 * HOUR);
    mount.flush_where(|p| !first.contains(p));
    world.clock.advance(HOUR);
    direct.compact().expect("compact");
    let waiting = state(&direct);
    assert_eq!(waiting.refs[MAIN], c2);
    assert!(waiting.conflicts.is_empty(), "{:?}", waiting.conflicts);
    world.clock.advance(HOUR);
    mount.flush();
    let arrived = state(&direct);
    assert_eq!(arrived.refs[MAIN], c4);
    assert!(arrived.conflicts.is_empty(), "{:?}", arrived.conflicts);
    direct.compact().expect("compact");
    assert_eq!(assert_healthy(&world).refs[MAIN], c4);
}
