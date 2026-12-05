//! T9: what only real `git` exercises. Option negotiation, shallow and partial
//! refusals, tags, `--mirror`, `--prune` and a race in the middle of a push.

use packvcs::repo::InitOptions;
use packvcs::testing::harness::{Client, GitRemote, World};
use packvcs::testing::oracle::assert_healthy;
use packvcs::testing::scenarios::support::{MAIN, PUSH_MAIN, branch_at, mixed, stale_mount};

use crate::support::{ok, run, text, world};

fn remote(client: &Client) -> &GitRemote {
    client.remote.as_ref().expect("a git world")
}

/// A repository with one published commit, and a second client that cloned it.
fn pair(world: &World) -> (Client, Client) {
    let alice = world.direct("alice");
    let bob = world.direct("bob");
    world.init(&alice, InitOptions::default());
    alice.work.commit_file("f", b"0\n", "c0");
    alice.publish(&[PUSH_MAIN]);
    bob.fetch().expect("fetch");
    bob.work
        .git(&["checkout", "--quiet", "-B", "main", "origin/main"]);
    (alice, bob)
}

#[test]
fn t9a_lease_lost_in_the_middle_of_a_push() {
    let world = world();
    let (alice, bob) = pair(&world);
    let cafe = "refs/heads/café";
    alice.publish(&[&format!("refs/heads/main:{cafe}")]);
    let base = alice.work.rev("HEAD");
    bob.fetch().expect("fetch");
    bob.work.commit_file("bob", b"b\n", "bob");
    // Runs after git has listed the remote and before the helper is told to push.
    let rival = format!(
        "#!/bin/sh\nunset GIT_DIR\nPACKVCS_STATE_DIR='{}' PACKVCS_CONFIG_DIR='{}' \
         PACKVCS_CACHE_DIR='{}' git -C '{}' push --quiet origin main\n",
        bob.env.dirs.state.display(),
        bob.env.dirs.config.display(),
        bob.env.dirs.cache.display(),
        bob.work.root.display()
    );
    let hook = alice.work.root.join(".git/hooks/pre-push");
    std::fs::write(&hook, rival).expect("hook");
    make_executable(&hook);
    alice.work.commit_file("alice", b"a\n", "alice");
    let output = run(
        &alice,
        &[
            "push",
            "--porcelain",
            "--atomic",
            &format!("--force-with-lease={MAIN}:{base}"),
            &format!("--force-with-lease={cafe}:{base}"),
            "origin",
            PUSH_MAIN,
            &format!("refs/heads/main:{cafe}"),
        ],
    );
    assert!(!output.status.success());
    let report = String::from_utf8_lossy(&output.stdout);
    assert!(report.contains("(stale info)"), "{report}");
    assert!(report.contains("(atomic push failed)"), "{report}");
    std::fs::remove_file(hook).expect("remove the hook");
    let found = assert_healthy(&world);
    assert_eq!(found.refs[MAIN], bob.work.rev("HEAD"));
    assert_eq!(found.refs[cafe], base);
}

#[cfg(unix)]
fn make_executable(path: &std::path::Path) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
}

#[test]
fn t9a_dry_run_force_if_includes_and_non_ascii_refs() {
    let world = world();
    let (alice, _) = pair(&world);
    alice.work.git(&["branch", "café"]);
    ok(&alice, &["fetch", "--quiet", "origin"]);
    let before = world.drive.paths();
    let dry = run(
        &alice,
        &["push", "--dry-run", "--porcelain", "origin", "café"],
    );
    assert!(dry.status.success(), "{}", text(&dry));
    assert_eq!(world.drive.paths(), before, "a dry run uploads nothing");
    ok(
        &alice,
        &[
            "push",
            "--force-with-lease",
            "--force-if-includes",
            "--atomic",
            "origin",
            "main",
            "café",
        ],
    );
    let leased = run(
        &alice,
        &[
            "push",
            "--porcelain",
            &format!("--force-with-lease=refs/heads/café:{}", "0".repeat(40)),
            "origin",
            "café:café",
        ],
    );
    assert!(text(&leased).contains("up to date"), "{}", text(&leased));
    assert!(assert_healthy(&world).refs.contains_key("refs/heads/café"));
}

#[test]
fn t9d_annotated_tags_follow_an_ordinary_fetch() {
    let world = world();
    let (alice, bob) = pair(&world);
    alice.work.commit_file("g", b"1\n", "c1");
    alice.publish(&[PUSH_MAIN]);
    ok(&bob, &["fetch", "--quiet", "origin"]);
    // The tag arrives in a later push, after the commit it names.
    alice
        .work
        .git(&["tag", "--annotate", "--message", "late", "late"]);
    alice.publish(&["refs/tags/late:refs/tags/late"]);
    ok(&bob, &["fetch", "origin"]);
    assert_eq!(
        bob.work.rev("refs/tags/late"),
        alice.work.rev("refs/tags/late")
    );
    // And one that arrives together with its commit.
    alice.work.commit_file("h", b"2\n", "c2");
    alice
        .work
        .git(&["tag", "--annotate", "--message", "next", "next"]);
    alice.publish(&[PUSH_MAIN]);
    alice.publish(&["refs/tags/next:refs/tags/next"]);
    ok(&bob, &["fetch", "origin"]);
    assert_eq!(
        bob.work.rev("refs/tags/next"),
        alice.work.rev("refs/tags/next")
    );
}

#[test]
fn t9d_shallow_and_partial_clones_leave_nothing_behind() {
    let world = world();
    let (alice, _) = pair(&world);
    for option in ["--depth=1", "--filter=blob:none"] {
        let target = world.directory("refused");
        let path = target.display().to_string();
        let output = run(&alice, &["clone", option, &remote(&alice).url, &path]);
        assert!(!output.status.success(), "{option} succeeded");
        assert!(
            text(&output).contains("does not support shallow or partial"),
            "{}",
            text(&output)
        );
        assert!(!target.exists(), "{option} left a directory");
    }
}

#[test]
fn t9d_refused_filters_explain_how_to_clean_up() {
    let world = world();
    let (alice, bob) = pair(&world);
    alice.work.commit_file("g", b"1\n", "c1");
    alice.publish(&[PUSH_MAIN]);
    let refused = run(&bob, &["fetch", "--filter=blob:none", "origin"]);
    assert!(!refused.status.success());
    let message = text(&refused);
    let commands: Vec<&str> = message
        .lines()
        .map(str::trim)
        .filter(|l| l.starts_with("git config --unset"))
        .collect();
    assert_eq!(commands.len(), 2, "{message}");
    for command in commands {
        let args: Vec<&str> = command.split_whitespace().skip(1).collect();
        bob.work.git(&args);
    }
    let again = run(&bob, &["fetch", "origin"]);
    assert!(
        again.status.success(),
        "cleanup was not enough: {}",
        text(&again)
    );
    assert_eq!(bob.work.rev("origin/main"), alice.work.rev("HEAD"));
}

/// `main` with two unresolved conflicts, mirrored into a bare-like clone.
fn conflicted(world: &World) -> Client {
    let direct = world.direct("direct");
    world.init(&direct, mixed());
    let base = direct.work.commit_file("f", b"0\n", "c0");
    direct.publish(&[PUSH_MAIN, "refs/heads/main:refs/heads/old"]);
    direct.compact().expect("compact");
    let mounts = ["one", "two"].map(|name| {
        let (client, mount) = stale_mount(world, name);
        client.fetch().expect("fetch");
        branch_at(&client, "main", base);
        client.work.commit_file(name, name.as_bytes(), name);
        client.publish(&[PUSH_MAIN]);
        mount
    });
    mounts.iter().for_each(|m| m.flush());
    direct.fetch().expect("fetch");
    assert_eq!(assert_healthy(world).conflicts.len(), 2);
    direct
}

#[test]
fn t9c_prune_leaves_conflicts_alone() {
    let world = world();
    let direct = conflicted(&world);
    let pruned = run(
        &direct,
        &["push", "--prune", "origin", "refs/heads/*:refs/heads/*"],
    );
    assert!(pruned.status.success(), "{}", text(&pruned));
    let found = assert_healthy(&world);
    assert!(
        !found.refs.contains_key("refs/heads/old"),
        "prune did not prune"
    );
    assert_eq!(found.conflicts.len(), 2);
}

#[test]
fn t9c_mirror_needs_permission_to_delete_conflicts() {
    let world = world();
    let direct = conflicted(&world);
    // A mirror that never fetched the conflicts would delete them.
    for (name, _) in direct.state().expect("state").conflicts {
        direct.work.git(&["update-ref", "-d", &name]);
    }
    direct
        .work
        .git(&["config", "remote.origin.mirror", "false"]);
    let refused = run(&direct, &["push", "--mirror", "--porcelain", "origin"]);
    assert!(!refused.status.success());
    assert!(
        text(&refused).contains("allow-conflict-delete"),
        "{}",
        text(&refused)
    );
    assert_eq!(assert_healthy(&world).conflicts.len(), 2);
    let allowed = run(
        &direct,
        &["push", "--mirror", "-o", "allow-conflict-delete", "origin"],
    );
    assert!(allowed.status.success(), "{}", text(&allowed));
    assert!(assert_healthy(&world).conflicts.is_empty());
}

#[test]
fn signed_pushes_are_refused_cleanly() {
    let world = world();
    let (alice, _) = pair(&world);
    alice.work.commit_file("g", b"1\n", "c1");
    let signed = run(&alice, &["push", "--signed", "origin", "main"]);
    assert!(!signed.status.success(), "{}", text(&signed));
    assert_healthy(&world);
}
