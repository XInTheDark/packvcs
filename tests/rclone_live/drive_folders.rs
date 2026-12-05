//! Drive can create one folder twice, after which reading by name misses the
//! files in one of them.

use std::path::Path;
use std::process::Command;

use crate::drive::{Purge, rclone, scratch};
use crate::machine::{Machine, noise, text};

const DIRECTORIES: [&str; 6] = ["manifests", "ops", "packs", "chunks", "indexes", "leases"];

fn folders_named(remote: &str, name: &str) -> usize {
    let listing = rclone(&["lsjson", "--dirs-only", remote]);
    let entries: Vec<serde_json::Value> = serde_json::from_str(&listing).expect("json");
    entries.iter().filter(|e| e["Name"] == name).count()
}

/// Uploads into a missing folder from several processes at once, until Drive
/// makes more than one folder of it.
fn split_a_folder(remote: &str, name: &str, local: &Path) -> usize {
    let target = format!("{remote}/{name}");
    for _attempt in 0..3 {
        rclone(&["purge", &target]);
        let racers: Vec<_> = (0..4)
            .map(|n| {
                Command::new("rclone")
                    .arg("copyto")
                    .arg(local)
                    .arg(format!("{target}/note-{n}"))
                    .spawn()
                    .expect("run rclone")
            })
            .collect();
        for mut racer in racers {
            assert!(racer.wait().expect("rclone").success());
        }
        let made = folders_named(remote, name);
        if made > 1 {
            return made;
        }
    }
    panic!("Drive made no second folder in three attempts");
}

fn a_second_folder_is_refused_and_merged(machine: &Machine, remote: &str, address: &str) {
    let local = machine.root.join("note");
    std::fs::write(&local, b"note").expect("write");
    split_a_folder(remote, "chunks", &local);
    let refused = machine.packvcs_output(&["status", address]);
    assert_eq!(refused.status.code(), Some(3), "{}", text(&refused));
    assert!(
        text(&refused).contains("more than one folder"),
        "{}",
        text(&refused)
    );
    machine.packvcs(&["dedupe", address]);
    assert_eq!(folders_named(remote, "chunks"), 1);
    for n in 0..4 {
        assert_eq!(
            rclone(&["cat", &format!("{remote}/chunks/note-{n}")]),
            "note"
        );
    }
}

fn first_pushes_at_once_all_survive(base: &Path, remote: &str, address: &str) {
    let machines: Vec<Machine> = (0..3)
        .map(|n| Machine::with_user_remotes(base, &format!("m{n}")))
        .collect();
    std::thread::scope(|scope| {
        for (n, machine) in machines.iter().enumerate() {
            scope.spawn(move || {
                let work = machine.repository("work", address);
                machine.commit(&work, &format!("f{n}"), &noise(n as u64, 100_000));
                let branch = format!("main:b{n}");
                machine.git(&work, &["push", "--quiet", "origin", &branch]);
            });
        }
    });
    for name in DIRECTORIES {
        assert_eq!(folders_named(remote, name), 1, "{name}");
    }
    let copy = machines[0].verified_clone("copy", address);
    let format = "--format=%(refname)";
    let refs = machines[0].git(&copy, &["for-each-ref", format, "refs/remotes/origin/b*"]);
    assert_eq!(refs.lines().count(), 3, "{refs}");
}

#[test]
#[ignore = "needs rclone and PACKVCS_TEST_GDRIVE_REMOTE"]
fn google_drive_folders_stay_single() {
    let Some(remote) = scratch("folders") else {
        eprintln!("PACKVCS_TEST_GDRIVE_REMOTE is not set; skipping");
        return;
    };
    let _purge = Purge(remote.clone());
    let base = tempfile::tempdir().expect("tempdir");
    let alice = Machine::with_user_remotes(base.path(), "alice");
    let address = format!("rclone://{remote}");
    alice.packvcs(&["init", &address]);
    for name in DIRECTORIES {
        assert_eq!(folders_named(&remote, name), 1, "init made {name}");
    }
    a_second_folder_is_refused_and_merged(&alice, &remote, &address);
    first_pushes_at_once_all_survive(base.path(), &remote, &address);
    alice.packvcs(&["verify", &address]);
}
