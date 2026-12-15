//! The native `packvcs` command, its output and exit codes (SPEC §4.2).

use std::process::{Command, Output};

use packvcs::testing::clock::DAY;
use packvcs::testing::harness::{Client, World};
use packvcs::testing::oracle::assert_healthy;
use packvcs::testing::scenarios::support::{MAIN, PUSH_MAIN, branch_at, mixed, stale_mount, under};

use crate::support::{ok, text, world};

fn packvcs(client: &Client, args: &[&str]) -> Output {
    let remote = client.remote.as_ref().expect("a git world");
    let mut command = Command::new(env!("CARGO_BIN_EXE_packvcs"));
    command
        .current_dir(&client.work.root)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .args(args);
    remote.equip(&mut command);
    command.output().expect("run packvcs")
}

fn succeed(client: &Client, args: &[&str]) -> String {
    let output = packvcs(client, args);
    assert!(
        output.status.success(),
        "packvcs {args:?}: {}",
        text(&output)
    );
    text(&output)
}

fn fail(client: &Client, args: &[&str], code: i32) -> String {
    let output = packvcs(client, args);
    assert_eq!(
        output.status.code(),
        Some(code),
        "packvcs {args:?}: {}",
        text(&output)
    );
    text(&output)
}

fn url(client: &Client) -> &str {
    &client.remote.as_ref().expect("a git world").url
}

/// A repository created by the CLI with one commit pushed through git.
fn created(world: &World) -> Client {
    let alice = world.direct("alice");
    succeed(&alice, &["init", url(&alice)]);
    alice.work.commit_file("f", b"1\n", "c1");
    ok(&alice, &["push", "origin", "main"]);
    alice
}

#[test]
fn init_is_idempotent_and_refuses_a_different_format() {
    let world = world();
    let alice = world.direct("alice");
    assert!(succeed(&alice, &["init", url(&alice)]).contains("created repository"));
    let before = world.drive.paths();
    assert!(succeed(&alice, &["init", url(&alice)]).contains("already exists"));
    assert_eq!(world.drive.paths(), before);
    fail(
        &alice,
        &["init", url(&alice), "--object-format", "sha256"],
        2,
    );
    let id = succeed(&alice, &["client-id"]);
    let status = succeed(&alice, &["status", "origin"]);
    assert!(
        status.contains(id.trim()) && status.contains("(may compact)"),
        "{status}"
    );
}

#[test]
fn invalid_settings_exit_with_usage_errors() {
    let world = world();
    let alice = world.direct("alice");
    fail(&alice, &["init", url(&alice), "--cdc-avg-chunk", "16M"], 2);
    fail(&alice, &["init", url(&alice), "--grace", "10s"], 2);
    assert!(world.drive.paths().is_empty());
    fail(&alice, &["status", url(&alice)], 2);
    fail(&alice, &["status", "ftp://elsewhere"], 2);
}

#[test]
fn maintenance_commands_work_and_report() {
    let world = world();
    let alice = created(&world);
    assert!(succeed(&alice, &["compact", "origin"]).contains("folded 1 pushes"));
    assert!(succeed(&alice, &["compact", "origin"]).contains("nothing needed writing"));
    succeed(&alice, &["gc", "origin"]);
    succeed(&alice, &["dedupe", "origin"]);
    let held = packvcs::backend::lock::shared(&alice.env.dirs.state).expect("lock");
    fail(&alice, &["dedupe", "origin"], 6);
    drop(held);
    // By default any machine with direct access may compact.
    let second = world.direct("second");
    succeed(&second, &["compact", "origin"]);
    // Restricting designated_compactors blocks other installations.
    let alice_id = succeed(&alice, &["client-id"]);
    succeed(
        &alice,
        &[
            "policy",
            "set",
            "origin",
            "--designated-compactors",
            alice_id.trim(),
        ],
    );
    succeed(&alice, &["compact", "origin"]);
    fail(&second, &["compact", "origin"], 6);
    assert!(succeed(&alice, &["verify", "origin"]).contains("no problems found"));
    assert!(succeed(&alice, &["doctor", "origin"]).contains("repository is readable"));
}

#[test]
fn mounted_clients_may_not_compact() {
    let world = world();
    let alice = world.direct("alice");
    world.init(&alice, mixed());
    let (laptop, _mount) = stale_mount(&world, "laptop");
    for command in ["compact", "gc"] {
        let message = fail(&laptop, &[command, "origin"], 2);
        assert!(message.contains("direct rclone access"), "{message}");
    }
    fail(&laptop, &["dedupe", "origin"], 2);
}

#[test]
fn a_folder_that_git_rewrites_is_compacted_through_the_remote_behind_it() {
    let world = world();
    let alice = world.direct("alice");
    let work = alice.work.root.canonicalize().expect("work directory");
    let folder = work.join("store").display().to_string();
    let written = format!("packvcs::{folder}");
    let refused = fail(&alice, &["compact", &folder], 2);
    assert!(refused.contains("insteadOf"), "{refused}");

    let key = format!("url.{}.insteadOf", url(&alice));
    alice.work.git(&["config", &key, &written]);
    succeed(&alice, &["init", &folder]);
    alice.work.git(&["remote", "set-url", "origin", &written]);
    alice.work.commit_file("f", b"1\n", "c1");
    ok(&alice, &["push", "origin", "main"]);
    // However the folder is spelled, it stands for the same remote.
    let compacted = succeed(&alice, &["compact", "./sub/../store"]);
    assert!(compacted.contains("folded 1 pushes"), "{compacted}");
    succeed(&alice, &["gc", &folder]);
    // Mounted clients may still write here, so the grace periods stay long.
    let policy = succeed(&alice, &["policy", "show", &folder]);
    assert!(
        policy.contains("\"orphan_grace_seconds\": 1209600"),
        "{policy}"
    );
    assert_healthy(&world);
}

#[test]
fn head_and_policy_changes_reach_clones() {
    let world = world();
    let alice = created(&world);
    ok(&alice, &["push", "origin", "main:release"]);
    fail(&alice, &["set-head", "origin", "missing"], 2);
    succeed(&alice, &["set-head", "origin", "release"]);
    assert_eq!(assert_healthy(&world).head, "refs/heads/release");
    fail(
        &alice,
        &["policy", "set", "origin", "--orphan-grace", "1s"],
        2,
    );
    succeed(
        &alice,
        &[
            "policy",
            "set",
            "origin",
            "--fuse-grace",
            "--auto-compact-threshold",
            "0",
        ],
    );
    let shown = succeed(&alice, &["policy", "show", "origin"]);
    assert!(
        shown.contains("\"orphan_grace_seconds\": 1209600"),
        "{shown}"
    );
    succeed(&alice, &["compact", "origin"]);
    assert!(
        succeed(&alice, &["policy", "set", "origin", "--fuse-grace"]).contains("nothing to change")
    );
}

#[test]
fn clone_and_setup_remote_fetch_conflict_refs() {
    let world = world();
    let direct = world.direct("direct");
    world.init(&direct, mixed());
    let base = direct.work.commit_file("f", b"0\n", "c0");
    direct.publish(&[PUSH_MAIN]);
    direct.compact().expect("compact");
    let mounts = ["one", "two"].map(|name| {
        let (client, mount) = stale_mount(&world, name);
        client.fetch().expect("fetch");
        branch_at(&client, "main", base);
        client.work.commit_file(name, name.as_bytes(), name);
        client.publish(&[PUSH_MAIN]);
        mount
    });
    mounts.iter().for_each(|m| m.flush());
    let user = world.direct("user");
    succeed(&user, &["clone", url(&user), "copy"]);
    let copy = user.work.at(user.work.root.join("copy"));
    let refs = copy.git(&["for-each-ref", "refs/packvcs/conflicts"]);
    assert_eq!(refs.lines().count(), 2, "{refs}");
    succeed(&user, &["setup-remote", "upstream", url(&user)]);
    succeed(&user, &["setup-remote", "upstream", url(&user)]);
    let refspecs = user
        .work
        .git(&["config", "--get-all", "remote.upstream.fetch"]);
    assert_eq!(refspecs.lines().count(), 2, "{refspecs}");
    let listed = succeed(&user, &["conflicts", "list", "upstream"]);
    assert_eq!(listed.lines().count(), 2, "{listed}");
    let name = listed.split_whitespace().nth(2).expect("a conflict ref");
    succeed(&user, &["conflicts", "drop", "upstream", name]);
    fail(&user, &["conflicts", "drop", "upstream", name], 2);
    assert_eq!(assert_healthy(&world).conflicts.len(), 1);
}

#[test]
fn deleted_branches_can_be_restored_from_quarantine() {
    let world = world();
    let alice = created(&world);
    alice.work.git(&["checkout", "--quiet", "-b", "experiment"]);
    let lost = alice.work.commit_file("g", b"precious\n", "an experiment");
    ok(&alice, &["push", "origin", "experiment"]);
    succeed(&alice, &["compact", "origin"]);
    ok(&alice, &["push", "origin", ":experiment"]);
    succeed(&alice, &["compact", "origin"]);
    let candidates = succeed(&alice, &["restore", "origin"]);
    assert!(candidates.contains(&lost.to_string()), "{candidates}");
    assert!(candidates.contains("an experiment"), "{candidates}");
    fail(&alice, &["restore", "origin", &lost.to_string(), MAIN], 2);
    succeed(
        &alice,
        &["restore", "origin", &lost.to_string(), "refs/heads/rescued"],
    );
    succeed(&alice, &["compact", "origin"]);
    world.clock.advance(40 * DAY);
    succeed(&alice, &["gc", "origin"]);
    assert_eq!(assert_healthy(&world).refs["refs/heads/rescued"], lost);
}

#[test]
fn verify_reports_damage_with_an_integrity_exit_code() {
    let world = world();
    created(&world);
    let pack = under(&world, "packs").into_iter().next().expect("a pack");
    let mut bytes = world.drive.read(&pack).expect("stored").to_vec();
    let middle = bytes.len() / 2;
    bytes[middle] ^= 0x40;
    world.drive.remove_all(&pack);
    world.drive.create(&pack, bytes, 0);
    let fresh = world.direct("fresh");
    let report = fail(&fresh, &["verify", "origin"], 3);
    assert!(report.contains(&pack), "{report}");
    // Alice still has the intact copy cached; a newcomer must refuse the damage.
    let clone = crate::support::run(&fresh, &["clone", url(&fresh), "broken"]);
    assert!(
        !clone.status.success(),
        "a damaged pack must not be accepted"
    );
}

#[test]
fn doctor_resets_watermarks_after_a_rollback() {
    let world = world();
    let alice = created(&world);
    succeed(&alice, &["compact", "origin"]);
    for newest in under(&world, "manifests")
        .into_iter()
        .filter(|m| m.contains("m_000000000001_"))
    {
        world.drive.remove_all(&newest);
    }
    let stuck = fail(&alice, &["status", "origin"], 1);
    assert!(stuck.contains("--reset-watermarks"), "{stuck}");
    succeed(&alice, &["doctor", "origin", "--reset-watermarks"]);
    succeed(&alice, &["status", "origin"]);
}

#[test]
fn clone_passes_options_to_git_and_checks_out_the_first_branch_pushed() {
    let world = world();
    let alice = world.direct("alice");
    world.init(&alice, packvcs::repo::InitOptions::default());
    alice.work.git(&["branch", "--move", "master"]);
    alice.work.commit_file("f", b"1\n", "c1");
    alice.work.commit_file("f", b"2\n", "c2");
    ok(&alice, &["push", "origin", "master"]);
    let shallow = world.directory("shallow").display().to_string();
    succeed(
        &alice,
        &["clone", url(&alice), &shallow, "--", "--depth", "1"],
    );
    let copy = alice.work.at(world.directory("shallow"));
    assert_eq!(copy.git(&["symbolic-ref", "HEAD"]), "refs/heads/master");
    assert_eq!(copy.git(&["rev-list", "--count", "HEAD"]), "1");
    let partial = world.directory("partial").display().to_string();
    succeed(
        &alice,
        &["clone", url(&alice), &partial, "--", "--filter=blob:none"],
    );
    let file = std::fs::read(world.directory("partial").join("f"));
    assert_eq!(file.expect("checked out"), b"2\n");
    assert_healthy(&world);
}
