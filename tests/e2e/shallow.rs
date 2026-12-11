//! Shallow and partial clones, checked against what git's own server gives for
//! the same history.

use std::collections::BTreeSet;
use std::process::Command;

use packvcs::repo::InitOptions;
use packvcs::testing::clock::DAY;
use packvcs::testing::harness::{Client, GitRemote, Scratch, World};
use packvcs::testing::scenarios::support::{noise, small_chunks};

use crate::support::{ok, text, world};

/// Branches, a merge, two kinds of tag and a chunked file, partly compacted.
fn history(world: &World) -> Client {
    let alice = world.direct("alice");
    let options = InitOptions {
        cdc: small_chunks(),
        ..InitOptions::default()
    };
    world.init(&alice, options);
    let work = &alice.work;
    let next_day = || world.clock.advance(DAY);
    let mut big = noise(1, 600 << 10);
    work.write("a.txt", b"1\n");
    work.commit_file("big.bin", &big, "c1");
    next_day();
    work.write("a.txt", b"2\n");
    work.commit_file("dir/b.txt", b"b\n", "c2");
    work.git(&["tag", "--annotate", "--message", "v1", "v1"]);
    next_day();
    work.git(&["checkout", "--quiet", "-b", "side"]);
    work.commit_file("s.txt", b"s\n", "s1");
    work.git(&["checkout", "--quiet", "main"]);
    work.commit_file("a.txt", b"3\n", "c3");
    alice.publish(&[
        "refs/heads/main:refs/heads/main",
        "refs/heads/side:refs/heads/side",
        "refs/tags/v1:refs/tags/v1",
    ]);
    alice.compact().expect("compact");
    next_day();
    work.git(&["merge", "--quiet", "--no-edit", "side"]);
    work.git(&["tag", "light"]);
    next_day();
    big[300 << 10] ^= 1;
    work.commit_file("big.bin", &big, "c4");
    next_day();
    work.commit_file("a.txt", b"5\n", "c5");
    alice.publish(&[
        "refs/heads/main:refs/heads/main",
        "refs/tags/light:refs/tags/light",
    ]);
    work.git(&["config", "uploadpack.allowFilter", "true"]);
    alice
}

fn remote(client: &Client) -> &GitRemote {
    client.remote.as_ref().expect("a git world")
}

/// Test commands refuse lazy fetches, which partial clones live on.
fn as_a_user(mut command: Command) -> Command {
    command.env_remove("GIT_NO_LAZY_FETCH");
    command
}

/// A clone of the same history made through packvcs, and one made by git.
struct Pair<'a> {
    alice: &'a Client,
    ours: Scratch,
    native: Scratch,
}

impl<'a> Pair<'a> {
    fn clone(world: &World, alice: &'a Client, name: &str, arguments: &[&str]) -> Self {
        let source = format!("file://{}", alice.work.root.display());
        let [ours, native] = ["ours", "native"].map(|kind| {
            let url = match kind {
                "ours" => remote(alice).url.clone(),
                _ => source.clone(),
            };
            let target = world.directory(&format!("{name}-{kind}"));
            let mut command = as_a_user(remote(alice).command(&alice.work));
            command.args(["-c", "fetch.fsckObjects=true", "clone", "--quiet"]);
            command.args(arguments).arg(url).arg(&target);
            let output = command.output().expect("clone");
            assert!(output.status.success(), "{kind}: {}", text(&output));
            alice.work.at(target)
        });
        Pair {
            alice,
            ours,
            native,
        }
    }

    /// Runs the same git command in both clones.
    fn both(&self, arguments: &[&str]) -> [String; 2] {
        [&self.ours, &self.native].map(|clone| {
            let mut command = as_a_user(remote(self.alice).command(clone));
            command
                .args(["-c", "fetch.fsckObjects=true"])
                .args(arguments);
            let output = command.output().expect("git");
            assert!(output.status.success(), "{arguments:?}: {}", text(&output));
            String::from_utf8_lossy(&output.stdout).into_owned()
        })
    }

    /// Commits, boundaries and objects must agree, and both must pass fsck.
    fn assert_same(&self, when: &str) {
        self.both(&["fsck", "--full", "--strict"]);
        let [ours, native] = [&self.ours, &self.native].map(shape);
        assert_eq!(ours.commits, native.commits, "commits {when}");
        assert_eq!(ours.shallow, native.shallow, "shallow file {when}");
        assert_eq!(ours.objects, native.objects, "objects {when}");
    }
}

struct Shape {
    commits: BTreeSet<String>,
    shallow: BTreeSet<String>,
    objects: BTreeSet<String>,
}

fn lines(text: &str) -> BTreeSet<String> {
    text.lines().map(str::to_string).collect()
}

fn shape(repository: &Scratch) -> Shape {
    let shallow = std::fs::read_to_string(repository.root.join(".git/shallow"));
    let objects = [
        "cat-file",
        "--batch-all-objects",
        "--batch-check=%(objectname)",
    ];
    Shape {
        commits: lines(&repository.git(&["rev-list", "--all"])),
        shallow: lines(&shallow.unwrap_or_default()),
        objects: lines(&repository.git(&objects)),
    }
}

#[test]
fn shallow_clones_deepen_and_unshallow_like_git() {
    let world = world();
    let alice = history(&world);
    for depth in ["1", "2", "4"] {
        let pair = Pair::clone(&world, &alice, &format!("d{depth}"), &["--depth", depth]);
        pair.assert_same(&format!("at depth {depth}"));
    }
    let pair = Pair::clone(&world, &alice, "deepen", &["--depth", "1"]);
    pair.both(&["fetch", "--quiet", "--deepen=1", "origin"]);
    pair.assert_same("after --deepen=1");
    pair.both(&["fetch", "--quiet", "--depth=4", "origin"]);
    pair.assert_same("after --depth=4");
    pair.both(&["fetch", "--quiet", "--unshallow", "origin"]);
    pair.assert_same("after --unshallow");
    assert!(!pair.ours.root.join(".git/shallow").exists());
}

#[test]
fn shallow_clones_cut_by_date_or_ref_like_git() {
    let world = world();
    let alice = history(&world);
    // Between c3 and the merge.
    let since = alice.work.git(&["log", "-1", "--format=%ct", "main~3"]);
    let since = since.parse::<u64>().expect("a time") + 1;
    let by_date = format!("--shallow-since=@{since}");
    let pair = Pair::clone(&world, &alice, "since", &[&by_date, "--no-single-branch"]);
    pair.assert_same("since a date");
    let pair = Pair::clone(&world, &alice, "exclude", &["--shallow-exclude=v1"]);
    pair.assert_same("excluding v1");
    let pair = Pair::clone(&world, &alice, "all", &["--depth=2", "--no-single-branch"]);
    pair.assert_same("every branch at depth 2");
}

#[test]
fn a_shallow_clone_pulls_and_pushes() {
    let world = world();
    let alice = history(&world);
    let pair = Pair::clone(&world, &alice, "work", &["--depth", "1"]);
    alice.work.commit_file("a.txt", b"6\n", "c6");
    alice.publish(&["refs/heads/main:refs/heads/main"]);
    pair.both(&["pull", "--quiet", "origin", "main"]);
    pair.assert_same("after pulling a new commit");
    pair.ours
        .commit_file("mine.txt", b"mine\n", "from the shallow clone");
    let mut push = remote(&alice).command(&pair.ours);
    let output = push.args(["push", "--quiet", "origin", "main"]).output();
    let output = output.expect("push");
    assert!(output.status.success(), "{}", text(&output));
    ok(&alice, &["fetch", "--quiet", "origin"]);
    assert_eq!(alice.work.rev("origin/main"), pair.ours.rev("HEAD"));
    packvcs::testing::oracle::assert_healthy(&world);
}

#[test]
fn partial_clones_match_git_and_fetch_files_when_read() {
    let world = world();
    let alice = history(&world);
    for filter in ["blob:none", "tree:0", "blob:limit=64k"] {
        let argument = format!("--filter={filter}");
        let pair = Pair::clone(&world, &alice, filter, &[&argument, "--no-checkout"]);
        pair.assert_same(&format!("cloned with {filter}"));
        let promisor = pair.ours.git(&["config", "remote.origin.promisor"]);
        assert_eq!(promisor, "true");
        pair.both(&["checkout", "--quiet", "main"]);
        pair.assert_same(&format!("checked out with {filter}"));
        // A file as it once was, which the checkout did not need.
        let [ours, native] = pair.both(&["cat-file", "blob", "main~4:a.txt"]);
        assert_eq!((ours.as_str(), native.as_str()), ("2\n", "2\n"));
        let [ours, native] = pair.both(&["log", "-p", "--format=%H", "-3"]);
        assert_eq!(ours, native, "history differs with {filter}");
        pair.both(&["fsck", "--full"]);
    }
}

#[test]
fn a_partial_clone_pulls_and_pushes() {
    let world = world();
    let alice = history(&world);
    let pair = Pair::clone(&world, &alice, "blobless", &["--filter=blob:none"]);
    alice.work.commit_file("a.txt", b"6\n", "c6");
    alice.publish(&["refs/heads/main:refs/heads/main"]);
    pair.both(&["pull", "--quiet", "origin", "main"]);
    // Bringing back an old version of a file the clone never downloaded.
    pair.both(&["rm", "--quiet", "s.txt"]);
    pair.ours
        .commit_file("mine.txt", b"mine\n", "from the partial clone");
    for arguments in [
        ["push", "--quiet", "origin", "main"].as_slice(),
        ["push", "--quiet", "origin", "main~1:refs/heads/older"].as_slice(),
    ] {
        let output = remote(&alice).command(&pair.ours).args(arguments).output();
        let output = output.expect("push");
        assert!(output.status.success(), "{}", text(&output));
    }
    packvcs::testing::oracle::assert_healthy(&world);
}
