//! Worlds whose clients use the binaries just built.

use std::path::PathBuf;
use std::process::Output;

use packvcs::ids::ObjectFormat;
use packvcs::testing::harness::{Client, World};

pub fn binaries() -> PathBuf {
    let helper = PathBuf::from(env!("CARGO_BIN_EXE_git-remote-packvcs"));
    helper.parent().expect("binary directory").to_path_buf()
}

pub fn world() -> World {
    World::over_git(&binaries(), ObjectFormat::Sha1)
}

pub fn world_with(format: ObjectFormat) -> World {
    World::over_git(&binaries(), format)
}

/// Runs `git` in a client's repository against the simulator.
pub fn run(client: &Client, args: &[&str]) -> Output {
    let remote = client.remote.as_ref().expect("a git world");
    remote
        .command(&client.work)
        .args(args)
        .output()
        .expect("run git")
}

/// Runs `git` in a client's repository and expects success.
pub fn ok(client: &Client, args: &[&str]) -> String {
    let output = run(client, args);
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        text(&output)
    );
    text(&output)
}

pub fn text(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}
