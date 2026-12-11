//! T7 and issues A3/A4: data that was set aside and is needed again.

use std::collections::BTreeSet;

use super::support::*;
use crate::ids::Oid;
use crate::repo::catalog::Origin;
use crate::repo::{Guard, InitOptions};
use crate::testing::clock::{DAY, HOUR};
use crate::testing::fuse::FakeMount;
use crate::testing::harness::{Client, World};
use crate::testing::oracle::{assert_clone_oracle, assert_healthy};

struct Setup {
    direct: Client,
    base: Oid,
    /// The text and chunked blobs only `temp` holds.
    blobs: [Oid; 2],
}

fn add_files(client: &Client) -> [Oid; 2] {
    client.work.write("notes.txt", b"shared notes\n");
    client.work.write("big.bin", &noise(7, 3 << 20));
    client.work.commit("files");
    [
        client.work.rev("HEAD:notes.txt"),
        client.work.rev("HEAD:big.bin"),
    ]
}

/// `main` at a base commit, `temp` one commit ahead with two more files.
fn with_temp_branch(world: &World, options: InitOptions) -> Setup {
    let direct = world.direct("direct");
    world.init(&direct, options);
    let base = direct.work.commit_file("base", b"0\n", "c0");
    direct.work.git(&["checkout", "--quiet", "-b", "temp"]);
    let blobs = add_files(&direct);
    direct.publish(&[PUSH_MAIN, "refs/heads/temp:refs/heads/temp"]);
    direct.compact().expect("compact");
    Setup {
        direct,
        base,
        blobs,
    }
}

/// Deletes `temp` and compacts, returning what was quarantined and when.
fn drop_temp(setup: &Setup) -> (BTreeSet<String>, u64) {
    setup.direct.publish(&[":refs/heads/temp"]);
    setup.direct.compact().expect("compact");
    let entries = effective(&setup.direct).quarantine_packs;
    assert!(!entries.is_empty());
    let when = entries[0].quarantined_at;
    (entries.into_iter().map(|q| q.file.path).collect(), when)
}

fn active_holds(client: &Client, blob: Oid) -> bool {
    let repo = client.open().expect("open");
    let view = repo.view(Guard::Reader).expect("view");
    let found = view.object_catalog().locate(&repo, blob);
    found
        .expect("lookup")
        .is_some_and(|f| f.origin == Origin::Active)
}

/// Quarantined data is uploaded again, and the old copy is purged on schedule.
pub fn t7a_push_after_quarantine(world: World) {
    let setup = with_temp_branch(&world, InitOptions::default());
    let (old, since) = drop_temp(&setup);
    world.clock.set(since + 30 * DAY - HOUR);
    let bob = world.direct("bob");
    bob.fetch().expect("fetch");
    branch_at(&bob, "main", setup.base);
    assert_eq!(add_files(&bob), setup.blobs);
    bob.publish(&[PUSH_MAIN]);
    let repo = bob.open().expect("open");
    let view = repo.view(Guard::Reader).expect("view");
    for blob in setup.blobs {
        let found = view
            .object_catalog()
            .locate(&repo, blob)
            .expect("lookup")
            .expect("held");
        assert!(
            !old.contains(&found.pack.path),
            "the push leaned on quarantine"
        );
    }
    drop(repo);
    world.clock.set(since + 30 * DAY + HOUR);
    setup.direct.compact().expect("compact");
    assert!(
        old.is_disjoint(&stored(&world)),
        "expired quarantine remains"
    );
    assert_healthy(&world);
}

/// A push that excluded data before it was quarantined.
fn late_push(world: &World) -> (Setup, FakeMount, BTreeSet<String>, u64) {
    let setup = with_temp_branch(world, mixed());
    let (laptop, mount) = stale_mount(world, "laptop");
    laptop.fetch().expect("fetch");
    branch_at(&laptop, "main", setup.base);
    assert_eq!(add_files(&laptop), setup.blobs);
    laptop.publish(&[PUSH_MAIN]);
    let (old, since) = drop_temp(&setup);
    mount.flush();
    assert_relies_on_quarantine(&setup);
    (setup, mount, old, since)
}

/// The scenario only means something if the push really left the files out.
fn assert_relies_on_quarantine(setup: &Setup) {
    let repo = setup.direct.open().expect("open");
    let view = repo.view(Guard::Reader).expect("view");
    for blob in setup.blobs {
        let found = view
            .object_catalog()
            .locate(&repo, blob)
            .expect("lookup")
            .expect("held");
        assert_eq!(found.origin, Origin::Quarantine, "{blob} was sent again");
    }
}

pub fn t7b_rescue_from_quarantine(world: World) {
    let (setup, _mount, old, since) = late_push(&world);
    // Issue A4: before any compaction, readers must already find the data.
    assert_clone_oracle(&world);
    setup.direct.compact().expect("compact");
    for blob in setup.blobs {
        assert!(active_holds(&setup.direct, blob), "{blob} was not rescued");
    }
    world.clock.set(since + 30 * DAY + HOUR);
    setup.direct.gc().expect("gc");
    assert!(
        old.is_disjoint(&stored(&world)),
        "expired quarantine remains"
    );
    assert_healthy(&world);
}

/// Issue A3: `gc` alone must not purge what an uncompacted push still needs.
pub fn a3_gc_keeps_needed_quarantine(world: World) {
    let (setup, _mount, old, since) = late_push(&world);
    world.clock.set(since + 40 * DAY);
    setup.direct.gc().expect("gc");
    assert!(old.is_subset(&stored(&world)), "needed data was purged");
    assert_healthy(&world);
    setup.direct.compact().expect("compact");
    for blob in setup.blobs {
        assert!(active_holds(&setup.direct, blob));
    }
    world.clock.advance(DAY);
    setup.direct.gc().expect("gc");
    assert_healthy(&world);
}
