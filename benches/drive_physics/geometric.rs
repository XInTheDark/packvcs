//! B4: a hundred pushes with periodic compaction.

use std::collections::BTreeSet;

use packvcs::meta::Manifest;
use packvcs::repo::InitOptions;
use packvcs::testing::harness::{Client, World};
use packvcs::testing::scenarios::support::{PUSH_MAIN, effective, noise};

use crate::budget::{Report, mib};

const FILES: u64 = 256;
const FILE_SIZE: usize = 4 << 10;

/// One push of 1 MiB spread over many files, so that indexes have weight.
fn push_batch(client: &Client, n: u64) {
    for file in 0..FILES {
        let path = format!("batch{n}/f{file}");
        client
            .work
            .write(&path, &noise(n * FILES + file, FILE_SIZE));
    }
    client.work.commit("batch");
    client.publish(&[PUSH_MAIN]);
}

fn paths(manifest: &Manifest) -> BTreeSet<String> {
    manifest
        .active_packs
        .iter()
        .map(|f| f.path.clone())
        .collect()
}

/// Index bytes this compaction wrote, as a share of all index bytes, if it left
/// every earlier pack alone.
fn incremental_share(before: &Manifest, after: &Manifest) -> Option<f64> {
    if !paths(before).is_subset(&paths(after)) {
        return None;
    }
    let old: BTreeSet<&str> = before
        .pack_index_layers
        .iter()
        .map(|f| f.path.as_str())
        .collect();
    let written: u64 = after
        .pack_index_layers
        .iter()
        .filter(|f| !old.contains(f.path.as_str()))
        .map(|f| f.file_size)
        .sum();
    let all: u64 = after.pack_index_layers.iter().map(|f| f.file_size).sum();
    Some(written as f64 / all as f64)
}

pub fn b4(report: &mut Report) {
    let world = World::new();
    let client = world.direct("author");
    world.init(&client, InitOptions::default());
    let mut compaction_uploads = 0;
    let mut most_packs = 0;
    let mut shares = Vec::new();
    for n in 1..=100 {
        push_batch(&client, n);
        if n % 4 == 0 {
            let before = effective(&client);
            world.drive.reset_stats();
            client.compact().expect("compact");
            compaction_uploads += world.drive.stats().bytes_uploaded;
            let after = effective(&client);
            most_packs = most_packs.max(after.active_packs.len());
            if n > 80 {
                shares.extend(incremental_share(&before, &after));
            }
        }
    }
    let unique = 100 * FILES * FILE_SIZE as u64;
    let amplification = compaction_uploads as f64 / unique as f64;
    report.check(
        "B4",
        "most active packs after a compaction",
        most_packs,
        most_packs <= 9,
        "<= 9",
    );
    let worst = shares.iter().copied().fold(0.0, f64::max);
    report.check(
        "B4",
        "index share written by a non-cascading compaction",
        format!("{:.1}% (of {})", worst * 100.0, shares.len()),
        !shares.is_empty() && worst < 0.05,
        "< 5%",
    );
    report.note(
        "B4",
        "bytes uploaded by all compactions",
        mib(compaction_uploads),
    );
    report.check(
        "B4",
        "cumulative compaction upload / unique data",
        format!("{amplification:.2}x"),
        amplification <= 10.0,
        "<= 10x",
    );
}
