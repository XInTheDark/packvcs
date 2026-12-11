//! What pushes and fetches move: nothing the other side already has.

use super::support::*;
use crate::clock::Clock as _;
use crate::compact::{Options, Task};
use crate::fetch::{FetchRequest, fetch};
use crate::format::object::{ObjectType, Storage};
use crate::repo::catalog::Origin;
use crate::repo::objects::RemoteObjects;
use crate::repo::{Guard, InitOptions};
use crate::testing::clock::{DAY, HOUR};
use crate::testing::drive::Call;
use crate::testing::harness::{Client, World};
use crate::testing::oracle::{assert_clone_oracle, assert_healthy};

/// Pushes `main` and returns how many bytes that uploaded.
fn bytes_of_push(world: &World, client: &Client) -> u64 {
    world.drive.reset_stats();
    client.publish(&[PUSH_MAIN]);
    world.drive.stats().bytes_uploaded
}

/// Neither Git objects nor chunks of earlier pushes are sent again, although
/// nothing has been compacted.
pub fn d1_pushes_send_only_new_data(world: World) {
    let alice = world.direct("alice");
    let options = InitOptions {
        cdc: small_chunks(),
        ..InitOptions::default()
    };
    world.init(&alice, options);
    for n in 0..4 {
        let path = format!("f{n}");
        alice
            .work
            .commit_file(&path, &noise(n, 200 << 10), "add a file");
        let sent = bytes_of_push(&world, &alice);
        assert!(sent < 300 << 10, "push {n} sent {sent} bytes");
    }
    let mut big = noise(100, 1 << 20);
    alice.work.commit_file("big.bin", &big, "add a binary");
    assert!(bytes_of_push(&world, &alice) < 1_200 << 10);
    for n in 1..4_usize {
        big[n * 250_000] ^= 1;
        alice.work.commit_file("big.bin", &big, "edit it");
        let sent = bytes_of_push(&world, &alice);
        assert!(sent < 200 << 10, "edit {n} sent {sent} bytes");
    }
    // Another machine, whose cache holds none of it.
    let bob = world.direct("bob");
    bob.fetch().expect("fetch");
    bob.work
        .git(&["checkout", "--quiet", "-B", "main", "origin/main"]);
    big[10] ^= 1;
    bob.work.commit_file("big.bin", &big, "bob edits it too");
    let sent = bytes_of_push(&world, &bob);
    assert!(sent < 200 << 10, "bob sent {sent} bytes");
    assert_healthy(&world);
    alice.compact().expect("compact");
    assert_healthy(&world);
}

/// How many objects the local packs hold, counted twice if stored twice, and
/// how many distinct ones there are.
fn stored_and_distinct(client: &Client) -> (usize, usize) {
    let counts = client.work.git(&["count-objects", "-v"]);
    let stored = counts
        .lines()
        .find_map(|line| line.strip_prefix("in-pack: "))
        .and_then(|n| n.parse().ok())
        .expect("a count");
    let all = ["cat-file", "--batch-all-objects", "--batch-check"];
    (stored, client.work.git(&all).lines().count())
}

/// Compaction has rewritten everything into one pack and one chunk pack. A
/// fetch still reads little more than what is new, and installs nothing twice.
pub fn d2_fetch_after_compaction_reads_only_what_is_new(world: World) {
    let alice = world.direct("alice");
    let options = InitOptions {
        cdc: small_chunks(),
        ..InitOptions::default()
    };
    world.init(&alice, options);
    for n in 0..40 {
        alice.work.write(&format!("f{n}"), &noise(n, 200 << 10));
    }
    for n in [97, 98] {
        alice
            .work
            .write(&format!("other{n}.bin"), &noise(n, 4 << 20));
    }
    let mut big = noise(99, 4 << 20);
    alice.work.commit_file("big.bin", &big, "twenty MiB");
    alice.publish(&[PUSH_MAIN]);
    alice.compact().expect("compact");
    let bob = world.direct("bob");
    bob.fetch().expect("fetch");
    big[2 << 20] ^= 1;
    alice.work.write("small", b"new\n");
    let tip = alice.work.commit_file("big.bin", &big, "a small change");
    alice.publish(&[PUSH_MAIN]);
    let full = Options {
        full: true,
        ..Options::default()
    };
    alice.maintain(Task::Compact, &full).expect("compact");
    let mut repo = bob.open().expect("open");
    repo.range_threshold = 1 << 20;
    let view = repo.view(Guard::Reader).expect("view");
    assert_eq!(view.effective.active_packs.len(), 1);
    world.drive.reset_stats();
    let request = FetchRequest {
        wants: vec![tip],
        strict: true,
        check_connectivity: true,
        ..FetchRequest::default()
    };
    let outcome = fetch(&repo, &view, &bob.work.repo(), &request).expect("fetch");
    assert!(outcome.connected);
    let stats = world.drive.stats();
    let (packs, chunks) = (
        stats.downloaded_from("packs"),
        stats.downloaded_from("chunks"),
    );
    assert!(packs < 3 << 20, "read {packs} bytes of the pack");
    // The changed file's chunks, and none of the other two files'.
    assert!(chunks < 6 << 20, "read {chunks} bytes of the chunk pack");
    let (stored, distinct) = stored_and_distinct(&bob);
    assert_eq!(stored, distinct, "objects were installed twice");
    assert_eq!(
        bob.work.git(&["cat-file", "-t", &tip.to_string()]),
        "commit"
    );
    assert_healthy(&world);
}

/// A push leaves out objects and chunks of an unfolded push that is then
/// discarded and quarantined before the push arrives. They are still found, and
/// compaction brings them back.
pub fn d1_data_of_a_discarded_push_is_rescued(world: World) {
    let alice = world.direct("alice");
    let options = InitOptions {
        cdc: small_chunks(),
        ..mixed()
    };
    world.init(&alice, options);
    let base = alice.work.commit_file("f", b"0\n", "c0");
    alice.publish(&[PUSH_MAIN]);
    alice.compact().expect("compact");
    alice.work.write("kept", &noise(7, 200 << 10));
    let mut chunked = noise(8, 400 << 10);
    alice.work.commit_file("chunked", &chunked, "c1");
    alice.publish(&[PUSH_MAIN]);
    let (laptop, mount) = stale_mount(&world, "laptop");
    laptop.fetch().expect("fetch");
    laptop
        .work
        .git(&["checkout", "--quiet", "-B", "main", "origin/main"]);
    chunked[1000] ^= 1;
    laptop.work.commit_file("chunked", &chunked, "c2");
    laptop.publish(&[PUSH_MAIN]);
    let blob = laptop.work.rev("HEAD:kept");
    // Alice throws c1 away and compacts before the laptop's upload arrives.
    alice.publish(&[&format!("+{base}:{MAIN}")]);
    alice.compact().expect("compact");
    let since = world.clock.now();
    world.drive.reset_stats();
    mount.flush();
    let sent = world.drive.stats().bytes_uploaded;
    assert!(sent < 100 << 10, "the laptop sent {sent} bytes");
    assert_eq!(origin_of(&alice, blob), Origin::Quarantine);
    assert_clone_oracle(&world);
    alice.compact().expect("compact");
    assert_eq!(origin_of(&alice, blob), Origin::Active);
    world.clock.set(since + 30 * DAY + HOUR);
    alice.gc().expect("gc");
    assert_healthy(&world);
}

fn origin_of(client: &Client, oid: crate::ids::Oid) -> Origin {
    let repo = client.open().expect("open");
    let view = repo.view(Guard::Reader).expect("view");
    let found = view.object_catalog().locate(&repo, oid);
    found.expect("lookup").expect("held").origin
}

/// A first push of a branch `HEAD` does not name moves `HEAD` to it, so that a
/// clone checks something out. Later pushes leave `HEAD` alone.
pub fn d3_head_follows_the_first_branch(world: World) {
    let alice = world.direct("alice");
    world.init(&alice, InitOptions::default());
    alice.work.commit_file("f", b"1\n", "c1");
    alice.publish(&["refs/heads/main:refs/heads/trunk"]);
    assert_eq!(assert_healthy(&world).head, "refs/heads/trunk");
    alice.publish(&["refs/heads/main:refs/heads/other"]);
    assert_eq!(assert_healthy(&world).head, "refs/heads/trunk");
}

/// Pushes nobody compacts slow everything down, so a machine that may not
/// compact is told how to.
pub fn d4_stuck_compaction_is_explained(world: World) {
    let alice = world.direct("alice");
    let bob = world.direct("bob");
    let options = InitOptions {
        compactors: vec![alice.env.client_id.to_string()],
        ..InitOptions::default()
    };
    world.init(&alice, options);
    let repo = alice.open().expect("open");
    let eager = |p: &mut crate::meta::policy::Policy| p.compaction.auto_compact_op_threshold = 2;
    crate::admin::set_policy(&repo, eager, false).expect("policy");
    drop(repo);
    alice.compact().expect("compact");
    for n in 0..4 {
        bob.work.commit_file("f", &[n], "more");
        bob.publish(&["+refs/heads/main:refs/heads/bob"]);
    }
    // Helper processes warn on their own stderr.
    if world.git.is_none() {
        let id = alice.env.client_id.as_str();
        assert!(
            bob.warnings.contains("waiting to be compacted") && bob.warnings.contains(id),
            "{:?}",
            bob.warnings.messages()
        );
    }
    assert_healthy(&world);
}

/// In every pack a reader would use, the commits and trees come before the blobs.
fn assert_history_ahead_of_blobs(client: &Client) {
    let repo = client.open().expect("open");
    let view = repo.view(Guard::Reader).expect("view");
    let pushed = view.ops.live.iter().flat_map(|o| &o.op.packs);
    for file in view.effective.active_packs.iter().chain(pushed) {
        let records = repo.pack_index(file, None).expect("index");
        let offsets = |blobs: bool| {
            records
                .iter()
                .filter(|r| r.storage != Storage::CdcRecipe)
                .filter(move |r| (r.object_type == ObjectType::Blob) == blobs)
                .map(|r| r.data_offset)
        };
        let history = offsets(false).max().expect("a commit");
        let first_blob = offsets(true).min().expect("a blob");
        assert!(history < first_blob, "{} mixes them", file.path);
    }
}

/// A reader that walks history without wanting file contents, to plan a fetch
/// or fill a partial clone, then reads one stretch of a pack, not all over it.
pub fn d5_packs_keep_history_ahead_of_blobs(world: World) {
    let alice = world.direct("alice");
    world.init(&alice, InitOptions::default());
    for push in 0..2 {
        for n in push * 8..push * 8 + 8 {
            let path = format!("d{n}/f");
            alice
                .work
                .commit_file(&path, &noise(n, 4 << 10), "add a file");
        }
        alice.publish(&[PUSH_MAIN]);
    }
    assert_history_ahead_of_blobs(&alice);
    alice.compact().expect("compact");
    assert_history_ahead_of_blobs(&alice);
    assert_healthy(&world);
}

/// A reader that keeps coming back for more of a pack downloads all of it,
/// rather than waiting on the provider once for every part.
pub fn d6_scattered_reads_become_one_download(world: World) {
    let alice = world.direct("alice");
    world.init(&alice, InitOptions::default());
    for n in 0..12 {
        alice.work.write(&format!("f{n}"), &noise(n, 1 << 20));
    }
    alice.work.commit("twelve MiB");
    alice.publish(&[PUSH_MAIN]);
    let bob = world.direct("bob");
    let mut repo = bob.open().expect("open");
    repo.range_threshold = 8 << 20;
    let view = repo.view(Guard::Reader).expect("view");
    let pack = &view.ops.live[0].op.packs[0];
    let records = repo.pack_index(pack, None).expect("index");
    let catalog = view.object_catalog();
    let objects = RemoteObjects::new(&repo, &catalog);
    let entries = objects.entries(pack).expect("reader");
    world.drive.reset_stats();
    let blobs = records.iter().filter(|r| r.object_type == ObjectType::Blob);
    for record in blobs.step_by(2) {
        entries.entry(&repo, record.data_offset).expect("entry");
    }
    let requests = world.drive.stats().calls(Call::Get);
    assert!(requests <= 3, "{requests} requests");
    assert_healthy(&world);
}
