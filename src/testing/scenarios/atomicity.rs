//! T9, the parts both layers share: compare-and-swap under `--atomic`, and two
//! atomic pushes colliding.

use std::collections::BTreeSet;

use super::support::*;
use crate::push::PushOptions;
use crate::repo::InitOptions;
use crate::testing::drive::Call;
use crate::testing::harness::World;
use crate::testing::oracle::assert_healthy;

const CAFE: &str = "refs/heads/café";

pub fn t9a_stale_lease_under_atomic(world: World) {
    let alice = world.direct("alice");
    let bob = world.direct("bob");
    world.init(&alice, InitOptions::default());
    let base = alice.work.commit_file("f", b"0\n", "c0");
    alice.publish(&[PUSH_MAIN, &format!("refs/heads/main:{CAFE}")]);
    bob.fetch().expect("fetch");
    branch_at(&bob, "main", base);
    let theirs = bob.work.commit_file("bob", b"b\n", "bob");
    bob.publish(&[PUSH_MAIN]);
    alice.work.commit_file("alice", b"a\n", "alice");
    let mut options = PushOptions {
        atomic: true,
        ..PushOptions::default()
    };
    options.leases.insert("refs/heads/main".into(), Some(base));
    let uploads = world.drive.stats().calls(Call::Put);
    let specs = [PUSH_MAIN, &format!("refs/heads/main:{CAFE}")];
    let report = alice.push_with(&specs, &options).expect("push");
    let why = |target: &str| {
        let found = report
            .results
            .iter()
            .find(|r| r.0 == target)
            .expect("reported");
        found.1.clone().expect("rejected")
    };
    assert_eq!(why(MAIN), "stale info");
    assert_eq!(why(CAFE), "atomic push failed");
    assert_eq!(
        world.drive.stats().calls(Call::Put),
        uploads,
        "nothing was sent"
    );
    let dry = PushOptions {
        dry_run: true,
        ..PushOptions::default()
    };
    let checked = alice
        .push_with(&[&format!("refs/heads/main:{CAFE}")], &dry)
        .expect("dry run");
    assert!(checked.all_accepted(), "{:?}", checked.results);
    assert_eq!(world.drive.stats().calls(Call::Put), uploads);
    let found = assert_healthy(&world);
    assert_eq!(found.refs[MAIN], theirs);
    assert_eq!(found.refs[CAFE], base);
}

/// Two atomic pushes collide on `main`; one also meant to settle a conflict.
/// Neither takes effect, and the conflict survives.
pub fn t9b_atomic_collision(world: World) {
    let direct = world.direct("direct");
    world.init(&direct, mixed());
    let base = direct.work.commit_file("f", b"0\n", "c0");
    direct.publish(&[PUSH_MAIN]);
    direct.compact().expect("compact");
    let (one, first) = stale_mount(&world, "one");
    let (two, second) = stale_mount(&world, "two");
    for (client, name) in [(&one, "one"), (&two, "two")] {
        client.fetch().expect("fetch");
        branch_at(client, "main", base);
        client.work.commit_file(name, name.as_bytes(), name);
        client.publish(&[PUSH_MAIN]);
    }
    first.flush();
    second.flush();
    direct.compact().expect("compact the divergence");
    let conflicts = state(&direct).conflicts;
    let settled = conflicts.keys().next().expect("a conflict").clone();
    let (three, third) = stale_mount(&world, "three");
    let (four, fourth) = stale_mount(&world, "four");
    let atomic = PushOptions {
        atomic: true,
        ..PushOptions::default()
    };
    for (client, specs) in [
        (&three, vec![format!(":{settled}"), PUSH_MAIN.to_string()]),
        (
            &four,
            vec![
                PUSH_MAIN.to_string(),
                "refs/heads/main:refs/heads/extra".to_string(),
            ],
        ),
    ] {
        client.fetch().expect("fetch");
        branch_at(client, "main", base);
        client
            .work
            .commit_file("mine", client.env.client_id.as_str().as_bytes(), "mine");
        let specs: Vec<&str> = specs.iter().map(String::as_str).collect();
        let report = client.push_with(&specs, &atomic).expect("push");
        assert!(report.all_accepted(), "{:?}", report.results);
    }
    third.flush();
    fourth.flush();
    let found = state(&direct);
    assert_eq!(found.refs[MAIN], base);
    assert!(!found.refs.contains_key("refs/heads/extra"));
    assert!(
        found.conflicts.contains_key(&settled),
        "a rejected push removed a conflict"
    );
    let diverted: BTreeSet<_> = [&three, &four].iter().map(|c| c.work.rev("HEAD")).collect();
    assert!(diverted.is_subset(&conflicts_on(&found, MAIN)));
    direct.compact().expect("compact");
    assert_eq!(assert_healthy(&world).refs[MAIN], base);
}
