//! The two oracles every scenario is judged by (SPEC §5.2).

use std::collections::BTreeMap;

use sha2::Digest as _;

use super::harness::{Client, Scratch, World};
use crate::fetch::{FetchRequest, fetch};
use crate::ids::Oid;
use crate::repo::Guard;
use crate::state::eval::RefState;
use crate::verify::{Report, verify};

/// Clones into a brand-new machine, checks it with `git fsck`, and compares every
/// file of every ref with what was originally committed. Returns the state the
/// clone saw.
pub fn assert_clone_oracle(world: &World) -> RefState {
    let reader = world.direct("oracle");
    let repo = reader.open().expect("open");
    let state = repo.view(Guard::Reader).expect("view").state().clone();
    drop(repo);
    let clone = clone_remote(world, &reader, &state);
    fsck(&clone);
    require_no_keep_files(&clone);
    for (name, oid) in refs(&state) {
        check_files(world, &clone, &name, oid);
    }
    std::fs::remove_dir_all(world.directory("oracle")).expect("discard the oracle clone");
    state
}

fn refs(state: &RefState) -> BTreeMap<String, Oid> {
    let mut refs = state.refs.clone();
    refs.extend(state.conflicts.iter().map(|(n, c)| (n.clone(), c.oid)));
    refs
}

/// A clone made by real `git` when the world runs it, else by the library.
fn clone_remote(world: &World, reader: &Client, state: &RefState) -> Scratch {
    #[cfg(unix)]
    if let Some(remote) = &reader.remote {
        return clone_with_git(world, reader, remote, state);
    }
    clone_with_library(reader, &refs(state));
    reader.work.at(reader.work.root.clone())
}

#[cfg(unix)]
fn clone_with_git(
    world: &World,
    reader: &Client,
    remote: &super::harness::GitRemote,
    state: &RefState,
) -> Scratch {
    let target = world.directory("oracle").join("clone");
    let path = target.display().to_string();
    let output = remote
        .command(&reader.work)
        .args([
            "-c",
            "fetch.fsckObjects=true",
            "clone",
            "--quiet",
            &remote.url,
            &path,
        ])
        .output()
        .expect("run git clone");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "git clone failed:\n{stderr}");
    assert!(
        !stderr.contains("also locked"),
        "unexpected warning:\n{stderr}"
    );
    let clone = reader.work.at(target);
    // Everything advertised, including namespaces an ordinary clone skips.
    let output = remote
        .command(&clone)
        .args([
            "-c",
            "fetch.fsckObjects=true",
            "fetch",
            "--quiet",
            "--no-tags",
            "origin",
        ])
        .arg("+refs/*:refs/checked/*")
        .output()
        .expect("fetch every ref");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    for (name, oid) in refs(state) {
        let local = name.replacen("refs/", "refs/checked/", 1);
        assert_eq!(clone.rev(&local), oid, "{name} differs after cloning");
        if let Some(branch) = name.strip_prefix("refs/heads/") {
            assert_eq!(clone.rev(&format!("refs/remotes/origin/{branch}")), oid);
        }
    }
    if state.refs.contains_key(&state.head) {
        assert_eq!(clone.git(&["symbolic-ref", "HEAD"]), state.head);
    }
    clone
}

fn clone_with_library(reader: &Client, refs: &BTreeMap<String, Oid>) {
    if refs.is_empty() {
        return;
    }
    let repo = reader.open().expect("open");
    let view = repo.view(Guard::Reader).expect("view");
    let request = FetchRequest {
        wants: refs.values().copied().collect(),
        check_connectivity: true,
        strict: true,
        ..FetchRequest::default()
    };
    let outcome = fetch(&repo, &view, &reader.work.repo(), &request).expect("fetch");
    assert!(outcome.connected, "the fetched history is not connected");
    for (name, oid) in refs {
        reader.work.git(&["update-ref", name, &oid.to_string()]);
    }
    if let Some(lock) = &outcome.lock {
        std::fs::remove_file(lock).expect("remove .keep");
    }
}

fn require_no_keep_files(clone: &Scratch) {
    let packs = clone.root.join(".git/objects/pack");
    let leftover = std::fs::read_dir(packs)
        .expect("pack directory")
        .filter_map(|e| e.ok())
        .any(|e| e.path().extension().is_some_and(|x| x == "keep"));
    assert!(!leftover, "a .keep file was left behind");
}

fn fsck(clone: &Scratch) {
    let output = clone.output(&["fsck", "--full", "--strict", "--dangling"]);
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.status.success(), "git fsck failed:\n{text}");
    let broken = text
        .lines()
        .any(|l| l.starts_with("missing") || l.starts_with("broken"));
    assert!(!broken, "git fsck reported damage:\n{text}");
}

fn check_files(world: &World, clone: &Scratch, name: &str, tip: Oid) {
    let commit = format!("{tip}^{{commit}}");
    if !clone
        .output(&["rev-parse", "--verify", "--quiet", &commit])
        .status
        .success()
    {
        return; // A tag of a blob or tree.
    }
    clone.git(&[
        "checkout",
        "--quiet",
        "--force",
        "--detach",
        &tip.to_string(),
    ]);
    let listing = clone.git(&["ls-tree", "-r", "-z", "--full-tree", "HEAD"]);
    let truth = world.truth.lock().unwrap_or_else(|e| e.into_inner());
    for line in listing.split('\0').filter(|l| !l.is_empty()) {
        let (meta, path) = line.split_once('\t').expect("ls-tree line");
        let fields: Vec<&str> = meta.split_whitespace().collect();
        if !fields[0].starts_with("100") {
            continue;
        }
        let oid: Oid = fields[2].parse().expect("object id");
        let expected = truth
            .get(&oid)
            .unwrap_or_else(|| panic!("{name}: {path} was never committed"));
        let bytes = std::fs::read(clone.root.join(path)).expect("checked out file");
        let found: [u8; 32] = sha2::Sha256::digest(bytes).into();
        assert_eq!(&found, expected, "{name}: {path} differs from the original");
    }
}

/// Audits the raw stored bytes.
pub fn assert_storage_invariants(world: &World) -> Report {
    let auditor = world.direct("auditor");
    let report = verify(&auditor.open().expect("open")).expect("verify");
    assert!(
        report.is_clean(),
        "storage invariants violated: {:#?}",
        report.problems
    );
    std::fs::remove_dir_all(world.directory("auditor")).ok();
    report
}

/// Both oracles.
pub fn assert_healthy(world: &World) -> RefState {
    assert_storage_invariants(world);
    assert_clone_oracle(world)
}
