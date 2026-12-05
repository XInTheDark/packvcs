//! Checks needing only an installed `rclone`.

use std::path::Path;
use std::process::{Child, Command};
use std::time::{Duration, Instant};

use crate::machine::{Machine, full_cycle, noise, text};

fn address(directory: &Path) -> String {
    format!("rclone://{}", directory.display())
}

#[test]
#[ignore = "needs rclone"]
fn the_local_backend_supports_the_whole_life_cycle() {
    let base = tempfile::tempdir().expect("tempdir");
    let (alice, bob) = (
        Machine::new(base.path(), "alice"),
        Machine::new(base.path(), "bob"),
    );
    full_cycle(&alice, &bob, &address(&base.path().join("remote")));
}

/// `RCLONE_METADATA` in the environment must not reach the spawned daemon.
#[test]
#[ignore = "needs rclone"]
fn inherited_metadata_settings_are_ignored() {
    let base = tempfile::tempdir().expect("tempdir");
    let mut alice = Machine::new(base.path(), "alice");
    alice
        .environment
        .insert("RCLONE_METADATA".into(), "true".into());
    let remote = address(&base.path().join("remote"));
    alice.packvcs(&["init", &remote]);
    let work = alice.repository("work", &remote);
    alice.commit(&work, "f", b"1\n");
    alice.git(&work, &["push", "--quiet", "origin", "main"]);
    alice.verified_clone("copy", &remote);
}

#[test]
#[ignore = "needs rclone"]
fn pushes_from_concurrent_processes_all_survive() {
    let base = tempfile::tempdir().expect("tempdir");
    let remote = address(&base.path().join("remote"));
    let machines: Vec<Machine> = (0..4)
        .map(|n| Machine::new(base.path(), &format!("m{n}")))
        .collect();
    machines[0].packvcs(&["init", &remote, "--designated-compactors", "*"]);
    std::thread::scope(|scope| {
        for (n, machine) in machines.iter().enumerate() {
            let remote = &remote;
            scope.spawn(move || {
                let work = machine.repository("work", remote);
                machine.commit(&work, &format!("f{n}"), &noise(n as u64, 100_000));
                let branch = format!("main:b{n}");
                machine.git(&work, &["push", "--quiet", "origin", &branch]);
            });
        }
    });
    machines[0].packvcs(&["compact", &remote]);
    let copy = machines[0].verified_clone("copy", &remote);
    let refs = machines[0].git(
        &copy,
        &["for-each-ref", "--format=%(refname)", "refs/remotes"],
    );
    assert_eq!(
        refs.lines().filter(|r| !r.ends_with("HEAD")).count(),
        4,
        "{refs}"
    );
    machines[0].packvcs(&["verify", &remote]);
}

#[test]
#[ignore = "needs rclone"]
fn dedupe_yields_to_running_sessions_across_processes() {
    let base = tempfile::tempdir().expect("tempdir");
    let alice = Machine::new(base.path(), "alice");
    let remote = address(&base.path().join("remote"));
    alice.packvcs(&["init", &remote]);
    let held = packvcs::backend::lock::shared(&alice.root.join("state")).expect("lock");
    let began = Instant::now();
    let refused = alice.packvcs_output(&["dedupe", &remote]);
    assert_eq!(refused.status.code(), Some(6), "{}", text(&refused));
    assert!(began.elapsed() >= Duration::from_secs(5));
    drop(held);
    alice.packvcs(&["dedupe", &remote]);
}

struct Daemon(Child);

impl Drop for Daemon {
    fn drop(&mut self) {
        self.0.kill().ok();
        self.0.wait().ok();
    }
}

fn daemon(socket: &Path, extra: &[&str]) -> Daemon {
    let child = Command::new("rclone")
        .env("RCLONE_CONFIG", socket.with_extension("conf"))
        .args([
            "rcd",
            "--rc-no-auth",
            "--rc-serve",
            "--rc-serve-no-modtime",
            "--rc-addr",
        ])
        .arg(format!("unix://{}", socket.display()))
        .args(extra)
        .spawn()
        .expect("start rclone rcd");
    let daemon = Daemon(child);
    let began = Instant::now();
    while std::os::unix::net::UnixStream::connect(socket).is_err() {
        assert!(
            began.elapsed() < Duration::from_secs(10),
            "rcd did not start"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    daemon
}

fn external(socket: &Path, directory: &Path) -> String {
    let encoded = socket.display().to_string().replace('/', "%2F");
    format!("rclone-rc://{encoded}/{}", directory.display())
}

#[test]
#[ignore = "needs rclone"]
fn an_external_daemon_works_unless_it_copies_metadata() {
    // Unix socket paths are short, so avoid deeply nested temporary directories.
    let base = tempfile::tempdir().expect("tempdir");
    let alice = Machine::new(base.path(), "alice");
    let bob = Machine::new(base.path(), "bob");
    let remote = base.path().join("remote");
    let socket = base.path().join("rc.sock");
    {
        let _running = daemon(&socket, &[]);
        full_cycle_without_dedupe(&alice, &external(&socket, &remote));
    }
    std::fs::remove_file(&socket).ok();
    let _copying = daemon(&socket, &["--metadata"]);
    let refused = bob.packvcs_output(&["status", &external(&socket, &remote)]);
    assert_eq!(refused.status.code(), Some(2), "{}", text(&refused));
    assert!(text(&refused).contains("metadata"), "{}", text(&refused));
}

fn full_cycle_without_dedupe(machine: &Machine, remote: &str) {
    machine.packvcs(&["init", remote]);
    let work = machine.repository("work", remote);
    machine.commit(&work, "f", &noise(2, 3 << 20));
    machine.git(&work, &["push", "--quiet", "origin", "main"]);
    machine.packvcs(&["compact", remote]);
    machine.packvcs(&["verify", remote]);
    machine.verified_clone("copy", remote);
}

fn obscured(password: &str) -> String {
    let output = Command::new("rclone")
        .args(["obscure", password])
        .output()
        .expect("rclone obscure");
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

/// `crypt` offers no hashes, so uploads are confirmed by reading them back.
#[test]
#[ignore = "needs rclone"]
fn a_remote_without_hashes_is_confirmed_by_reading_back() {
    let base = tempfile::tempdir().expect("tempdir");
    let store = base.path().join("store").display().to_string();
    let environment = [
        ("RCLONE_CONFIG_PVKCRYPT_TYPE", "crypt".to_string()),
        ("RCLONE_CONFIG_PVKCRYPT_REMOTE", store),
        (
            "RCLONE_CONFIG_PVKCRYPT_PASSWORD",
            obscured("test-only-passphrase"),
        ),
    ];
    let [mut alice, mut bob] = ["alice", "bob"].map(|n| Machine::new(base.path(), n));
    for machine in [&mut alice, &mut bob] {
        for (key, value) in &environment {
            machine.environment.insert(key.to_string(), value.clone());
        }
    }
    let remote = "rclone://pvkcrypt:repository";
    full_cycle(&alice, &bob, remote);
    assert!(alice.packvcs(&["doctor", remote]).contains("read back"));
}
