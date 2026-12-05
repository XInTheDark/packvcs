//! Everyday git usage through the helper.

use packvcs::ids::ObjectFormat;
use packvcs::repo::InitOptions;
use packvcs::testing::oracle::assert_healthy;

use crate::support::{world, world_with};

#[test]
fn clone_push_fetch_merge_and_tag() {
    let world = world();
    let alice = world.direct("alice");
    let bob = world.direct("bob");
    world.init(&alice, InitOptions::default());
    let first = alice.work.commit_file("a.txt", b"one\n", "first");
    alice.publish(&["refs/heads/main:refs/heads/main"]);
    bob.fetch().expect("fetch");
    assert_eq!(bob.work.rev("refs/remotes/origin/main"), first);
    bob.work
        .git(&["checkout", "--quiet", "-B", "main", "origin/main"]);

    alice.work.commit_file("alice.txt", b"a\n", "alice");
    alice
        .work
        .git(&["tag", "--annotate", "--message", "v1", "v1"]);
    alice.publish(&[
        "refs/heads/main:refs/heads/main",
        "refs/tags/v1:refs/tags/v1",
    ]);
    bob.work.commit_file("bob.txt", b"b\n", "bob");
    let report = bob
        .push(&["refs/heads/main:refs/heads/main"])
        .expect("push");
    assert_eq!(report.results[0].1.as_deref(), Some("fetch first"));
    bob.fetch().expect("fetch");
    bob.work
        .git(&["merge", "--quiet", "--no-edit", "origin/main"]);
    bob.work.commit("record the merge");
    bob.publish(&["refs/heads/main:refs/heads/main"]);
    assert_healthy(&world);
    alice.compact().expect("compact");
    assert_healthy(&world);
}

#[test]
fn sha256_repositories_work_end_to_end() {
    let world = world_with(ObjectFormat::Sha256);
    let alice = world.direct("alice");
    world.init(&alice, InitOptions::default());
    let first = alice.work.commit_file("a.txt", b"one\n", "first");
    alice.publish(&["refs/heads/main:refs/heads/main"]);
    assert_eq!(assert_healthy(&world).refs["refs/heads/main"], first);
    alice.work.commit_file("b.txt", b"two\n", "second");
    alice.publish(&["refs/heads/main:refs/heads/main"]);
    alice.compact().expect("compact");
    assert_healthy(&world);
}
