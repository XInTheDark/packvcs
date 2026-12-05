//! T11: reachability across untouched and repacked packs, with one blob stored
//! both ways.

use super::support::*;
use crate::admin::set_policy;
use crate::format::object::Storage;
use crate::ids::Oid;
use crate::meta::policy::Policy;
use crate::repo::{Guard, InitOptions};
use crate::testing::clock::DAY;
use crate::testing::harness::{Client, World};
use crate::testing::oracle::assert_healthy;

fn repack(client: &Client, factor: u64, max_pack_size: u64) {
    let change = |p: &mut Policy| {
        p.repack.geometric_factor = factor;
        p.repack.max_pack_size = max_pack_size;
    };
    let repo = client.open().expect("open");
    set_policy(&repo, change, false).expect("policy");
}

/// The files of the first commit, optionally under a directory.
fn first_files(client: &Client, prefix: &str) {
    client.work.write(
        &format!("{prefix}.gitattributes"),
        b"b1 packvcs-chunk=false\n",
    );
    client
        .work
        .write(&format!("{prefix}b1"), &noise(31, 400 << 10));
    for n in 2..=10 {
        client
            .work
            .write(&format!("{prefix}b{n}"), &noise(31 + n, 30 << 10));
    }
}

/// Copies of `blob` in the active packs, with how each stores it.
fn representations(client: &Client, blob: Oid) -> Vec<(String, Storage)> {
    let repo = client.open().expect("open");
    let view = repo.view(Guard::Reader).expect("view");
    view.effective
        .active_packs
        .iter()
        .flat_map(|pack| {
            let records = repo.pack_index(pack, Some(&view.listing)).expect("index");
            records
                .iter()
                .filter(|r| r.oid == blob)
                .map(|r| (pack.path.clone(), r.storage))
                .collect::<Vec<_>>()
        })
        .collect()
}

/// A second commit reusing the first tree, in a pack of its own beside `small`.
fn add_big_pack(direct: &Client, first_tree: Oid, small: &str) -> String {
    repack(direct, 2, 100 << 10);
    first_files(direct, "copy/");
    direct.work.write(
        ".gitattributes",
        b"b1 packvcs-chunk=false\nbig packvcs-chunk=false\n",
    );
    direct.work.write("big", &noise(50, 6 << 20));
    direct.work.commit("c2");
    assert_eq!(
        direct.work.rev("HEAD:copy"),
        first_tree,
        "the tree is reused"
    );
    direct.publish(&[PUSH_MAIN]);
    direct.compact().expect("compact");
    let active = effective(direct).active_packs;
    assert_eq!(active.len(), 2, "the small pack stays apart: {active:?}");
    let big = active.iter().find(|p| p.path != small).expect("big");
    big.path.clone()
}

pub fn t11_cross_tier(world: World) {
    let direct = world.direct("direct");
    let options = InitOptions {
        cdc: small_chunks(),
        mixed_clients: true,
        ..InitOptions::default()
    };
    world.init(&direct, options);
    let (blind, mount) = stale_mount(&world, "blind");
    blind.state().expect("a listing from before everything");

    first_files(&direct, "");
    direct.work.commit("c1");
    let first_tree = direct.work.rev("HEAD^{tree}");
    let blob = direct.work.rev("HEAD:b1");
    direct.publish(&[PUSH_MAIN]);
    direct.compact().expect("compact");
    let small = effective(&direct).active_packs[0].path.clone();

    let big = add_big_pack(&direct, first_tree, &small);

    blind.work.write(".gitattributes", b"*.bin binary\n");
    blind.work.write("dup.bin", &noise(31, 400 << 10));
    blind.work.commit("the same blob, chunked");
    blind.publish(&["refs/heads/main:refs/heads/other"]);
    mount.flush();
    repack(&direct, 1_000, 2 << 20);
    direct.compact().expect("repack the small packs");

    let after = effective(&direct);
    assert!(
        after.active_packs.iter().any(|p| p.path == big),
        "the big pack moved"
    );
    assert!(!after.active_packs.iter().any(|p| p.path == small));
    let copies = representations(&direct, blob);
    assert_eq!(copies.len(), 1, "{copies:?}");
    assert_ne!(copies[0].1, Storage::CdcRecipe, "the git copy is preferred");
    assert_healthy(&world);
    world.clock.advance(31 * DAY);
    direct.gc().expect("purge");
    assert_healthy(&world);
}
