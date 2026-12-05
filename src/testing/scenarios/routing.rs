//! T8: which blobs are chunked, what editing them costs, and text delta
//! compression.

use std::collections::BTreeSet;

use super::support::*;
use crate::format::object::Storage;
use crate::format::pvk::ObjectRecord;
use crate::ids::Oid;
use crate::meta::CdcConfig;
use crate::repo::objects::RemoteObjects;
use crate::repo::{Guard, InitOptions, init};
use crate::testing::harness::{Client, World};
use crate::testing::oracle::assert_healthy;

fn located(client: &Client, blob: Oid) -> ObjectRecord {
    let repo = client.open().expect("open");
    let view = repo.view(Guard::Reader).expect("view");
    let found = view.object_catalog().locate(&repo, blob).expect("lookup");
    found
        .unwrap_or_else(|| panic!("{blob} is not stored"))
        .record
}

fn chunk_ends(client: &Client, blob: Oid) -> Vec<u64> {
    let repo = client.open().expect("open");
    let view = repo.view(Guard::Reader).expect("view");
    let catalog = view.object_catalog();
    let objects = RemoteObjects::new(&repo, &catalog);
    let found = objects.locate(blob).expect("lookup").expect("stored");
    let recipe = objects.recipe(&found).expect("recipe");
    recipe
        .chunks
        .iter()
        .scan(0, |at, c| {
            *at += c.raw_len;
            Some(*at)
        })
        .collect()
}

/// Pushes `main` and returns how many chunk bytes that uploaded.
fn chunk_bytes_of_push(world: &World, client: &Client) -> u64 {
    let before = under(world, "chunks");
    client.publish(&[PUSH_MAIN]);
    let after = under(world, "chunks");
    let new: Vec<&String> = after.difference(&before).collect();
    assert!(new.len() <= 1, "one chunk pack per push: {new:?}");
    new.iter()
        .map(|p| world.drive.read(p).expect("stored").len() as u64)
        .sum()
}

pub fn t8a_edits_to_a_large_binary(world: World) {
    let direct = world.direct("direct");
    world.init(&direct, InitOptions::default());
    let mut data = noise(11, 32 << 20);
    direct.work.commit_file("big.bin", &data, "original");
    chunk_bytes_of_push(&world, &direct);
    direct.compact().expect("compact");
    let budget = 2 * u64::from(CdcConfig::default().max_chunk_size);

    data[9_000_000] ^= 1;
    direct.work.commit_file("big.bin", &data, "one byte");
    assert!(chunk_bytes_of_push(&world, &direct) <= budget);
    direct.compact().expect("compact");

    let blob = direct.work.rev("HEAD:big.bin");
    let boundary = chunk_ends(&direct, blob)[5] as usize;
    data[boundary - 5..boundary + 5].copy_from_slice(b"0123456789");
    direct
        .work
        .commit_file("big.bin", &data, "across a boundary");
    assert!(chunk_bytes_of_push(&world, &direct) <= budget);
    let edited = direct.work.rev("HEAD:big.bin");
    assert_eq!(located(&direct, edited).storage, Storage::CdcRecipe);
    assert_healthy(&world);
}

/// Mixed CJK text whose multi-byte characters straddle every sample edge.
fn cjk(length: usize) -> Vec<u8> {
    let line = "版本控制系统保存历史记录。ファイルの履歴。\n";
    line.repeat(length / line.len() + 1).into_bytes()
}

pub fn t8a_routing(world: World) {
    let direct = world.direct("direct");
    world.init(&direct, InitOptions::default());
    direct.work.write("zeros.bin", &vec![0; 16 << 20]);
    direct.work.write("cjk.txt", &cjk(10 << 20));
    // No carriage returns, so that `text` leaves both copies byte-identical.
    let both: Vec<u8> = noise(12, 3 << 20)
        .into_iter()
        .map(|b| if b == b'\r' { 0 } else { b })
        .collect();
    direct.work.write("a.txt", &both);
    direct.work.write("b.bin", &both);
    direct
        .work
        .write(".gitattributes", b"*.txt text\n*.bin binary\n");
    direct.work.commit("sizes and attributes");
    direct.publish(&[PUSH_MAIN]);
    let storage = |path: &str| located(&direct, direct.work.rev(&format!("HEAD:{path}"))).storage;
    assert_eq!(storage("zeros.bin"), Storage::CdcRecipe);
    assert_ne!(storage("cjk.txt"), Storage::CdcRecipe, "CJK text is text");
    assert_ne!(
        storage("a.txt"),
        Storage::CdcRecipe,
        "text wins for a shared blob"
    );
    assert_healthy(&world);
    direct.compact().expect("compact");
    assert_eq!(storage("zeros.bin"), Storage::CdcRecipe);
    assert_healthy(&world);
}

/// A blob only a merge commit introduces, and a tag naming a blob directly.
pub fn t8a_merge_only_and_tagged_blobs(world: World) {
    let direct = world.direct("direct");
    world.init(&direct, InitOptions::default());
    direct.work.commit_file("base", b"0\n", "c0");
    direct.work.git(&["checkout", "--quiet", "-b", "side"]);
    direct.work.commit_file("side", b"s\n", "side");
    direct.work.git(&["checkout", "--quiet", "main"]);
    direct.work.commit_file("main", b"m\n", "main");
    direct
        .work
        .git(&["merge", "--quiet", "--no-commit", "--no-ff", "side"]);
    direct.work.write("merged.dat", &noise(13, 4 << 20));
    direct.work.commit("merge with new data");
    std::fs::write(direct.work.root.join("loose"), noise(14, 4 << 20)).expect("write");
    let tagged = direct.work.git(&["hash-object", "-w", "loose"]);
    std::fs::remove_file(direct.work.root.join("loose")).expect("remove");
    direct.work.git(&[
        "tag",
        "--annotate",
        "--message",
        "blob",
        "blob-tag",
        &tagged,
    ]);
    direct.publish(&[PUSH_MAIN, "refs/tags/blob-tag:refs/tags/blob-tag"]);
    let merged = direct.work.rev("HEAD:merged.dat");
    assert_eq!(located(&direct, merged).storage, Storage::CdcRecipe);
    let tagged: Oid = tagged.parse().expect("oid");
    assert_eq!(located(&direct, tagged).storage, Storage::CdcRecipe);
    assert_healthy(&world);
    direct.compact().expect("compact");
    assert_healthy(&world);
}

/// The hard ceiling chunks text whatever its attributes ask.
pub fn t8a_ceiling_overrides_attributes(world: World) {
    let direct = world.direct("direct");
    let options = InitOptions {
        cdc: CdcConfig {
            hard_text_ceiling: 8 << 20,
            ..CdcConfig::default()
        },
        ..InitOptions::default()
    };
    world.init(&direct, options);
    direct
        .work
        .write(".gitattributes", b"* text packvcs-chunk=false\n");
    direct.work.write("huge.log", &cjk(9 << 20));
    direct.work.write("large.log", &cjk(7 << 20));
    direct.work.commit("logs");
    direct.publish(&[PUSH_MAIN]);
    let storage = |path: &str| located(&direct, direct.work.rev(&format!("HEAD:{path}"))).storage;
    assert_eq!(storage("huge.log"), Storage::CdcRecipe);
    assert_ne!(storage("large.log"), Storage::CdcRecipe);
    assert_healthy(&world);
}

pub fn t8a_invalid_chunking_is_refused(world: World) {
    let direct = world.direct("direct");
    let bad = [
        CdcConfig {
            avg_chunk_size: 16 << 20,
            ..CdcConfig::default()
        },
        CdcConfig {
            min_chunk_size: 1 << 20,
            avg_chunk_size: 512 << 10,
            ..CdcConfig::default()
        },
    ];
    for cdc in bad {
        let options = InitOptions {
            cdc,
            ..InitOptions::default()
        };
        let backend = direct.connector.connect(&direct.env).expect("connect");
        let refused = init(&direct.env, backend, &options).err().expect("refused");
        assert_eq!(refused.exit_code(), 2, "{refused}");
    }
    assert!(world.drive.paths().is_empty());
}

/// A `package-lock.json` of about 10 MiB with one line differing per version.
fn lockfile(version: usize) -> Vec<u8> {
    let mut text = String::with_capacity(11 << 20);
    for n in 0..120_000_u64 {
        let digest = crate::ids::ContentId::of(&u64::to_le_bytes(n)).to_hex();
        let revision = if n == 60_000 { version } else { 0 };
        text.push_str(&format!(
            "\"dep-{n}\": {{\"v\": {revision}, \"sha\": \"{digest}\"}},\n"
        ));
    }
    text.into_bytes()
}

/// All but one of the versions must be stored as small deltas.
fn assert_deltas(client: &Client, blobs: &BTreeSet<Oid>) {
    let small = blobs
        .iter()
        .filter(|b| {
            let record = located(client, **b);
            assert_ne!(record.storage, Storage::CdcRecipe);
            record.compressed_size < 4 << 10
        })
        .count();
    assert!(
        small >= blobs.len() - 1,
        "only {small} of {} are deltas",
        blobs.len()
    );
}

fn commit_versions(client: &Client, mut after_each: impl FnMut()) -> BTreeSet<Oid> {
    (0..5)
        .map(|version| {
            client
                .work
                .commit_file("package-lock.json", &lockfile(version), "update");
            after_each();
            client.work.rev("HEAD:package-lock.json")
        })
        .collect()
}

pub fn t8b_deltas_within_one_push(world: World) {
    let direct = world.direct("direct");
    world.init(&direct, InitOptions::default());
    let blobs = commit_versions(&direct, || ());
    direct.publish(&[PUSH_MAIN]);
    assert!(under(&world, "chunks").is_empty());
    assert_deltas(&direct, &blobs);
    assert_healthy(&world);
}

pub fn t8b_deltas_after_compaction(world: World) {
    let direct = world.direct("direct");
    world.init(&direct, InitOptions::default());
    let blobs = commit_versions(&direct, || {
        direct.publish(&[PUSH_MAIN]);
    });
    direct.compact().expect("compact");
    assert!(under(&world, "chunks").is_empty());
    assert_deltas(&direct, &blobs);
    assert_healthy(&world);
}
