//! T4: Drive duplicates, and the lock that keeps `rclone dedupe` away from
//! running sessions.

use std::time::{Duration, Instant};

use super::support::*;
use crate::backend::lock;
use crate::ids::ContentId;
use crate::meta::policy::Policy;
use crate::repo::{Guard, InitOptions};
use crate::testing::clock::DAY;
use crate::testing::harness::{Client, World};
use crate::testing::oracle::{assert_clone_oracle, assert_healthy};

const VALID: usize = 512 << 10;

/// A repository with one pack of a little over 512 KiB.
fn with_one_pack(world: &World) -> (Client, String) {
    let direct = world.direct("direct");
    world.init(&direct, InitOptions::default());
    direct
        .work
        .commit_file("data.bin", &noise(1, VALID), "data");
    direct.publish(&[PUSH_MAIN]);
    let pack = under(world, "packs").into_iter().next().expect("one pack");
    (direct, pack)
}

fn contents(world: &World, path: &str) -> Vec<u8> {
    world.drive.read(path).expect("stored").to_vec()
}

pub fn t4a_identical_duplicate(world: World) {
    let (direct, pack) = with_one_pack(&world);
    let original = contents(&world, &pack);
    world.drive.create(&pack, original.clone(), 0);
    assert_eq!(world.drive.copies(&pack), 2);
    direct.gc().expect("gc");
    assert_eq!(world.drive.copies(&pack), 1);
    assert_eq!(contents(&world, &pack), original);
    assert_healthy(&world);
}

pub fn t4b_truncated_duplicate(world: World) {
    let (direct, pack) = with_one_pack(&world);
    let original = contents(&world, &pack);
    world.drive.create(&pack, original[..12 << 10].to_vec(), 0);
    // Readers find the good copy even before anything is cleaned up.
    assert_clone_oracle(&world);
    direct.gc().expect("gc");
    assert_eq!(world.drive.copies(&pack), 1);
    assert_eq!(contents(&world, &pack), original);
    assert_healthy(&world);
}

pub fn t4c_corrupt_duplicate(world: World) {
    let (direct, pack) = with_one_pack(&world);
    let mut damaged = contents(&world, &pack);
    let middle = damaged.len() / 2;
    damaged[middle] ^= 1;
    world.drive.create(&pack, damaged, 0);
    assert_clone_oracle(&world);
    let refused = direct.gc().unwrap_err();
    assert_eq!(refused.exit_code(), 3, "{refused}");
    assert!(refused.to_string().contains("by hand"));
    assert_eq!(
        world.drive.copies(&pack),
        2,
        "nothing may be removed blindly"
    );
}

/// An interrupted upload can leave an unreferenced name with several copies, all
/// truncated. That must not block maintenance, which is what removes it.
pub fn t4f_debris_without_a_good_copy(world: World) {
    let (direct, pack) = with_one_pack(&world);
    let debris = format!("packs/{}.pvk", ContentId::of(b"never finished").to_hex());
    let original = contents(&world, &pack);
    world.drive.create(&debris, original[..96].to_vec(), 0);
    world.drive.create(&debris, original[..34].to_vec(), 0);
    direct.compact().expect("compaction proceeds");
    assert!(direct.warnings.contains("none matches its name"));
    // Each pass may remove only one copy of a name.
    for _ in 0..3 {
        world.clock.advance(GRACE + DAY);
        direct.gc().expect("gc proceeds");
    }
    assert_eq!(world.drive.copies(&debris), 0, "the debris was swept");
    assert_healthy(&world);
}

/// Fetches run side by side; `gc` gives up on dedupe instead of waiting forever.
pub fn t4d_lock_contention(world: World) {
    let (direct, pack) = with_one_pack(&world);
    world.drive.create(&pack, contents(&world, &pack), 0);
    std::thread::scope(|scope| {
        let readers = [(); 2].map(|()| scope.spawn(|| direct.open().and_then(|r| r.snapshot())));
        for reader in readers {
            reader
                .join()
                .expect("thread")
                .expect("parallel sessions never block");
        }
    });
    let held = lock::shared(&direct.env.dirs.state).expect("a long running fetch");
    let began = Instant::now();
    direct.gc().expect("gc proceeds without dedupe");
    let waited = began.elapsed();
    assert!(
        waited >= Duration::from_secs(5) && waited < Duration::from_secs(30),
        "{waited:?}"
    );
    assert!(direct.warnings.contains("skipping Drive dedupe"));
    assert_eq!(world.drive.copies(&pack), 2);
    drop(held);
    direct.gc().expect("gc with dedupe");
    assert_eq!(world.drive.copies(&pack), 1);
    assert_healthy(&world);
}

/// A push that makes compaction due is compacted without deadlocking on itself.
pub fn t4e_compaction_after_push(world: World) {
    let direct = world.direct("direct");
    world.init(&direct, InitOptions::default());
    let repo = direct.open().expect("open");
    let eager = |p: &mut Policy| p.compaction.auto_compact_op_threshold = 1;
    crate::admin::set_policy(&repo, eager, false).expect("policy");
    drop(repo);
    direct.compact().expect("fold the policy change");
    direct.work.commit_file("f", b"1\n", "c1");
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    #[cfg(unix)]
    let wait_background = world.git.is_some();
    #[cfg(not(unix))]
    let wait_background = false;
    if wait_background {
        world
            .drive
            .after(crate::testing::drive::Call::Delete, "leases/", move || {
                let _ = done_tx.send(());
            });
    }
    let report = direct.publish(&[PUSH_MAIN]);
    if report.op.is_some() {
        // The library leaves compaction to its caller, as the helper does it.
        assert!(report.compaction_due);
        direct.compact().expect("compact");
    } else if wait_background {
        done_rx
            .recv_timeout(Duration::from_secs(30))
            .expect("background compaction finished");
    }
    let view = direct
        .open()
        .expect("open")
        .view(Guard::Reader)
        .expect("view");
    assert!(view.ops.live.is_empty());
    assert_eq!(view.effective.refs.len(), 1, "the push was compacted");
    assert!(!direct.warnings.contains("skipping Drive dedupe"));
    assert_healthy(&world);
}
