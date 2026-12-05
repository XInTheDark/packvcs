//! The simulated Drive served over a Unix socket, so that the real
//! `git-remote-packvcs` can talk to it: `packvcs::sim://<socket>#<target>`.

mod client;
mod server;
mod wire;

pub use client::SimConnector;
pub use server::SimServer;

/// The target naming the direct transport; other targets name mounts.
pub const DIRECT: &str = "direct";
/// Carries the virtual time into processes the harness starts.
pub const CLOCK_VARIABLE: &str = "PACKVCS_SIM_CLOCK";
