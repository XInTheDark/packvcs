//! Pieces shared by the scenarios.

use std::collections::BTreeSet;

use crate::ids::Oid;
use crate::meta::layout::SWEPT_DIRS;
use crate::meta::{CdcConfig, Manifest, policy::Policy};
use crate::repo::{Guard, InitOptions};
use crate::state::eval::RefState;
use crate::testing::clock::{DAY, HOUR};
use crate::testing::fuse::FakeMount;
use crate::testing::harness::{Client, World};

pub const MAIN: &str = "refs/heads/main";
pub const PUSH_MAIN: &str = "refs/heads/main:refs/heads/main";
/// Seconds a compactor waits after writing its lease.
pub const SETTLE: u64 = 2;
/// Margin around deadlines probed with whole compactions, whose random settle
/// time moves the clock by up to three seconds. Expiry unit tests probe one
/// second either side.
pub const MARGIN: u64 = 5;
/// The grace period of repositories shared with mounted clients.
pub const GRACE: u64 = 14 * DAY;

/// Chunking small enough that tests need not move megabytes.
pub fn small_chunks() -> CdcConfig {
    CdcConfig {
        min_blob_size: 256 << 10,
        min_chunk_size: 4 << 10,
        avg_chunk_size: 16 << 10,
        max_chunk_size: 64 << 10,
        ..CdcConfig::default()
    }
}

/// Deterministic incompressible bytes.
pub fn noise(seed: u64, length: usize) -> Vec<u8> {
    let mut hasher = blake3::Hasher::new();
    hasher.update(&seed.to_le_bytes());
    let mut out = vec![0; length];
    hasher.finalize_xof().fill(&mut out);
    out
}

pub fn mixed() -> InitOptions {
    InitOptions {
        mixed_clients: true,
        ..InitOptions::default()
    }
}

/// A mounted client whose listing cache outlives the scenario.
pub fn stale_mount(world: &World, name: &str) -> (Client, FakeMount) {
    world.mounted(name, 1_000 * DAY)
}

pub fn quick_mount(world: &World, name: &str) -> (Client, FakeMount) {
    world.mounted(name, HOUR)
}

pub fn state(client: &Client) -> RefState {
    client.state().expect("remote state")
}

pub fn main_of(client: &Client) -> Oid {
    state(client).refs[MAIN]
}

/// The values preserved as conflicts of `target`.
pub fn conflicts_on(state: &RefState, target: &str) -> BTreeSet<Oid> {
    state
        .conflicts
        .values()
        .filter(|c| c.target == target)
        .map(|c| c.oid)
        .collect()
}

pub fn effective(client: &Client) -> Manifest {
    let repo = client.open().expect("open");
    repo.view(Guard::Reader).expect("view").effective
}

pub fn policy(client: &Client) -> Policy {
    state(client).policy
}

/// Gives `client` the same commits as `source` without going through the remote.
pub fn copy_history(client: &Client, source: &Client, branch: &str) {
    let path = source.work.root.display().to_string();
    let spec = format!("+refs/heads/{branch}:refs/heads/imported/{branch}");
    client.work.git(&["fetch", "--quiet", &path, &spec]);
}

/// Checks out `branch` at `start` and returns to it for further commits.
pub fn branch_at(client: &Client, branch: &str, start: Oid) {
    client
        .work
        .git(&["checkout", "--quiet", "-B", branch, &start.to_string()]);
}

/// Files of the repository directories, as the drive holds them.
pub fn stored(world: &World) -> BTreeSet<String> {
    world
        .drive
        .paths()
        .into_iter()
        .filter(|p| SWEPT_DIRS.iter().any(|d| p.starts_with(&format!("{d}/"))))
        .collect()
}

pub fn under(world: &World, dir: &str) -> BTreeSet<String> {
    stored(world)
        .into_iter()
        .filter(|p| p.starts_with(&format!("{dir}/")))
        .collect()
}
