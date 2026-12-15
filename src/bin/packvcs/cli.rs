//! Command-line grammar.
//!
//! `<REPOSITORY>` is the name of a `packvcs::` remote of the current git
//! repository, or an address: `rclone://<remote>:<path>`, `rclone-rc://…`, or a
//! directory. `init`, `clone` and `setup-remote` take an address only.

use std::path::PathBuf;

use clap::{Args, Parser, Subcommand};

use crate::units::{duration, size};

const REPOSITORY: &str = "A packvcs remote of the current git repository, or a repository address";
const ADDRESS: &str = "A repository address, such as rclone://gdrive:repos/project, or a directory";

#[derive(Debug, Parser)]
#[command(name = "packvcs", version, about)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Create a repository
    Init(Init),
    /// Clone a repository with git and fetch its conflict refs
    Clone {
        #[arg(help = ADDRESS)]
        repository: String,
        /// Where to clone to [default: the last part of the address]
        directory: Option<PathBuf>,
        /// Options for git clone, after `--`, such as `-- --depth 1` or
        /// `-- --filter=blob:none`
        #[arg(last = true)]
        git_options: Vec<String>,
    },
    /// Add or update a git remote in the current repository
    SetupRemote {
        /// Name of the git remote, such as origin
        name: String,
        #[arg(help = ADDRESS)]
        repository: String,
    },
    /// Summarize a repository
    Status {
        #[arg(help = REPOSITORY)]
        repository: String,
    },
    /// Fold pushes into a new manifest and repack (rclone only)
    Compact(Compact),
    /// Delete expired data without repacking (rclone only)
    Gc(Authority),
    /// Remove duplicate files that Drive allows (rclone only)
    Dedupe {
        #[arg(help = REPOSITORY)]
        repository: String,
    },
    /// Change the branch HEAD points at
    SetHead {
        #[arg(help = REPOSITORY)]
        repository: String,
        /// Branch name or full ref for HEAD to point at
        branch: String,
    },
    /// Show or change repository policy
    #[command(subcommand)]
    Policy(PolicyCommand),
    /// List or discard preserved divergent refs
    #[command(subcommand)]
    Conflicts(ConflictCommand),
    /// Recover history that only quarantine still holds
    Restore {
        #[arg(help = REPOSITORY)]
        repository: String,
        /// Commit to bring back; omit to list candidates
        #[arg(requires = "reference")]
        commit: Option<String>,
        /// Ref to create, such as refs/heads/recovered
        reference: Option<String>,
    },
    /// Download and check everything the repository depends on
    Verify {
        #[arg(help = REPOSITORY)]
        repository: String,
    },
    /// Check the tools, the transport and the repository
    Doctor {
        #[arg(help = REPOSITORY)]
        repository: String,
        /// Forget the manifests seen here, after a deliberate rollback
        #[arg(long)]
        reset_watermarks: bool,
    },
    /// Print this installation's id
    ClientId,
}

#[derive(Debug, Args)]
pub struct Init {
    /// Where to create it: a repository address or a directory, not a remote name
    pub repository: String,
    /// Git's hash algorithm for the repository
    #[arg(long, default_value = "sha1", value_parser = ["sha1", "sha256"])]
    pub object_format: String,
    /// Branch that HEAD points at
    #[arg(long, default_value = "main")]
    pub initial_branch: String,
    /// Installations allowed to compact (default: `*`, any installation with direct access)
    #[arg(long, value_delimiter = ',')]
    pub designated_compactors: Vec<String>,
    /// Mounted-directory clients will push too: use 14-day grace periods
    #[arg(long)]
    pub mixed_clients: bool,
    /// Set every grace period, such as 72h [default: 72h, or 14d for mounted clients]
    #[arg(long, value_name = "DURATION", value_parser = duration)]
    pub grace: Option<u64>,
    #[command(flatten)]
    pub chunking: Chunking,
    /// Permit grace periods under one hour (for tests)
    #[arg(long)]
    pub force_unsafe_grace: bool,
}

/// Content-defined chunking parameters, fixed for the life of the repository.
#[derive(Debug, Args)]
pub struct Chunking {
    /// Never chunk files smaller than this [default: 2M]
    #[arg(long, value_name = "SIZE", value_parser = size)]
    pub cdc_min_blob: Option<u64>,
    /// Smallest chunk [default: 256K]
    #[arg(long, value_name = "SIZE", value_parser = size)]
    pub cdc_min_chunk: Option<u64>,
    /// Average chunk [default: 1M]
    #[arg(long, value_name = "SIZE", value_parser = size)]
    pub cdc_avg_chunk: Option<u64>,
    /// Largest chunk [default: 4M]
    #[arg(long, value_name = "SIZE", value_parser = size)]
    pub cdc_max_chunk: Option<u64>,
    /// FastCDC normalization level, 1 to 3 [default: 2]
    #[arg(long, value_name = "LEVEL")]
    pub cdc_normalization: Option<u32>,
    /// Always chunk files larger than this [default: 128M]
    #[arg(long, value_name = "SIZE", value_parser = size)]
    pub cdc_text_ceiling: Option<u64>,
}

#[derive(Debug, Args)]
pub struct Authority {
    #[arg(help = REPOSITORY)]
    pub repository: String,
    /// Act on a policy change naming this installation that nobody folded
    #[arg(long)]
    pub takeover: bool,
    /// Proceed without being a designated compactor
    #[arg(long)]
    pub force: bool,
}

#[derive(Debug, Args)]
pub struct Compact {
    #[command(flatten)]
    pub authority: Authority,
    /// Rewrite every pack
    #[arg(long)]
    pub full: bool,
}

#[derive(Debug, Subcommand)]
pub enum PolicyCommand {
    /// Print the policy as JSON
    Show {
        #[arg(help = REPOSITORY)]
        repository: String,
    },
    /// Change the policy
    Set(Box<PolicySet>),
}

#[derive(Debug, Args)]
pub struct PolicySet {
    #[arg(help = REPOSITORY)]
    pub repository: String,
    /// Installations allowed to compact (`*` for any)
    #[arg(long, value_delimiter = ',')]
    pub designated_compactors: Option<Vec<String>>,
    /// Raise every grace period to at least 14 days, as mounted clients need
    #[arg(long)]
    pub fuse_grace: bool,
    /// Set every grace period, such as 72h or 14d
    #[arg(long, value_name = "DURATION", value_parser = duration)]
    pub grace: Option<u64>,
    /// Wait before deleting files that nothing refers to
    #[arg(long, value_name = "DURATION", value_parser = duration)]
    pub orphan_grace: Option<u64>,
    /// Wait before deleting replaced packs and indexes
    #[arg(long, value_name = "DURATION", value_parser = duration)]
    pub tombstone_grace: Option<u64>,
    /// Wait before deleting old manifests
    #[arg(long, value_name = "DURATION", value_parser = duration)]
    pub manifest_grace: Option<u64>,
    /// Wait before deleting compacted pushes
    #[arg(long, value_name = "DURATION", value_parser = duration)]
    pub op_grace: Option<u64>,
    /// How long dead data stays recoverable
    #[arg(long, value_name = "DURATION", value_parser = duration)]
    pub dead_data: Option<u64>,
    /// Compact after a push once this many pushes are pending; 0 disables
    #[arg(long, value_name = "COUNT")]
    pub auto_compact_threshold: Option<u64>,
    /// How long a compaction lease lasts without renewal
    #[arg(long, value_name = "DURATION", value_parser = duration)]
    pub lease_ttl: Option<u64>,
    /// Permit grace periods under one hour (for tests)
    #[arg(long)]
    pub force_unsafe_grace: bool,
}

#[derive(Debug, Subcommand)]
pub enum ConflictCommand {
    /// List conflict refs and the refs they belong to
    List {
        #[arg(help = REPOSITORY)]
        repository: String,
    },
    /// Discard conflict refs without merging them
    Drop {
        #[arg(help = REPOSITORY)]
        repository: String,
        /// Full names of the conflict refs, as `conflicts list` prints them
        #[arg(required = true)]
        references: Vec<String>,
    },
}
