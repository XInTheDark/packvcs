//! B2: what ten edits to a large binary upload.

use packvcs::repo::InitOptions;
use packvcs::testing::harness::World;
use packvcs::testing::scenarios::support::{PUSH_MAIN, noise, under};

use crate::budget::{Report, mib};

const LIMIT: u64 = 8 << 20;

/// Alternates interior single bytes with ten-byte rewrites further along.
fn edit(data: &mut [u8], n: usize) {
    let at = (n * 3 + 1) << 20;
    if n.is_multiple_of(2) {
        data[at + 4_321] ^= 1;
    } else {
        // Straddles a 1 MiB boundary, near where chunk boundaries cluster.
        data[at - 5..at + 5].copy_from_slice(b"0123456789");
    }
}

pub fn b2(report: &mut Report) {
    let world = World::new();
    let client = world.direct("author");
    world.init(&client, InitOptions::default());
    let mut data = noise(2, 32 << 20);
    client.work.commit_file("big.bin", &data, "original");
    client.publish(&[PUSH_MAIN]);
    client.compact().expect("compact");
    let mut sizes = Vec::new();
    let mut files = Vec::new();
    for n in 0..10 {
        edit(&mut data, n);
        client.work.commit_file("big.bin", &data, "edit");
        let before = under(&world, "chunks");
        client.publish(&[PUSH_MAIN]);
        let new: Vec<String> = under(&world, "chunks")
            .difference(&before)
            .cloned()
            .collect();
        files.push(new.len());
        sizes.push(
            new.iter()
                .map(|p| world.drive.read(p).expect("stored").len() as u64)
                .sum::<u64>(),
        );
        // Chunks are only deduplicated against compacted data (issue B4).
        client.compact().expect("compact");
    }
    let worst = *sizes.iter().max().expect("sizes");
    sizes.sort_unstable();
    let median = (sizes[4] + sizes[5]) / 2;
    report.check(
        "B2",
        "largest chunk upload for one edit",
        mib(worst),
        worst <= LIMIT,
        "<= 8 MiB",
    );
    report.check(
        "B2",
        "median chunk upload",
        mib(median),
        median < 5 << 20,
        "< 5 MiB",
    );
    let one = files.iter().all(|n| *n == 1);
    report.check(
        "B2",
        "chunk files uploaded per push",
        format!("{files:?}"),
        one,
        "1",
    );
}
