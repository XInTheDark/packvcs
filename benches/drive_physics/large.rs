//! B1, B5 and B6: what common operations cost on a large repository: 50,000
//! commits, 10,000 files and 500 MiB of data.

use std::io::{BufWriter, Write};
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Instant;

use packvcs::cdc::sample::is_text;
use packvcs::ids::{ObjectFormat, Oid};
use packvcs::repo::InitOptions;
use packvcs::testing::drive::Call;
use packvcs::testing::harness::{Client, Scratch, World};
use packvcs::testing::scenarios::support::{
    PUSH_MAIN, branch_at, mixed, noise, stale_mount, under,
};

use crate::budget::{Report, mib, millis};

const COMMITS: u64 = 50_000;
const FILES: u64 = 10_000;
const BLOBS: u64 = 500;

fn data(out: &mut impl Write, bytes: &[u8]) {
    writeln!(out, "data {}", bytes.len()).expect("stream");
    out.write_all(bytes).expect("stream");
    writeln!(out).expect("stream");
}

fn commit_header(out: &mut impl Write, n: u64) {
    writeln!(out, "commit refs/heads/main").expect("stream");
    writeln!(
        out,
        "committer C <c@example.invalid> {} +0000",
        1_800_000_000 + n
    )
    .expect("stream");
    data(out, format!("commit {n}").as_bytes());
}

fn file(out: &mut impl Write, path: &str, bytes: &[u8]) {
    writeln!(out, "M 100644 inline {path}").expect("stream");
    data(out, bytes);
}

fn name(n: u64) -> String {
    format!("src/d{:02}/f{n:05}", n % 100)
}

/// Writes the history with `git fast-import`.
fn generate(work: &Scratch) {
    let mut child = work
        .command()
        .args(["fast-import", "--quiet"])
        .stdin(Stdio::piped())
        .spawn()
        .expect("fast-import");
    let mut out = BufWriter::new(child.stdin.take().expect("pipe"));
    commit_header(&mut out, 0);
    for n in 0..FILES {
        file(&mut out, &name(n), format!("file {n}\n").as_bytes());
    }
    for n in 0..BLOBS {
        // Under the chunking threshold, so these stay in Git packs.
        file(
            &mut out,
            &format!("assets/a{n}"),
            &noise(10_000 + n, 1 << 20),
        );
    }
    for n in 1..COMMITS {
        commit_header(&mut out, n);
        let target = (n * 7) % FILES;
        file(
            &mut out,
            &name(target),
            format!("file {target} at {n}\n").as_bytes(),
        );
    }
    drop(out);
    assert!(child.wait().expect("fast-import").success());
    work.git(&["reset", "--quiet", "--hard", "main"]);
}

struct Large {
    world: World,
    author: Client,
}

fn build(report: &Report) -> Large {
    let helper = PathBuf::from(env!("CARGO_BIN_EXE_git-remote-packvcs"));
    let world = World::over_git(helper.parent().expect("binaries"), ObjectFormat::Sha1);
    let mut author = world.direct("author");
    // The author drives the library directly; the reader uses real git.
    author.remote = None;
    let started = Instant::now();
    generate(&author.work);
    report.note(
        "--",
        "generated the large repository in",
        millis(started.elapsed()),
    );
    world.init(&author, InitOptions::default());
    let started = Instant::now();
    author.publish(&[PUSH_MAIN]);
    report.note("--", "first push", millis(started.elapsed()));
    let started = Instant::now();
    author.compact().expect("compact");
    report.note("--", "first compaction", millis(started.elapsed()));
    Large { world, author }
}

fn modify_ten_files(work: &Scratch, round: u64) {
    for n in 0..10 {
        work.write(
            &name(n * 997),
            &noise(round * 100 + n, 1_024)
                .iter()
                .map(|b| b'a' + b % 26)
                .collect::<Vec<_>>()
                .repeat(2),
        );
    }
    work.commit("modify ten files");
}

fn b1(report: &mut Report, large: &Large) {
    let author = &large.author;
    modify_ten_files(&author.work, 1);
    large.world.drive.reset_stats();
    let started = Instant::now();
    author.publish(&[PUSH_MAIN]);
    let elapsed = started.elapsed();
    let stats = large.world.drive.stats();
    let reads = stats.calls(Call::List) + stats.calls(Call::Stat);
    let puts = stats.calls(Call::Put);
    report.check(
        "B1",
        "list and stat calls, small push",
        reads,
        reads <= 6,
        "<= 6",
    );
    report.check("B1", "uploads, small push", puts, puts <= 2, "<= 2");
    report.check(
        "B1",
        "local time, small push",
        millis(elapsed),
        elapsed.as_millis() < 200,
        "< 200 ms",
    );
}

/// The same with a new binary, which also needs its path looked up.
fn b1_binary(report: &mut Report, large: &Large) {
    let author = &large.author;
    let binary = noise(77, 4 << 20);
    assert!(!is_text(&mut binary.as_slice(), binary.len() as u64).expect("sample"));
    author.work.commit_file("new.bin", &binary, "a new binary");
    let started = Instant::now();
    let listed = author.work.git(&[
        "log",
        "--raw",
        "--root",
        "--diff-merges=first-parent",
        "--no-abbrev",
        "--no-renames",
        "--format=%H",
        "HEAD",
        "--not",
        "HEAD~1",
    ]);
    let lookup = started.elapsed();
    assert!(listed.contains("new.bin"));
    large.world.drive.reset_stats();
    author.publish(&[PUSH_MAIN]);
    let puts = large.world.drive.stats().calls(Call::Put);
    report.check(
        "B1",
        "path lookup for one new large blob",
        millis(lookup),
        lookup.as_millis() < 100,
        "< 100 ms",
    );
    report.check(
        "B1",
        "uploads with a new binary (issue B2)",
        puts,
        puts <= 3,
        "<= 3",
    );
}

fn b5_quiet(report: &mut Report, large: &Large) {
    large.author.compact().expect("compact");
    modify_ten_files(&large.author.work, 2);
    large.author.publish(&[PUSH_MAIN]);
    let reader = large.world.direct("lister");
    large.world.drive.reset_stats();
    reader.state().expect("list");
    let stats = large.world.drive.stats();
    let lists = stats.calls(Call::List);
    let wall = stats.simulated_wall_time();
    let packs = stats.downloaded_from("packs");
    report.check(
        "B5",
        "pack bytes downloaded by list, one head",
        packs,
        packs == 0,
        "0",
    );
    report.check("B5", "list calls", lists, lists <= 5, "<= 5");
    report.note("B5", "all calls", stats.total_calls());
    report.check(
        "B5",
        "simulated Drive time for list",
        millis(wall),
        wall.as_millis() < 1_500,
        "< 1500 ms",
    );
}

/// A clone that already has everything but the push about to happen.
fn up_to_date_reader(large: &Large) -> (Client, Oid) {
    let reader = large.world.direct("fetcher");
    let source = large.author.work.root.display().to_string();
    reader.work.git(&[
        "fetch",
        "--quiet",
        &source,
        "+refs/heads/main:refs/remotes/origin/main",
    ]);
    let old = reader.work.rev("refs/remotes/origin/main");
    (reader, old)
}

/// Publishes one small commit and returns the size of the pack it added.
fn publish_increment(large: &Large) -> u64 {
    let world = &large.world;
    large
        .author
        .work
        .commit_file("incremental", &noise(88, 50 << 10), "fifty kilobytes");
    let before = under(world, "packs");
    large.author.publish(&[PUSH_MAIN]);
    under(world, "packs")
        .difference(&before)
        .map(|p| world.drive.read(p).expect("stored").len() as u64)
        .sum()
}

/// Fetches with real `git`, returning the helper's trace.
fn traced_fetch(reader: &Client) -> String {
    let remote = reader.remote.as_ref().expect("git mode");
    let output = remote
        .command(&reader.work)
        .env("GIT_TRANSPORT_HELPER_DEBUG", "1")
        .args(["fetch", "--no-tags", "origin"])
        .output()
        .expect("git fetch");
    let log = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(output.status.success(), "{log}");
    log
}

fn keep_files(reader: &Client) -> usize {
    std::fs::read_dir(reader.work.root.join(".git/objects/pack"))
        .expect("pack directory")
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().ends_with(".keep"))
        .count()
}

fn b6(report: &mut Report, large: &Large) {
    let (reader, old) = up_to_date_reader(large);
    let new = publish_increment(large);
    large.world.drive.reset_stats();
    let log = traced_fetch(&reader);
    let downloaded = large.world.drive.stats().downloaded_from("packs");
    let tip = reader.work.rev("refs/remotes/origin/main");
    let started = Instant::now();
    reader.work.git(&[
        "rev-list",
        "--objects",
        "--quiet",
        &tip.to_string(),
        "--not",
        &old.to_string(),
    ]);
    let check = started.elapsed();
    let within = downloaded as f64 <= new as f64 * 1.05;
    report.check(
        "B6",
        "pack bytes downloaded / new pack",
        format!("{downloaded} / {new}"),
        within,
        "<= 1.05x",
    );
    report.check(
        "B6",
        "connectivity check",
        millis(check),
        check.as_millis() < 100,
        "< 100 ms",
    );
    let (locks, kept) = (log.matches("<- lock ").count(), keep_files(&reader));
    report.check(
        "B6",
        "lock files reported, left behind",
        format!("{locks}, {kept}"),
        locks == 1 && kept == 0,
        "1, 0",
    );
}

pub fn on_a_large_repository(report: &mut Report, selected: &dyn Fn(&str) -> bool) {
    let large = build(report);
    if selected("B1") {
        b1(report, &large);
        b1_binary(report, &large);
    }
    if selected("B5") {
        b5_quiet(report, &large);
    }
    if selected("B6") {
        b6(report, &large);
    }
}

pub fn b5_divergent_heads(report: &mut Report) {
    let world = World::new();
    let author = world.direct("author");
    world.init(&author, mixed());
    for n in 0..100 {
        author
            .work
            .write(&format!("a{n}"), &noise(500 + n, 1 << 20));
    }
    let base = author.work.commit("a hundred megabytes");
    author.publish(&[PUSH_MAIN]);
    author.compact().expect("compact");
    let mounts: Vec<_> = (0..3)
        .map(|n| {
            let (client, mount) = stale_mount(&world, &format!("m{n}"));
            let source = author.work.root.display().to_string();
            client.work.git(&["fetch", "--quiet", &source, "main"]);
            branch_at(&client, "main", base);
            client.work.commit_file(&format!("head{n}"), b"x\n", "head");
            client.publish(&[PUSH_MAIN]);
            (client, mount)
        })
        .collect();
    mounts.iter().for_each(|(_, m)| m.flush());
    let reader = world.direct("reader");
    world.drive.reset_stats();
    let state = reader.state().expect("list");
    assert_eq!(state.conflicts.len(), 3);
    let bytes = world.drive.stats().downloaded_from("packs");
    report.check(
        "B5",
        "pack bytes downloaded by list, three heads",
        mib(bytes),
        bytes < 256 << 10,
        "< 256 KiB",
    );
}
