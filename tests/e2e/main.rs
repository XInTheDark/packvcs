//! Layer 2 (SPEC §5.1): real `git` and the real `git-remote-packvcs` against the
//! simulated Drive.

mod background;
mod basics;
mod cli;
mod git_options;
mod shallow;
mod support;

/// The fault matrix again, with real `git` doing the pushing and fetching.
mod scenarios {
    packvcs::scenario_tests!(crate::support::world);
}
