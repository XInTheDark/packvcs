//! The same cycle against a real Google Drive, plus what only Drive does:
//! duplicate names and server-assigned creation times.
//!
//! `PACKVCS_TEST_GDRIVE_REMOTE=<remote>:<path>/packvcs-ci-<unique>` is the start
//! of the names of the directories these tests create, fill and delete. `<path>`
//! must exist already.

use std::process::Command;
use std::time::SystemTime;

use packvcs::testing::sim::CLOCK_VARIABLE;

use crate::machine::{Machine, full_cycle, text};

/// One test's own directory. It is deleted afterwards, so its name must show it
/// is meant for that. Tests share no new parent: Drive would create it twice.
pub fn scratch(test: &str) -> Option<String> {
    let remote = std::env::var("PACKVCS_TEST_GDRIVE_REMOTE").ok()?;
    let last = remote
        .trim_end_matches('/')
        .rsplit(['/', ':'])
        .next()
        .unwrap_or("");
    assert!(
        last.starts_with("packvcs-ci-"),
        "PACKVCS_TEST_GDRIVE_REMOTE must end in packvcs-ci-<unique>, not `{last}`"
    );
    Some(format!("{}-{test}", remote.trim_end_matches('/')))
}

/// Removes one test directory when dropped, whatever happened. Drive keeps the
/// deleted files in its trash.
pub struct Purge(pub String);

impl Drop for Purge {
    fn drop(&mut self) {
        match Command::new("rclone").args(["purge", &self.0]).output() {
            Ok(o) if o.status.success() => {}
            other => eprintln!("could not purge {}: {other:?}", self.0),
        }
    }
}

pub fn rclone(args: &[&str]) -> String {
    let output = Command::new("rclone")
        .args(args)
        .output()
        .expect("run rclone");
    assert!(
        output.status.success(),
        "rclone {args:?}: {}",
        text(&output)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[test]
#[ignore = "needs rclone and PACKVCS_TEST_GDRIVE_REMOTE"]
fn google_drive_supports_the_whole_life_cycle() {
    let Some(remote) = scratch("cycle") else {
        eprintln!("PACKVCS_TEST_GDRIVE_REMOTE is not set; skipping");
        return;
    };
    let _purge = Purge(remote.clone());
    let base = tempfile::tempdir().expect("tempdir");
    let (mut alice, bob) = (
        Machine::with_user_remotes(base.path(), "alice"),
        Machine::with_user_remotes(base.path(), "bob"),
    );
    let address = format!("rclone://{remote}");
    full_cycle(&alice, &bob, &address);
    a_fast_clock_is_caught(&mut alice, &address);
}

/// Drive stamps each lease itself, which exposes a wrong clock (SPEC §2.8.A.5).
fn a_fast_clock_is_caught(machine: &mut Machine, address: &str) {
    let ahead = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .expect("time")
        .as_secs()
        + 1_000;
    machine
        .environment
        .insert(CLOCK_VARIABLE.into(), ahead.to_string());
    let refused = machine.packvcs_output(&["gc", address]);
    assert_eq!(refused.status.code(), Some(3), "{}", text(&refused));
    assert!(text(&refused).contains("remote's"), "{}", text(&refused));
}

/// The ids Drive holds under one name, with their sizes.
fn copies(directory: &str, name: &str) -> Vec<(String, u64)> {
    let listing = rclone(&["lsjson", "--files-only", directory]);
    let entries: Vec<serde_json::Value> = serde_json::from_str(&listing).expect("json");
    entries
        .iter()
        .filter(|e| e["Name"] == name)
        .map(|e| {
            (
                e["ID"].as_str().unwrap_or("").into(),
                e["Size"].as_u64().unwrap_or(0),
            )
        })
        .collect()
}

/// Gives Drive a second file under `name`. `rclone` uploads would replace the
/// first, but a server-side rename onto a taken name adds to it.
fn create_duplicate(local: &std::path::Path, directory: &str, name: &str) {
    let incoming = format!("{directory}/incoming-{name}");
    rclone(&["copyto", &local.display().to_string(), &incoming]);
    let target = format!("{directory}/{name}");
    rclone(&["moveto", "--no-check-dest", &incoming, &target]);
    let found = copies(directory, name);
    assert!(found.len() > 1, "Drive made no duplicate: {found:?}");
}

#[test]
#[ignore = "needs rclone and PACKVCS_TEST_GDRIVE_REMOTE"]
fn google_drive_duplicates_are_repaired() {
    let Some(remote) = scratch("duplicates") else {
        eprintln!("PACKVCS_TEST_GDRIVE_REMOTE is not set; skipping");
        return;
    };
    let _purge = Purge(remote.clone());
    let base = tempfile::tempdir().expect("tempdir");
    let alice = Machine::with_user_remotes(base.path(), "alice");
    let address = format!("rclone://{remote}");
    alice.packvcs(&["init", &address]);
    let work = alice.repository("work", &address);
    alice.commit(&work, "f", &crate::machine::noise(3, 200_000));
    alice.git(&work, &["push", "--quiet", "origin", "main"]);
    let packs = format!("{remote}/packs");
    let name = rclone(&["lsf", "--files-only", &packs]).trim().to_string();
    let local = base.path().join("pack");
    rclone(&[
        "copyto",
        &format!("{packs}/{name}"),
        &local.display().to_string(),
    ]);
    create_duplicate(&local, &packs, &name);
    alice.verified_clone("before", &address);
    alice.packvcs(&["dedupe", &address]);
    assert_eq!(copies(&packs, &name).len(), 1);
    // A cut-off copy must lose to the intact one.
    let short = base.path().join("short");
    std::fs::write(&short, &std::fs::read(&local).expect("read")[..1_000]).expect("write");
    create_duplicate(&short, &packs, &name);
    alice.packvcs(&["gc", &address]);
    assert_eq!(copies(&packs, &name).len(), 1);
    alice.verified_clone("after", &address);
    alice.packvcs(&["verify", &address]);
}
