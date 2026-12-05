//! What a user does: commit, fetch, push in various ways, and settle conflicts.

use super::rng::Rng;
use crate::ids::Oid;
use crate::push::PushOptions;
use crate::testing::harness::Client;

pub(super) const BRANCHES: [&str; 3] = ["main", "dev", "topic"];

fn full(branch: &str) -> String {
    format!("refs/heads/{branch}")
}

fn has(client: &Client, revision: &str) -> bool {
    client
        .work
        .output(&["rev-parse", "--verify", "--quiet", revision])
        .status
        .success()
}

/// Checks out `branch`, starting it from the remote's copy if it is new here.
fn switch(client: &Client, branch: &str) {
    if has(client, &full(branch)) {
        client.work.git(&["checkout", "--quiet", "--force", branch]);
        return;
    }
    let remote = format!("refs/remotes/origin/{branch}");
    if has(client, &remote) {
        client
            .work
            .git(&["checkout", "--quiet", "--force", "-B", branch, &remote]);
    } else if has(client, "HEAD") {
        client
            .work
            .git(&["checkout", "--quiet", "--force", "-B", branch]);
    } else {
        client.work.git(&["symbolic-ref", "HEAD", &full(branch)]);
    }
}

fn contents(rng: &mut Rng) -> (String, Vec<u8>) {
    if rng.chance(15) {
        // Large enough to be chunked under the fuzzer's settings.
        let mut data = vec![0; 80 << 10];
        let mut hasher = blake3::Hasher::new();
        hasher.update(&rng.below(4).to_le_bytes());
        hasher.finalize_xof().fill(&mut data);
        let at = rng.index(data.len());
        data[at] = rng.next() as u8;
        return (format!("blob{}.bin", rng.below(3)), data);
    }
    let lines: String = (0..rng.below(20) + 1)
        .map(|n| format!("line {n} {}\n", rng.below(1_000)))
        .collect();
    (
        format!("dir{}/file{}.txt", rng.below(2), rng.below(5)),
        lines.into_bytes(),
    )
}

pub(super) fn commit(client: &Client, rng: &mut Rng) {
    let branch = BRANCHES[rng.index(BRANCHES.len())];
    switch(client, branch);
    let other = format!(
        "refs/remotes/origin/{}",
        BRANCHES[rng.index(BRANCHES.len())]
    );
    if rng.chance(15) && has(client, "HEAD") && has(client, &other) {
        let merged = client.work.output(&[
            "merge",
            "--quiet",
            "--no-edit",
            "--allow-unrelated-histories",
            "-X",
            "ours",
            &other,
        ]);
        if !merged.status.success() {
            client.work.output(&["merge", "--abort"]);
        }
    }
    let (path, data) = contents(rng);
    client
        .work
        .commit_file(&path, &data, &format!("c{}", rng.below(1_000_000)));
    if rng.chance(8) {
        let name = format!("v{}", rng.below(1_000_000));
        client
            .work
            .output(&["tag", "--annotate", "--message", &name, &name]);
    }
}

fn local_tags(client: &Client) -> Vec<String> {
    let listed = client
        .work
        .git(&["for-each-ref", "--format=%(refname)", "refs/tags"]);
    listed.lines().map(str::to_string).collect()
}

/// One push of a random kind. Rejections are ordinary outcomes.
pub(super) fn push(client: &Client, rng: &mut Rng) -> crate::Result<()> {
    let branches: Vec<&str> = BRANCHES
        .into_iter()
        .filter(|b| has(client, &full(b)))
        .collect();
    let Some(&branch) = rng.pick(&branches) else {
        return Ok(());
    };
    let spec = format!("refs/heads/{branch}:refs/heads/{branch}");
    let mut options = PushOptions::default();
    let specs: Vec<String> = match rng.below(100) {
        0..40 => vec![spec],
        40..52 => vec![format!("+{spec}")],
        52..64 => {
            let seen = format!("refs/remotes/origin/{branch}");
            let expected = has(client, &seen).then(|| client.work.rev(&seen));
            options.leases.insert(full(branch), expected);
            vec![spec]
        }
        64..78 => {
            options.atomic = true;
            let other = branches[rng.index(branches.len())];
            let mut specs = vec![spec.clone()];
            if other != branch {
                specs.push(format!("refs/heads/{other}:refs/heads/{other}"));
            }
            specs
        }
        78..84 if branch != "main" => vec![format!(":refs/heads/{branch}")],
        _ => match rng.pick(&local_tags(client)) {
            Some(tag) => vec![format!("{tag}:{tag}")],
            None => vec![spec],
        },
    };
    let specs: Vec<&str> = specs.iter().map(String::as_str).collect();
    client.push_with(&specs, &options).map(drop)
}

/// Merges one conflict into its target and pushes the result with its removal.
pub(super) fn resolve(client: &Client, rng: &mut Rng) -> crate::Result<()> {
    client.fetch()?;
    let state = client.state()?;
    let conflicts: Vec<(String, String, Oid)> = state
        .conflicts
        .iter()
        .map(|(n, c)| (n.clone(), c.target.clone(), c.oid))
        .collect();
    let Some((name, target, oid)) = rng.pick(&conflicts).cloned() else {
        return Ok(());
    };
    let Some(branch) = target.strip_prefix("refs/heads/") else {
        return Ok(());
    };
    let Some(current) = state.refs.get(&target) else {
        return Ok(());
    };
    client.work.git(&[
        "checkout",
        "--quiet",
        "--force",
        "-B",
        branch,
        &current.to_string(),
    ]);
    let merged = client.work.output(&[
        "merge",
        "--quiet",
        "--no-edit",
        "--allow-unrelated-histories",
        "-X",
        "ours",
        &oid.to_string(),
    ]);
    if !merged.status.success() {
        client.work.output(&["merge", "--abort"]);
        return Ok(());
    }
    client.work.commit("settle a conflict");
    let specs = [format!(":{name}"), format!("refs/heads/{branch}:{target}")];
    let specs: Vec<&str> = specs.iter().map(String::as_str).collect();
    client.push(&specs).map(drop)
}
