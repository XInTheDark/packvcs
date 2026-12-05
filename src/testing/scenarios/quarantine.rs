//! T2: lost uploads, standalone `gc`, and quarantined pushes.

use std::collections::BTreeSet;

use super::support::*;
use crate::clock::Clock;
use crate::ids::Oid;
use crate::meta::{RefUpdate, UpdateKind};
use crate::push::{Draft, submit};
use crate::repo::Guard;
use crate::testing::clock::DAY;
use crate::testing::harness::{Client, World};
use crate::testing::oracle::assert_healthy;

fn first_seen(client: &Client, path: &str) -> u64 {
    effective(client)
        .orphan_candidates
        .iter()
        .find(|o| o.path == path)
        .unwrap_or_else(|| panic!("{path} is not an orphan candidate"))
        .first_seen_at
}

/// Pushes whose data never arrives stay pending, then are swept after the grace.
pub fn t2a_lost_upload(world: World) {
    let direct = world.direct("direct");
    let (laptop, mount) = quick_mount(&world, "laptop");
    world.init(&direct, mixed());
    let c0 = direct.work.commit_file("base", b"0\n", "c0");
    direct.publish(&[PUSH_MAIN]);
    laptop.fetch().expect("fetch");
    branch_at(&laptop, "main", c0);
    let before = stored(&world);
    laptop.work.commit_file("one", b"1\n", "c1");
    laptop.publish(&[PUSH_MAIN]);
    let first: BTreeSet<String> = mount.pending().into_iter().collect();
    laptop.work.commit_file("two", b"2\n", "c2");
    laptop.publish(&[PUSH_MAIN]);
    mount.flush_where(|p| !(first.contains(p) && p.starts_with("packs/")));
    mount.wipe();
    assert_eq!(main_of(&direct), c0);
    // Everything the second push uploaded, and the first push's op.
    let doomed: BTreeSet<String> = stored(&world).difference(&before).cloned().collect();
    assert_eq!(doomed.len(), 3, "{doomed:?}");
    let lost_op = first
        .iter()
        .find(|p| p.starts_with("ops/"))
        .expect("op")
        .clone();
    direct.gc().expect("gc");
    let seen = first_seen(&direct, &lost_op);
    world.clock.set(seen + GRACE - MARGIN);
    direct.gc().expect("gc just before the deadline");
    assert!(doomed.iter().all(|p| stored(&world).contains(p)));
    world.clock.set(seen + GRACE + MARGIN - SETTLE);
    direct.gc().expect("gc just after the deadline");
    assert!(!stored(&world).contains(&lost_op));
    assert_eq!(assert_healthy(&world).refs[MAIN], c0);
}

/// `gc` alone never deletes a push that has not been compacted yet.
pub fn t2b_gc_spares_unfolded_pushes(world: World) {
    let direct = world.direct("direct");
    world.init(&direct, mixed());
    let tip = direct.work.commit_file("base", b"0\n", "c0");
    direct.publish(&[PUSH_MAIN]);
    let mut kept = under(&world, "ops");
    kept.extend(under(&world, "packs"));
    for _ in 0..20 {
        world.clock.advance(DAY);
        direct.gc().expect("gc");
    }
    assert!(kept.is_subset(&stored(&world)));
    assert_eq!(assert_healthy(&world).refs[MAIN], tip);
}

/// Publishes a push naming a commit that no pack holds.
fn push_nothing(client: &Client) {
    let repo = client.open().expect("open");
    let view = repo.view(Guard::Reader).expect("view");
    let missing: Oid = "f".repeat(40).parse().expect("oid");
    let draft = Draft {
        updates: vec![RefUpdate {
            name: "refs/heads/bad".into(),
            old_oid: None,
            new_oid: Some(missing),
            kind: UpdateKind::Create,
            lease_oid: None,
        }],
        ..Draft::default()
    };
    submit(&repo, &view, draft).expect("submit");
}

/// A push with missing data takes its descendants into quarantine with it, and
/// both are deleted once retention ends.
pub fn t2c_quarantined_closure(world: World) {
    let direct = world.direct("direct");
    world.init(&direct, mixed());
    let c0 = direct.work.commit_file("base", b"0\n", "c0");
    direct.publish(&[PUSH_MAIN]);
    direct.compact().expect("compact");
    let folded = under(&world, "ops");
    push_nothing(&direct);
    direct.work.commit_file("child", b"1\n", "c1");
    direct.publish(&[PUSH_MAIN]);
    let victims: BTreeSet<String> = under(&world, "ops").difference(&folded).cloned().collect();
    assert_eq!(victims.len(), 2);
    let report = direct.compact().expect("compact");
    assert_eq!(report.quarantined.len(), 2);
    let since = effective(&direct).quarantined_ops[0].quarantined_at;
    world.clock.set(since + DAY);
    direct.compact().expect("compact a day later");
    let found = state(&direct);
    assert_eq!(found.refs[MAIN], c0);
    assert!(!found.refs.contains_key("refs/heads/bad"));
    world.clock.set(since + 30 * DAY - MARGIN);
    let r = direct.compact().expect("compact before expiry");
    assert!(
        victims.is_subset(&stored(&world)),
        "{victims:?} {:?} {:?} {} {since}",
        r.deleted,
        effective(&direct).quarantined_ops,
        world.clock.now()
    );
    world.clock.set(since + 30 * DAY + MARGIN - SETTLE);
    direct.compact().expect("compact after expiry");
    let left = stored(&world);
    assert!(
        victims.iter().all(|p| !left.contains(p)),
        "{victims:?} in {left:?}"
    );
    assert!(effective(&direct).quarantined_ops.is_empty());
    assert_eq!(assert_healthy(&world).refs[MAIN], c0);
}
