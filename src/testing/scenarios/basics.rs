//! The ordinary life of a repository.

use super::support::noise;
use crate::repo::InitOptions;
use crate::testing::harness::World;
use crate::testing::oracle::assert_healthy;

pub fn push_compact_and_clone(world: World) {
    let alice = world.direct("alice");
    world.init(&alice, InitOptions::default());
    let first = alice.work.commit_file("a.txt", b"one\n", "first");
    alice.publish(&["refs/heads/main:refs/heads/main"]);
    assert_eq!(assert_healthy(&world).refs["refs/heads/main"], first);

    let second = alice.work.commit_file("b/c.txt", b"two\n", "second");
    alice
        .work
        .git(&["tag", "--annotate", "--message", "v1", "v1"]);
    alice.publish(&[
        "refs/heads/main:refs/heads/main",
        "refs/tags/v1:refs/tags/v1",
    ]);
    assert_healthy(&world);

    let report = alice.compact().expect("compact");
    assert_eq!(report.folded, 2);
    let state = assert_healthy(&world);
    assert_eq!(state.refs["refs/heads/main"], second);
    assert_eq!(state.head, "refs/heads/main");

    let third = alice.work.commit_file("a.txt", b"one\nthree\n", "third");
    alice.publish(&["refs/heads/main:refs/heads/main"]);
    alice.compact().expect("compact again");
    assert_eq!(assert_healthy(&world).refs["refs/heads/main"], third);
    alice.gc().expect("gc");
    assert_healthy(&world);
}

pub fn a_second_client_fetches_and_continues(world: World) {
    let alice = world.direct("alice");
    let bob = world.direct("bob");
    world.init(&alice, InitOptions::default());
    alice.work.commit_file("a.txt", b"one\n", "first");
    alice.publish(&["refs/heads/main:refs/heads/main"]);
    bob.fetch().expect("fetch");
    bob.work
        .git(&["checkout", "--quiet", "-B", "main", "origin/main"]);
    bob.work.commit_file("a.txt", b"one\nbob\n", "bob");
    bob.publish(&["refs/heads/main:refs/heads/main"]);
    let report = alice
        .push(&["refs/heads/main:refs/heads/main"])
        .expect("push");
    assert_eq!(report.results[0].1.as_deref(), Some("fetch first"));
    alice.fetch().expect("fetch");
    bob.compact().expect("compact");
    alice.fetch().expect("fetch after compaction");
    assert_healthy(&world);
}

pub fn large_binaries_are_chunked_and_survive_compaction(world: World) {
    let alice = world.direct("alice");
    world.init(&alice, InitOptions::default());
    let mut data = noise(7, 6 << 20);
    alice.work.commit_file("big.bin", &data, "big");
    alice.publish(&["refs/heads/main:refs/heads/main"]);
    assert!(world.drive.paths().iter().any(|p| p.starts_with("chunks/")));
    assert_healthy(&world);
    data[3 << 20] ^= 1;
    alice.work.commit_file("big.bin", &data, "edit");
    alice.publish(&["refs/heads/main:refs/heads/main"]);
    alice.compact().expect("compact");
    assert_healthy(&world);
}
