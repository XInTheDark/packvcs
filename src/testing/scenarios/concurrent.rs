//! T6: racing compactors, handover and takeover, lagging listings, and leases
//! held across long compactions.

use std::time::Duration;

use super::support::*;
use crate::admin::set_policy;
use crate::compact::{Options, Task};
use crate::meta::layout::{FileClass, classify};
use crate::meta::lease::Lease;
use crate::meta::policy::Policy;
use crate::repo::{Guard, InitOptions};
use crate::testing::clock::{DAY, HOUR};
use crate::testing::drive::{Call, FakeDrive};
use crate::testing::harness::{Client, World};
use crate::testing::oracle::assert_healthy;

fn newest_manifest(world: &World) -> String {
    under(world, "manifests")
        .into_iter()
        .max_by_key(|p| match classify(p) {
            Some(FileClass::Manifest { seq, .. }) => seq,
            _ => 0,
        })
        .expect("a manifest")
}

/// One compactor keeps a pack and its layer that a concurrent one retires. Both
/// survive until a later compaction supersedes both views.
pub fn t6a_concurrent_compactions(world: World) {
    let first = world.direct("first");
    let second = world.direct("second");
    world.init(&first, InitOptions::default());
    first.work.commit_file("big", &noise(3, 1 << 20), "big");
    first.publish(&[PUSH_MAIN]);
    first.compact().expect("compact");
    let shared = effective(&first);
    let tip = first.work.commit_file("small", b"s\n", "small");
    first.publish(&[PUSH_MAIN]);
    first.compact().expect("incremental compaction");
    let kept = effective(&first);
    let pack = &shared.active_packs[0].path;
    let layer = &shared.pack_index_layers[0].path;
    assert!(kept.active_packs.iter().any(|f| &f.path == pack));
    assert!(kept.pack_index_layers.iter().any(|f| &f.path == layer));
    let hidden = world.drive.take(&newest_manifest(&world));
    let full = Options {
        full: true,
        ..Options::default()
    };
    second
        .maintain(Task::Compact, &full)
        .expect("a racing full compaction");
    assert!(
        !effective(&second)
            .active_packs
            .iter()
            .any(|f| &f.path == pack)
    );
    world.drive.put_back(hidden);
    let referee = world.direct("referee");
    let view = referee
        .open()
        .and_then(|r| r.view(Guard::Reader))
        .expect("view");
    assert_eq!(view.manifests.tips.len(), 2);
    assert!(
        view.effective
            .tombstones
            .iter()
            .all(|t| &t.path != pack && &t.path != layer)
    );
    world.clock.advance(73 * HOUR);
    referee.gc().expect("seal the fork");
    assert!(stored(&world).contains(pack) && stored(&world).contains(layer));
    assert_eq!(assert_healthy(&world).refs[MAIN], tip);
}

/// A deletion folded on one side of a fork stays deleted, and an update folded
/// on the other stays applied: each is judged against the common ancestor, which
/// both sides have long superseded.
pub fn t6d_fork_merges_against_the_common_ancestor(world: World) {
    let first = world.direct("first");
    let second = world.direct("second");
    world.init(&first, mixed());
    first.work.commit_file("f", b"1\n", "c1");
    first.publish(&[PUSH_MAIN, "refs/heads/main:refs/heads/doomed"]);
    first.compact().expect("the common ancestor");
    let known = under(&world, "ops");
    second.work.git(&[
        "fetch",
        "--quiet",
        &first.work.root.display().to_string(),
        "main",
    ]);
    second.publish(&[":refs/heads/doomed"]);
    let deletion = under(&world, "ops")
        .difference(&known)
        .next()
        .expect("op")
        .clone();
    second.compact().expect("one side deletes");
    let hidden = [
        world.drive.take(&newest_manifest(&world)),
        world.drive.take(&deletion),
    ];
    let tip = first.work.commit_file("f", b"2\n", "c2");
    first.publish(&[PUSH_MAIN]);
    first.compact().expect("the other side advances");
    hidden.into_iter().for_each(|h| world.drive.put_back(h));
    let referee = world.direct("referee");
    let view = referee
        .open()
        .and_then(|r| r.view(Guard::Reader))
        .expect("view");
    assert_eq!(view.manifests.tips.len(), 2, "a fork");
    assert_eq!(view.state().refs.keys().collect::<Vec<_>>(), [MAIN]);
    assert_eq!(view.state().refs[MAIN], tip);
    assert!(
        view.state().conflicts.is_empty(),
        "{:?}",
        view.state().conflicts
    );
    assert_healthy(&world);
}

fn designate(client: &Client, who: &Client) {
    let id = who.env.client_id.to_string();
    let repo = client.open().expect("open");
    let change = |p: &mut Policy| p.compaction.designated_compactors = vec![id];
    set_policy(&repo, change, false).expect("policy");
}

/// A repository only `a` may compact, with one compacted commit.
fn owned_by_a(world: &World) -> (Client, Client) {
    let a = world.direct("hosta");
    let b = world.direct("hostb");
    let options = InitOptions {
        compactors: vec![a.env.client_id.to_string()],
        ..InitOptions::default()
    };
    world.init(&a, options);
    a.work.commit_file("f", b"1\n", "c1");
    a.publish(&[PUSH_MAIN]);
    a.compact().expect("compact");
    (a, b)
}

pub fn t6b_handover(world: World) {
    let (a, b) = owned_by_a(&world);
    designate(&a, &b);
    world.clock.advance(DAY);
    let early = b.compact().unwrap_err();
    assert_eq!(
        early.exit_code(),
        6,
        "no silent takeover, however old: {early}"
    );
    a.compact().expect("the old compactor folds the handover");
    b.compact().expect("the new compactor takes over");
    assert_eq!(a.compact().unwrap_err().exit_code(), 6);
    assert_healthy(&world);
}

pub fn t6b_takeover_from_a_dead_compactor(world: World) {
    let (a, b) = owned_by_a(&world);
    designate(&b, &b);
    let takeover = Options {
        takeover: true,
        ..Options::default()
    };
    let lease = Lease::new(
        a.env.client_id.clone(),
        crate::clock::Clock::now(&*world.clock),
        900,
        [7; 8],
    );
    let repo = a.open().expect("open");
    repo.upload_bytes(&lease.path(), &lease.body())
        .expect("lease");
    let blocked = b.maintain(Task::Compact, &takeover).unwrap_err();
    assert_eq!(blocked.exit_code(), 6, "{blocked}");
    world.clock.advance(901);
    b.maintain(Task::Compact, &takeover).expect("takeover");
    assert_healthy(&world);
}

pub fn t6c_lagging_listing(world: World) {
    let writer = world.direct("writer");
    let reader = world.direct("reader");
    world.init(&writer, InitOptions::default());
    writer.work.commit_file("f", b"1\n", "c1");
    writer.publish(&[PUSH_MAIN]);
    writer.compact().expect("compact");
    let tip = main_of(&reader);
    let hidden = world.drive.take(&newest_manifest(&world));
    assert_eq!(
        writer.compact().unwrap_err().exit_code(),
        1,
        "must not fork itself"
    );
    assert_eq!(
        reader.state().unwrap_err().exit_code(),
        1,
        "must not go back"
    );
    world.drive.put_back(hidden);
    assert_eq!(main_of(&reader), tip);
    writer.work.commit_file("g", b"2\n", "c2");
    writer.publish(&[PUSH_MAIN]);
    world.drive.set_list_lag(10);
    writer.compact().expect("compact");
    writer.compact().expect("a short lag is waited out");
    world.drive.set_list_lag(0);
    world.clock.advance(60);
    assert_healthy(&world);
}

/// Moves time on and gives the heartbeat a chance to run.
fn pass_time(drive: &FakeDrive, world: &World, prefix: &str) {
    let clock = world.clock.clone();
    drive.before(Call::Put, prefix, move || {
        clock.advance(600);
        std::thread::sleep(Duration::from_millis(800));
    });
}

pub fn t6c_heartbeat_outlasts_the_lease(world: World) {
    let writer = world.direct("writer");
    world.init(&writer, InitOptions::default());
    writer.work.commit_file("f", b"1\n", "c1");
    writer.publish(&[PUSH_MAIN]);
    pass_time(&world.drive, &world, "packs/");
    pass_time(&world.drive, &world, "indexes/");
    let started = crate::clock::Clock::now(&*world.clock);
    writer.compact().expect("compaction longer than the lease");
    assert!(crate::clock::Clock::now(&*world.clock) - started >= 1_200);
    assert!(effective(&writer).refs.contains_key(MAIN));
    assert_healthy(&world);
}
