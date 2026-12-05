//! `verify` must notice damage to any file the repository depends on, including
//! files this machine still holds intact copies of.

use super::verify;
use crate::meta::Manifest;
use crate::repo::InitOptions;
use crate::testing::harness::{Client, World};
use crate::testing::scenarios::support::{PUSH_MAIN, effective, noise, small_chunks};

/// Active packs and chunks, all three kinds of index layer, quarantine, and a
/// push not yet compacted.
fn busy_repository(world: &World) -> Client {
    let client = world.direct("author");
    let options = InitOptions {
        cdc: small_chunks(),
        ..InitOptions::default()
    };
    world.init(&client, options);
    client.work.commit_file("text", b"kept\n", "base");
    client.work.write("big.bin", &noise(1, 300 << 10));
    client.work.commit("a chunked file");
    client.publish(&[PUSH_MAIN]);
    client.work.git(&["checkout", "--quiet", "-b", "temp"]);
    client.work.write("gone.bin", &noise(2, 300 << 10));
    client.work.write("gone", b"doomed\n");
    client.work.commit("soon deleted");
    client.publish(&["refs/heads/temp:refs/heads/temp"]);
    client.compact().expect("compact");
    client.publish(&[":refs/heads/temp"]);
    client.compact().expect("quarantine the deleted branch");
    client.work.git(&["checkout", "--quiet", "main"]);
    client.work.write("later.bin", &noise(3, 300 << 10));
    client.work.commit("not compacted");
    client.publish(&[PUSH_MAIN]);
    client
}

fn dependencies(manifest: &Manifest, client: &Client) -> Vec<String> {
    let repo = client.open().expect("open");
    let view = repo.view(crate::repo::Guard::Reader).expect("view");
    let lists = [
        &manifest.active_packs,
        &manifest.active_chunk_packs,
        &manifest.pack_index_layers,
        &manifest.chunk_index_layers,
        &manifest.history_dag_layers,
    ];
    let quarantined = manifest.quarantine_packs.iter().map(|q| &q.file);
    let pending = view.ops.live.iter().flat_map(|o| o.op.files());
    let files: Vec<_> = lists.into_iter().flatten().chain(quarantined).collect();
    assert!(lists.iter().all(|list| !list.is_empty()), "{manifest:?}");
    assert!(!manifest.quarantine_packs.is_empty());
    files
        .into_iter()
        .chain(pending)
        .map(|f| f.path.clone())
        .collect()
}

/// The problems a warm auditor reports and what it notes as still arriving, or
/// the error that stopped it.
fn audit(auditor: &Client) -> Vec<String> {
    match auditor.open().and_then(|repo| verify(&repo)) {
        Ok(report) => report.problems.into_iter().chain(report.notes).collect(),
        Err(error) => vec![error.to_string()],
    }
}

#[test]
fn damage_to_any_dependency_is_reported() {
    let world = World::new();
    let author = busy_repository(&world);
    let auditor = world.direct("auditor");
    assert_eq!(audit(&auditor), Vec::<String>::new());
    for path in dependencies(&effective(&author), &author) {
        let original = world.drive.read(&path).expect("stored").to_vec();
        let mut flipped = original.clone();
        flipped[original.len() / 2] ^= 0x40;
        let cut = original[..original.len() - 1].to_vec();
        for (damage, bytes) in [("a flipped bit", flipped), ("a lost byte", cut)] {
            world.drive.write(&path, bytes, 0);
            let problems = audit(&auditor);
            assert!(
                problems.iter().any(|p| p.contains(&path)),
                "{damage} in {path} went unreported: {problems:?}"
            );
        }
        world.drive.remove_all(&path);
        let problems = audit(&auditor);
        assert!(
            problems.iter().any(|p| p.contains(&path)),
            "losing {path} went unnamed: {problems:?}"
        );
        world.drive.write(&path, original, 0);
    }
    assert_eq!(audit(&auditor), Vec::<String>::new());
}
