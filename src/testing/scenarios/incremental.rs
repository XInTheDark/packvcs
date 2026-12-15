//! Soundness and scaling tests for incremental (monotonic) compaction.

use std::collections::BTreeSet;
use std::io::Write;

use flate2::Compression;
use flate2::write::ZlibEncoder;

use super::support::*;
use crate::admin::{restore, set_policy};
use crate::compact::{Options, Task};
use crate::format::envelope::ContainerKind;
use crate::ids::{ContentId, Oid};
use crate::meta::policy::Policy;
use crate::meta::{RefUpdate, UpdateKind};
use crate::pack::objects::build_pack;
use crate::push::{Draft, submit};
use crate::repo::catalog::Origin;
use crate::repo::{Guard, InitOptions};
use crate::testing::clock::DAY;
use crate::testing::harness::{Client, World};
use crate::testing::oracle::assert_healthy;

fn structured_text(length: usize, version: usize) -> Vec<u8> {
    let mut text = Vec::with_capacity(length + 128);
    let mut n = 0u64;
    while text.len() < length {
        let digest = ContentId::of(&n.to_le_bytes()).to_hex();
        let revision = if n == 500 { version } else { 0 };
        writeln!(
            text,
            "\"entry-{n}\": {{\"rev\": {revision}, \"hash\": \"{digest}\"}},"
        )
        .expect("write");
        n += 1;
    }
    text
}

fn zlib_size(data: &[u8]) -> u64 {
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(data).expect("compress");
    encoder.finish().expect("compress").len() as u64
}

fn repack_limits(client: &Client, max_pack_size: u64, max_chunk_pack_size: u64) {
    let repo = client.open().expect("open");
    set_policy(
        &repo,
        |p: &mut Policy| {
            p.repack.max_pack_size = max_pack_size;
            p.repack.max_chunk_pack_size = max_chunk_pack_size;
        },
        false,
    )
    .expect("policy");
    drop(repo);
    client.compact().expect("fold policy");
}

fn origin_of(client: &Client, oid: Oid) -> Option<Origin> {
    let repo = client.open().expect("open");
    let view = repo.view(Guard::Reader).expect("view");
    view.object_catalog()
        .locate(&repo, oid)
        .expect("lookup")
        .map(|f| f.origin)
}

/// On a monotonic push, a cold-cache compactor leaves untouched object packs
/// and chunk packs completely unread: 0 bytes downloaded from either.
pub fn d9_incremental_compaction_skips_untouched_packs(world: World) {
    let alice = world.direct("alice");
    let options = InitOptions {
        cdc: small_chunks(),
        ..InitOptions::default()
    };
    world.init(&alice, options);
    // Keep the initial packs above the geometric roll-up ceiling so later small
    // pushes leave them untouched.
    repack_limits(&alice, 1 << 20, 1 << 20);

    alice
        .work
        .write(".gitattributes", b"bigtext packvcs-chunk=false\n");
    alice.work.write("bigtext", &noise(10, 2 << 20));
    alice.work.write("bigbin.bin", &noise(11, 2 << 20));
    alice.work.commit("seed large untouched packs");
    alice.publish(&[PUSH_MAIN]);
    alice.compact().expect("seed compact");

    let before = effective(&alice);
    assert_eq!(before.active_packs.len(), 1);
    assert_eq!(before.active_chunk_packs.len(), 1);
    let big_pack = before.active_packs[0].path.clone();
    let big_cpack = before.active_chunk_packs[0].path.clone();

    // Incremental fast-forward push touching both a text file and a chunked file.
    alice.work.write("small.txt", b"hello incremental\n");
    alice.work.write("small.bin", &noise(12, 128 << 10));
    alice.work.commit("incremental change");
    alice.publish(&[PUSH_MAIN]);

    // Compact from a brand-new machine with an empty cache.
    let bob = world.direct("bob");
    world.drive.reset_stats();
    bob.compact().expect("incremental compact on cold cache");
    let stats = world.drive.stats();
    assert_eq!(
        stats.downloaded_of(&big_pack),
        0,
        "untouched object pack was downloaded during incremental compaction"
    );
    assert_eq!(
        stats.downloaded_of(&big_cpack),
        0,
        "untouched chunk pack was downloaded during incremental compaction"
    );

    let after = effective(&bob);
    assert!(after.active_packs.iter().any(|p| p.path == big_pack));
    assert!(after.active_chunk_packs.iter().any(|p| p.path == big_cpack));
    assert_healthy(&world);
}

/// A crafted op claiming `UpdateKind::FastForward` that actually rewinds a ref
/// to an older commit in the manifest must fall back to full reachability and
/// quarantine the discarded commit.
pub fn d9_hostile_fast_forward_rewind_falls_back_to_full_prune(world: World) {
    let alice = world.direct("alice");
    world.init(&alice, InitOptions::default());
    let c1 = alice.work.commit_file("a", b"1\n", "c1");
    alice.publish(&[PUSH_MAIN]);
    alice.compact().expect("compact c1");
    let c2 = alice.work.commit_file("b", b"2\n", "c2");
    alice.publish(&[PUSH_MAIN]);
    alice.compact().expect("compact c2");

    let repo = alice.open().expect("open");
    let view = repo.view(Guard::Reader).expect("view");
    let draft = Draft {
        updates: vec![RefUpdate {
            name: MAIN.to_string(),
            old_oid: Some(c2),
            new_oid: Some(c1),
            kind: UpdateKind::FastForward,
            lease_oid: None,
        }],
        ..Draft::default()
    };
    submit(&repo, &view, draft).expect("submit crafted rewind");
    drop(repo);

    alice.compact().expect("compact crafted rewind");
    let after = effective(&alice);
    assert_eq!(after.refs[MAIN], c1);
    assert!(
        !after.quarantine_packs.is_empty(),
        "discarded commit c2 was not quarantined"
    );
    assert_eq!(origin_of(&alice, c2), Some(Origin::Quarantine));

    world.clock.advance(31 * DAY);
    alice.gc().expect("gc");
    assert_healthy(&world);
}

/// Replacing an annotated tag with a newer annotated tag whose target commit
/// descends from the old tag's commit still leaves the old tag object
/// unreachable, so compaction must not peel `old_oid` and must quarantine it.
pub fn d9_annotated_tag_replacement_quarantines_old_tag(world: World) {
    let alice = world.direct("alice");
    world.init(&alice, InitOptions::default());
    let c1 = alice.work.commit_file("f", b"1\n", "c1");
    alice.work.git(&["tag", "-a", "v1", "-m", "first tag"]);
    let t1 = alice.work.rev("refs/tags/v1");
    alice.publish(&[PUSH_MAIN, "refs/tags/v1:refs/tags/v1"]);
    alice.compact().expect("compact t1");

    let c2 = alice.work.commit_file("f", b"2\n", "c2");
    alice.work.git(&["tag", "-fa", "v1", "-m", "second tag"]);
    let t2 = alice.work.rev("refs/tags/v1");
    assert_ne!(t1, t2);

    // Pack c2 and t2 into a crafted FastForward op replacing refs/tags/v1
    // (whose incoming pack triggers geometric rollup of the pack holding t1).
    let repo = alice.open().expect("open");
    let view = repo.view(Guard::Reader).expect("view");
    let local = alice.work.repo();
    let objects = local.objects_between(&[t2], &[c1]).expect("objects");
    let scratch = repo.scratch().expect("scratch");
    let raw_pack = scratch.path().join("tag-replace.pack");
    local
        .pack_objects(
            &objects,
            crate::gitcli::PackOptions {
                window: 10,
                depth: 50,
                memory: 64 << 20,
                largest_object: 1024,
            },
            &raw_pack,
        )
        .expect("pack objects");
    let built = build_pack(
        repo.cache.staging(),
        repo.format(),
        repo.env.random().expect("rand"),
        Some(&raw_pack),
        Vec::new(),
    )
    .expect("build pack");
    let file = repo
        .upload_container(ContainerKind::Pack, built.container)
        .expect("upload pack");
    let draft = Draft {
        updates: vec![
            RefUpdate {
                name: MAIN.to_string(),
                old_oid: Some(c1),
                new_oid: Some(c2),
                kind: UpdateKind::FastForward,
                lease_oid: None,
            },
            RefUpdate {
                name: "refs/tags/v1".to_string(),
                old_oid: Some(t1),
                new_oid: Some(t2),
                kind: UpdateKind::FastForward,
                lease_oid: None,
            },
        ],
        packs: vec![file],
        ..Draft::default()
    };
    submit(&repo, &view, draft).expect("submit crafted tag ff");
    drop(repo);

    alice.compact().expect("compact tag replacement");
    let after = effective(&alice);
    assert_eq!(after.refs["refs/tags/v1"], t2);
    assert_eq!(
        origin_of(&alice, t1),
        Some(Origin::Quarantine),
        "old tag object must be quarantined, not left active"
    );
    world.clock.advance(31 * DAY);
    alice.gc().expect("gc");
    assert_healthy(&world);
}

/// A hostile push pack containing an unreferenced commit with a missing tree
/// must never leak that broken commit into active packs during incremental
/// compaction.
pub fn d9_hostile_unreferenced_broken_object_in_incoming_pack(world: World) {
    let alice = world.direct("alice");
    world.init(&alice, InitOptions::default());
    let c0 = alice.work.commit_file("a", b"0\n", "c0");
    alice.publish(&[PUSH_MAIN]);
    alice.compact().expect("compact c0");

    let c1 = alice.work.commit_file("b", b"1\n", "c1");
    // Synthesize a broken commit object whose tree OID does not exist anywhere.
    let missing_tree = "de".repeat(world.format.oid_len());
    let broken_body = format!(
        "tree {missing_tree}\nauthor A <a@example.com> 1000 +0000\n\
         committer A <a@example.com> 1000 +0000\n\njunk\n"
    );
    let broken_file = world.directory("broken-commit");
    std::fs::write(&broken_file, broken_body.as_bytes()).expect("write broken commit");
    let broken_oid: Oid = alice
        .work
        .git(&[
            "hash-object",
            "-t",
            "commit",
            "-w",
            broken_file.to_str().expect("utf8 path"),
        ])
        .parse()
        .expect("broken commit oid");

    // Build an incoming pack holding c1's valid objects PLUS the broken commit.
    let repo = alice.open().expect("open");
    let view = repo.view(Guard::Reader).expect("view");
    let local = alice.work.repo();
    let mut objects = local.objects_between(&[c1], &[c0]).expect("objects");
    objects.push((broken_oid, Vec::new()));
    let scratch = repo.scratch().expect("scratch");
    let raw_pack = scratch.path().join("hostile.pack");
    local
        .pack_objects(
            &objects,
            crate::gitcli::PackOptions {
                window: 10,
                depth: 50,
                memory: 64 << 20,
                largest_object: 1024,
            },
            &raw_pack,
        )
        .expect("pack objects");
    let built = build_pack(
        repo.cache.staging(),
        repo.format(),
        repo.env.random().expect("rand"),
        Some(&raw_pack),
        Vec::new(),
    )
    .expect("build pack");
    let file = repo
        .upload_container(ContainerKind::Pack, built.container)
        .expect("upload pack");
    let draft = Draft {
        updates: vec![RefUpdate {
            name: MAIN.to_string(),
            old_oid: Some(c0),
            new_oid: Some(c1),
            kind: UpdateKind::FastForward,
            lease_oid: None,
        }],
        packs: vec![file],
        ..Draft::default()
    };
    submit(&repo, &view, draft).expect("submit hostile op");
    drop(repo);

    alice.compact().expect("incremental compact");
    assert_eq!(
        origin_of(&alice, broken_oid),
        Some(Origin::Quarantine),
        "broken unreferenced object must be quarantined, never admitted to active packs"
    );
    assert_healthy(&world);
    world.clock.advance(31 * DAY);
    alice.gc().expect("gc");
    assert_eq!(origin_of(&alice, broken_oid), None);
    assert_healthy(&world);
}

/// Rolling up an existing pack with new pushes on the incremental path must
/// still supply filename hints from the chosen pack's trees so `pack-objects`
/// delta-compresses versions of the same file even with >50 decoy blobs.
pub fn d9_incremental_rollup_preserves_delta_hints_across_packs(world: World) {
    let alice = world.direct("alice");
    world.init(&alice, InitOptions::default());

    let mut blobs = BTreeSet::new();
    for version in 0..3 {
        alice.work.commit_file(
            "manifest.json",
            &structured_text(256 << 10, version),
            "edit",
        );
        blobs.insert(alice.work.rev("HEAD:manifest.json"));
        alice.publish(&[PUSH_MAIN]);
    }
    alice.compact().expect("compact first tier");

    // Add 60 unrelated blobs of similar size so a missing filename hint would
    // separate old and new versions of manifest.json past delta window = 50.
    for decoy in 0..60_u64 {
        alice.work.write(
            &format!("decoy-{decoy:02}.dat"),
            &noise(500 + decoy, 4 << 10),
        );
    }
    alice.work.commit("decoys");
    alice.publish(&[PUSH_MAIN]);

    for version in 3..6 {
        alice.work.commit_file(
            "manifest.json",
            &structured_text(256 << 10, version),
            "edit",
        );
        blobs.insert(alice.work.rev("HEAD:manifest.json"));
        alice.publish(&[PUSH_MAIN]);
    }
    // Geometric rollup merges the first tier with these pushes incrementally.
    alice.compact().expect("incremental rollup");

    let repo = alice.open().expect("open");
    let view = repo.view(Guard::Reader).expect("view");
    assert_eq!(view.effective.active_packs.len(), 1);
    let catalog = view.object_catalog();
    let total: u64 = blobs
        .iter()
        .map(|b| {
            catalog
                .locate(&repo, *b)
                .expect("lookup")
                .expect("held")
                .record
                .compressed_size
        })
        .sum();
    let single = zlib_size(&structured_text(256 << 10, 0));
    assert!(
        total <= single * 135 / 100,
        "6 versions stored as {total} bytes vs single {single} bytes (delta hints lost?)"
    );
    assert_healthy(&world);
}

/// Restoring a deleted branch (with both a text file and a chunked binary)
/// rescues its objects and chunks out of quarantine without downloading
/// untouched packs.
pub fn d9_restore_rescues_text_and_chunks_without_reading_untouched_packs(world: World) {
    let alice = world.direct("alice");
    let options = InitOptions {
        cdc: small_chunks(),
        ..InitOptions::default()
    };
    world.init(&alice, options);
    alice.work.commit_file("base.txt", b"base\n", "base");
    alice.work.git(&["checkout", "--quiet", "-b", "temp"]);
    alice.work.write("secret.txt", b"precious text\n");
    alice.work.write("secret.bin", &noise(70, 512 << 10));
    let doomed = alice.work.commit("temp work");
    let text_blob = alice.work.rev("HEAD:secret.txt");
    let bin_blob = alice.work.rev("HEAD:secret.bin");
    alice.publish(&[PUSH_MAIN, "refs/heads/temp:refs/heads/temp"]);
    alice.compact().expect("compact temp");

    // Delete temp and compact so both blobs live only in quarantine.
    alice.publish(&[":refs/heads/temp"]);
    alice.compact().expect("quarantine temp");
    assert_eq!(origin_of(&alice, text_blob), Some(Origin::Quarantine));
    assert_eq!(origin_of(&alice, bin_blob), Some(Origin::Quarantine));

    // Add large packs above max_pack_size / max_chunk_pack_size so they stay untouched.
    repack_limits(&alice, 1 << 20, 1 << 20);
    alice.work.git(&["checkout", "--quiet", "main"]);
    alice
        .work
        .write(".gitattributes", b"anchor.txt packvcs-chunk=false\n");
    alice.work.write("anchor.txt", &noise(71, 2 << 20));
    alice.work.write("anchor.bin", &noise(72, 2 << 20));
    alice.work.commit("anchor");
    alice.publish(&[PUSH_MAIN]);
    alice.compact().expect("compact anchor");

    let before = effective(&alice);
    let big_pack = before
        .active_packs
        .iter()
        .max_by_key(|f| f.file_size)
        .expect("big pack")
        .path
        .clone();
    let big_cpack = before
        .active_chunk_packs
        .iter()
        .max_by_key(|f| f.file_size)
        .expect("big cpack")
        .path
        .clone();

    // Restore from quarantine, then compact from a cold-cache second machine.
    let repo = alice.open().expect("open");
    restore(&repo, doomed, "refs/heads/restored").expect("restore");
    drop(repo);

    let bob = world.direct("bob");
    world.drive.reset_stats();
    bob.compact().expect("incremental rescue compact");
    let stats = world.drive.stats();
    assert_eq!(
        stats.downloaded_of(&big_pack),
        0,
        "untouched object pack was downloaded during restore compaction"
    );
    assert_eq!(
        stats.downloaded_of(&big_cpack),
        0,
        "untouched chunk pack was downloaded during restore compaction"
    );
    assert_eq!(origin_of(&bob, text_blob), Some(Origin::Active));
    assert_eq!(origin_of(&bob, bin_blob), Some(Origin::Active));

    world.clock.advance(31 * DAY);
    bob.gc().expect("purge old quarantine");
    assert_healthy(&world);
}

/// When a multi-pack `pidx` layer covers both a chosen pack and an untouched
/// pack, incremental compaction must still recognize objects held by the
/// untouched pack without duplicating or losing anything.
pub fn d9_incremental_straddling_index_layer_after_fork(world: World) {
    let first = world.direct("first");
    let second = world.direct("second");
    world.init(&first, InitOptions::default());
    repack_limits(&first, 1 << 20, 1 << 20);

    // Pack A (big) + Pack B (small) sealed into two manifests that fork and merge.
    first
        .work
        .write(".gitattributes", b"big packvcs-chunk=false\n");
    first.work.write("big", &noise(90, 2 << 20));
    first.work.commit("big");
    first.publish(&[PUSH_MAIN]);
    first.compact().expect("compact big");

    // Fork: hide newest manifest while `second` creates a competing branch + pack.
    let big_manifest = under(&world, "manifests")
        .into_iter()
        .max()
        .expect("manifest");
    let tip_a = first.work.commit_file("a.txt", b"a\n", "a");
    first.publish(&[PUSH_MAIN]);
    first.compact().expect("first compacts a");
    let latest_first = under(&world, "manifests")
        .into_iter()
        .find(|m| m != &big_manifest && m.contains("m_000000000003"))
        .unwrap_or_else(|| under(&world, "manifests").into_iter().max().expect("m"));
    let hidden = world.drive.take(&latest_first);

    second.fetch().expect("fetch");
    branch_at(&second, "other", first.work.rev("HEAD~1"));
    second.work.commit_file("b.txt", b"b\n", "b");
    second.publish(&["refs/heads/other:refs/heads/other"]);
    second
        .maintain(Task::Compact, &Options::default())
        .expect("second compacts other");
    world.drive.put_back(hidden);

    // Seal the fork (Full Path) so both packs are active; then push incrementally
    // so only the small packs roll up while the big pack stays untouched.
    let third = world.direct("third");
    third.compact().expect("seal fork");

    first.work.commit_file("c.txt", b"c\n", "c");
    let tip_c = first.work.rev("HEAD");
    first.publish(&[PUSH_MAIN]);
    third.compact().expect("incremental after fork");

    let state = assert_healthy(&world);
    assert_eq!(state.refs[MAIN], tip_c);
    assert_ne!(tip_a, tip_c);
}
