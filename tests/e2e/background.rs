//! Background automatic compaction after `git push`.

use std::sync::mpsc;
use std::time::Duration;

use packvcs::admin::set_policy;
use packvcs::meta::policy::Policy;
use packvcs::repo::{Guard, InitOptions};
use packvcs::testing::drive::{Call, Fault};
use packvcs::testing::harness::{Client, World};
use packvcs::testing::oracle::assert_healthy;

use crate::support::{ok, text, world};

fn eager_repo(world: &World) -> Client {
    let alice = world.direct("alice");
    world.init(&alice, InitOptions::default());
    let repo = alice.open().expect("open");
    set_policy(
        &repo,
        |p: &mut Policy| p.compaction.auto_compact_op_threshold = 1,
        false,
    )
    .expect("policy");
    drop(repo);
    alice.compact().expect("fold policy");
    alice
}

/// `git push` returns immediately while background compaction is still blocked
/// on the remote, proving neither the push process nor inherited stdio pipes
/// wait for compaction.
#[test]
fn git_push_does_not_wait_for_background_compaction() {
    let world = world();
    let alice = eager_repo(&world);
    alice.work.commit_file("f", b"1\n", "c1");

    let (started_tx, started_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let (done_tx, done_rx) = mpsc::channel();

    // Block compaction right before it writes the new manifest.
    world.drive.before(Call::Put, "manifests/", move || {
        let _ = started_tx.send(());
        let _ = release_rx.recv_timeout(Duration::from_secs(30));
    });
    world.drive.after(Call::Delete, "leases/", move || {
        let _ = done_tx.send(());
    });

    // `Command::output()` waits for stdout and stderr EOF, so if the detached
    // child inherited any pipe descriptor this call would deadlock.
    let output = alice
        .remote
        .as_ref()
        .expect("git remote")
        .command(&alice.work)
        .args(["push", "--progress", "origin", "main"])
        .output()
        .expect("run git push");
    let log = text(&output);
    assert!(output.status.success(), "git push failed:\n{log}");
    assert!(
        log.contains("in the background"),
        "expected background notice in:\n{log}"
    );

    // Wait for the detached compactor to reach the barrier, confirming it is
    // still running after `git push` already exited.
    started_rx
        .recv_timeout(Duration::from_secs(30))
        .expect("background compaction reached manifest upload");

    // Release the barrier and wait for lease cleanup.
    release_tx.send(()).expect("release barrier");
    done_rx
        .recv_timeout(Duration::from_secs(30))
        .expect("background compaction finished");

    let view = alice
        .open()
        .expect("open")
        .view(Guard::Reader)
        .expect("view");
    assert!(view.ops.live.is_empty(), "push was compacted in background");
    assert_healthy(&world);
}

/// If background compaction fails, the error is recorded in the state directory,
/// surfaced on the next git operation, and cleared once compaction succeeds.
#[test]
fn background_compaction_failure_is_reported_and_cleared() {
    let world = world();
    let alice = eager_repo(&world);
    alice.work.commit_file("f", b"1\n", "c1");

    let (done_tx, done_rx) = mpsc::channel();
    world.drive.inject(Fault {
        count: 1,
        ..Fault::on(Call::Put, "manifests/")
    });
    // `compact::run` always releases its lease even when `perform` fails.
    world.drive.after(Call::Delete, "leases/", move || {
        let _ = done_tx.send(());
    });

    ok(&alice, &["push", "origin", "main"]);
    done_rx
        .recv_timeout(Duration::from_secs(30))
        .expect("failing background compaction finished");

    // The child writes the log file right after `compact::maintain` returns.
    // Poll briefly for the log file to exist without arbitrary sleeps.
    let repo = alice.open().expect("open");
    let log_file = alice
        .env
        .dirs
        .state
        .join(repo.config.repo_uuid.to_string())
        .join("auto-compact.log");
    drop(repo);
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !log_file.exists() && std::time::Instant::now() < deadline {
        std::thread::yield_now();
    }
    assert!(log_file.exists(), "failure log was not written");

    let output = alice
        .remote
        .as_ref()
        .expect("git remote")
        .command(&alice.work)
        .args(["ls-remote", "origin"])
        .output()
        .expect("git ls-remote");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    assert!(
        stderr.contains("the previous background compaction failed"),
        "expected prior failure warning:\n{stderr}"
    );

    // A successful compaction clears the recorded failure.
    alice.compact().expect("manual compact");
    assert!(!log_file.exists(), "failure log was not cleared");

    let after = alice
        .remote
        .as_ref()
        .expect("git remote")
        .command(&alice.work)
        .args(["ls-remote", "origin"])
        .output()
        .expect("git ls-remote");
    let stderr = String::from_utf8_lossy(&after.stderr);
    assert!(after.status.success(), "{stderr}");
    assert!(
        !stderr.contains("the previous background compaction failed"),
        "stale warning persisted:\n{stderr}"
    );
    assert_healthy(&world);
}

/// `PACKVCS_AUTO_COMPACT=foreground` runs automatic compaction synchronously
/// before `git push` exits.
#[test]
fn foreground_override_waits_for_compaction() {
    let world = world();
    let alice = eager_repo(&world);
    alice.work.commit_file("f", b"1\n", "c1");

    let output = alice
        .remote
        .as_ref()
        .expect("git remote")
        .command(&alice.work)
        .env("PACKVCS_AUTO_COMPACT", "foreground")
        .args(["push", "origin", "main"])
        .output()
        .expect("git push");
    assert!(output.status.success(), "{}", text(&output));

    // Immediately after `git push` returns, compaction is already done.
    let view = alice
        .open()
        .expect("open")
        .view(Guard::Reader)
        .expect("view");
    assert!(view.ops.live.is_empty());
    assert_eq!(view.effective.refs.len(), 1);
    assert_healthy(&world);
}

/// A repository initialized with defaults allows a second machine to compact
/// and auto-compact without extra configuration.
#[test]
fn second_machine_auto_compacts_by_default() {
    let world = world();
    let alice = world.direct("alice");
    // Use `repo::init` directly (not `world.init`) to test the real default.
    let backend = alice.connector.connect(&alice.env).expect("connect");
    let repo = packvcs::repo::init(&alice.env, backend, &InitOptions::default())
        .expect("init")
        .repository;
    set_policy(
        &repo,
        |p: &mut Policy| p.compaction.auto_compact_op_threshold = 1,
        false,
    )
    .expect("policy");
    drop(repo);
    alice.compact().expect("fold policy");

    let bob = world.direct("bob");
    bob.work.commit_file("from_bob", b"hi\n", "bob");
    let output = bob
        .remote
        .as_ref()
        .expect("git remote")
        .command(&bob.work)
        .env("PACKVCS_AUTO_COMPACT", "foreground")
        .args(["push", "origin", "main"])
        .output()
        .expect("bob push");
    assert!(output.status.success(), "{}", text(&output));

    let view = bob.open().expect("open").view(Guard::Reader).expect("view");
    assert!(view.ops.live.is_empty(), "bob auto-compacted its push");
    assert_eq!(view.effective.refs.len(), 1);
    assert_healthy(&world);
}
