//! B3: delta compression of a large text file, and `pack-objects` memory.

use std::collections::BTreeSet;
use std::io::Write;
use std::path::Path;
use std::process::Command;

use flate2::Compression;
use flate2::write::ZlibEncoder;
use packvcs::ids::{ContentId, Oid};
use packvcs::repo::{Guard, InitOptions};
use packvcs::testing::harness::{Client, World};
use packvcs::testing::scenarios::support::PUSH_MAIN;

use crate::budget::{Report, mib};

/// Marks the process that packs the 100 MiB blob under measurement.
pub const CHILD: &str = "--pack-large-text";
const RSS_LIMIT: u64 = 512 << 20;

/// Roughly `length` bytes of distinct lock-file-like lines, one line varying.
fn lockfile(length: usize, version: usize) -> Vec<u8> {
    let mut text = Vec::with_capacity(length + 128);
    let mut n = 0u64;
    while text.len() < length {
        let digest = ContentId::of(&n.to_le_bytes()).to_hex();
        let revision = if n == 5_000 { version } else { 0 };
        writeln!(
            text,
            "\"dep-{n}\": {{\"v\": {revision}, \"sha\": \"{digest}\"}},"
        )
        .expect("write");
        n += 1;
    }
    text
}

fn zlib_length(data: &[u8]) -> u64 {
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(data).expect("compress");
    encoder.finish().expect("compress").len() as u64
}

fn stored_sizes(client: &Client, blobs: &BTreeSet<Oid>) -> Vec<u64> {
    let repo = client.open().expect("open");
    let view = repo.view(Guard::Reader).expect("view");
    let catalog = view.object_catalog();
    blobs
        .iter()
        .map(|b| {
            catalog
                .locate(&repo, *b)
                .expect("lookup")
                .expect("held")
                .record
                .compressed_size
        })
        .collect()
}

pub fn b3(report: &mut Report) {
    let world = World::new();
    let client = world.direct("author");
    world.init(&client, InitOptions::default());
    let blobs: BTreeSet<Oid> = (0..10)
        .map(|version| {
            let text = lockfile(10 << 20, version);
            client
                .work
                .commit_file("package-lock.json", &text, "update");
            client.publish(&[PUSH_MAIN]);
            client.work.rev("HEAD:package-lock.json")
        })
        .collect();
    client.compact().expect("compact");
    let sizes = stored_sizes(&client, &blobs);
    let total: u64 = sizes.iter().sum();
    let single = zlib_length(&lockfile(10 << 20, 0));
    let ratio = total as f64 / single as f64;
    report.note("B3", "one version, zlib compressed", mib(single));
    report.check(
        "B3",
        "ten versions stored / one compressed",
        format!("{ratio:.3}"),
        ratio <= 1.15,
        "<= 1.15",
    );
    let small = sizes.iter().filter(|s| **s < 4 << 10).count();
    report.check(
        "B3",
        "versions stored as deltas under 4 KiB",
        small,
        small >= 9,
        ">= 9 of 10",
    );
    match peak_pack_objects_memory(1) {
        Some(peak) => report.check(
            "B3",
            "pack-objects peak RSS, 100 MiB text blob",
            mib(peak),
            peak < RSS_LIMIT,
            "< 512 MiB",
        ),
        None => report.check(
            "B3",
            "pack-objects peak RSS, 100 MiB text blob",
            "unmeasured",
            false,
            "< 512 MiB",
        ),
    }
    // Delta search between revisions must hold both, whatever the window.
    if let Some(peak) = peak_pack_objects_memory(2) {
        report.note("B3", "peak RSS with two 100 MiB revisions", mib(peak));
    }
}

/// Re-runs this program with a `git` wrapper that records each `pack-objects`.
fn peak_pack_objects_memory(revisions: usize) -> Option<u64> {
    let directory = tempfile::tempdir().ok()?;
    let log = directory.path().join("rss");
    let wrapper = directory.path().join("git-measured");
    let flag = if cfg!(target_os = "macos") {
        "-l"
    } else {
        "-v"
    };
    let script = format!(
        "#!/bin/sh\nfor a in \"$@\"; do\n  if [ \"$a\" = pack-objects ]; then\n    \
         exec /usr/bin/time {flag} -o '{}'.$$ git \"$@\"\n  fi\ndone\nexec git \"$@\"\n",
        log.display()
    );
    std::fs::write(&wrapper, script).ok()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755)).ok()?;
    }
    let status = Command::new(std::env::current_exe().ok()?)
        .arg(CHILD)
        .arg(revisions.to_string())
        .env("PACKVCS_GIT", &wrapper)
        .status()
        .ok()?;
    status
        .success()
        .then(|| largest_rss(directory.path()))
        .flatten()
}

fn largest_rss(directory: &Path) -> Option<u64> {
    std::fs::read_dir(directory)
        .ok()?
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().starts_with("rss."))
        .filter_map(|e| std::fs::read_to_string(e.path()).ok())
        .filter_map(|text| parse_rss(&text))
        .max()
}

fn parse_rss(text: &str) -> Option<u64> {
    let line = text
        .lines()
        .find(|l| l.to_ascii_lowercase().contains("maximum resident set size"))?;
    let number: u64 = line
        .split(|c: char| !c.is_ascii_digit())
        .rfind(|s| !s.is_empty())?
        .parse()
        .ok()?;
    // GNU time reports kilobytes, BSD time bytes.
    Some(if cfg!(target_os = "macos") {
        number
    } else {
        number * 1024
    })
}

pub fn pack_a_large_text_blob(arguments: &[String]) {
    let revisions: usize = arguments[0].parse().expect("a revision count");
    let world = World::new();
    let client = world.direct("author");
    world.init(&client, InitOptions::default());
    for version in 0..revisions {
        client
            .work
            .commit_file("huge.json", &lockfile(100 << 20, version), "huge");
    }
    client.publish(&[PUSH_MAIN]);
    client.compact().expect("compact");
}
