//! T12: pack counts stay logarithmic, large containers are read by authenticated
//! ranges, and one fetch produces one locked pack.

use super::support::*;
use crate::format::bytes::SharedBytes;
use crate::format::envelope::{ContainerKind, section};
use crate::format::reader::Container;
use crate::repo::{Guard, InitOptions};
use crate::testing::harness::{Client, World};
use crate::testing::oracle::assert_healthy;

pub fn t12a_geometric_bound(world: World) {
    let direct = world.direct("direct");
    world.init(&direct, InitOptions::default());
    for n in 1..=64_u64 {
        direct
            .work
            .commit_file(&format!("f{n}"), &noise(100 + n, 256 << 10), "add");
        direct.publish(&[PUSH_MAIN]);
        if n % 4 == 0 {
            direct.compact().expect("compact");
            let packs = effective(&direct).active_packs.len();
            assert!(packs <= 8, "{packs} packs after {n} pushes");
        }
    }
    assert_healthy(&world);
}

pub fn t12c_corrupt_ranged_read(world: World) {
    let direct = world.direct("direct");
    world.init(&direct, InitOptions::default());
    direct.work.commit_file("f", b"1\n", "c1");
    direct.publish(&[PUSH_MAIN]);
    let path = under(&world, "packs").into_iter().next().expect("pack");
    let mut bytes = world.drive.read(&path).expect("stored").to_vec();
    let container =
        Container::parse(SharedBytes::from(bytes.clone()), ContainerKind::Pack).expect("parse");
    let parents = container
        .sections()
        .iter()
        .find(|s| s.id == section::COMMIT_PARENTS)
        .expect("section");
    bytes[parents.offset as usize + 5] ^= 1;
    world.drive.remove_all(&path);
    world.drive.create(&path, bytes, 0);
    let reader = world.direct("reader");
    let mut repo = reader.open().expect("open");
    repo.range_threshold = 0;
    let view = repo.view(Guard::Reader).expect("view");
    let file = view.ops.live[0].op.packs[0].clone();
    let refused = repo
        .section(&file, section::COMMIT_PARENTS, Some(&view.listing))
        .unwrap_err();
    assert_eq!(refused.exit_code(), 3, "{refused}");
    assert!(
        repo.section(&file, section::PACK_OBJECT_INDEX, Some(&view.listing))
            .is_ok()
    );
}

/// A range read served from a damaged Drive duplicate falls back to the intact
/// copy.
pub fn t12e_ranged_read_past_a_damaged_duplicate(world: World) {
    let direct = world.direct("direct");
    world.init(&direct, InitOptions::default());
    direct.work.commit_file("f", b"1\n", "c1");
    direct.publish(&[PUSH_MAIN]);
    let path = under(&world, "packs").into_iter().next().expect("pack");
    let intact = world.drive.read(&path).expect("stored").to_vec();
    let mut flipped = intact.clone();
    flipped[intact.len() - 40] ^= 1;
    for damaged in [intact[..50].to_vec(), flipped] {
        world.drive.create(&path, damaged, 0);
        let reader = world.direct("reader");
        let mut repo = reader.open().expect("open");
        repo.range_threshold = 0;
        let view = repo.view(Guard::Reader).expect("view");
        let file = view.ops.live[0].op.packs[0].clone();
        repo.section(&file, section::COMMIT_PARENTS, Some(&view.listing))
            .expect("the intact copy");
        std::fs::remove_dir_all(world.directory("reader")).expect("forget the cache");
    }
}

/// Four concurrent pushes: four packs and two chunk packs, one blob both ways.
fn four_packs(world: &World) {
    let pushers: Vec<_> = (0..4)
        .map(|n| {
            let (client, mount) = stale_mount(world, &format!("p{n}"));
            client.state().expect("listing");
            (client, mount)
        })
        .collect();
    let shared = noise(60, 400 << 10);
    let plans: [(&str, &str, Vec<u8>); 4] = [
        ("x packvcs-chunk=false\n", "x", shared.clone()),
        ("*.bin binary\n", "y.bin", shared),
        ("*.bin binary\n", "z.bin", noise(61, 400 << 10)),
        ("", "small", b"small\n".to_vec()),
    ];
    for (n, ((client, mount), (attributes, path, data))) in pushers.iter().zip(plans).enumerate() {
        client.work.write(".gitattributes", attributes.as_bytes());
        client.work.write(path, &data);
        client.work.commit("data");
        client.publish(&[&format!("refs/heads/main:refs/heads/b{n}")]);
        mount.flush();
    }
    assert_eq!(under(world, "packs").len(), 4);
    assert_eq!(under(world, "chunks").len(), 2);
}

/// Fetches everything with `fetch.fsckObjects`, returning how many packs were
/// locked.
fn fetch_counting_locks(reader: &Client) -> usize {
    reader.work.git(&["config", "fetch.fsckObjects", "true"]);
    #[cfg(unix)]
    if let Some(remote) = &reader.remote {
        let output = remote
            .command(&reader.work)
            .env("GIT_TRANSPORT_HELPER_DEBUG", "1")
            .args(["fetch", "--no-tags", "origin"])
            .args(crate::testing::harness::REFSPECS)
            .output()
            .expect("git fetch");
        let log = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{log}");
        assert!(!log.contains("also locked"), "{log}");
        return log.matches("<- lock ").count();
    }
    let outcome = reader.fetch().expect("fetch");
    usize::from(outcome.lock.is_some())
}

pub fn t12d_single_lock_fetch(world: World) {
    let direct = world.direct("direct");
    let options = InitOptions {
        cdc: small_chunks(),
        mixed_clients: true,
        ..InitOptions::default()
    };
    world.init(&direct, options);
    let early = world.direct("early");
    early.work.commit_file("base", b"0\n", "c0");
    four_packs(&world);
    for reader in [world.direct("empty"), early] {
        assert_eq!(fetch_counting_locks(&reader), 1);
        let packs = reader.work.root.join(".git/objects/pack");
        let kept = std::fs::read_dir(packs)
            .expect("packs")
            .filter_map(|e| e.ok())
            .filter(|e| e.path().extension().is_some_and(|x| x == "keep"))
            .count();
        assert_eq!(kept, 0, "a .keep file leaked");
        reader.work.git(&["fsck", "--full", "--strict"]);
    }
    assert_healthy(&world);
}
