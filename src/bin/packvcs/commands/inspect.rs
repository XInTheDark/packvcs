//! `status`, `verify` and `doctor`.

use packvcs::admin::{self, FileTotal};
use packvcs::backend::DurabilityClass;
use packvcs::env::Env;
use packvcs::gitcli::plain_command;
use packvcs::repo::{Guard, Repository};
use packvcs::{Error, Result};

use crate::target::{connector, open};

fn files(label: &str, total: FileTotal) {
    let mib = total.bytes as f64 / f64::from(1 << 20);
    println!("{label}: {} files, {mib:.1} MiB", total.count);
}

fn transport(durability: DurabilityClass) -> &'static str {
    match durability {
        DurabilityClass::DirectConfirmed => "direct (uploads confirmed)",
        DurabilityClass::MountBestEffort => "mounted directory (uploads not confirmed)",
    }
}

pub fn status(env: &Env, repository: &str) -> Result<()> {
    let s = admin::status(&open(env, repository)?)?;
    println!("repository: {} ({})", s.repo_uuid, s.object_format.name());
    println!("transport: {}", transport(s.durability));
    println!("HEAD: {}", s.head);
    println!("refs: {}, conflicts: {}", s.refs, s.conflicts.len());
    for (name, conflict) in &s.conflicts {
        println!("  {} {} {name}", conflict.oid, conflict.target);
    }
    println!(
        "manifest: {}{}",
        s.manifest_sequence,
        if s.manifest_tips.len() > 1 {
            " (forked; compact to seal)"
        } else {
            ""
        }
    );
    println!(
        "pushes: {} to compact, {} arriving, {} quarantined",
        s.live_ops, s.pending_ops, s.quarantined_ops
    );
    files("packs", s.packs);
    files("chunk packs", s.chunk_packs);
    files("quarantine", s.quarantine);
    println!("files awaiting deletion: {}", s.awaiting_deletion);
    println!("compactors: {}", s.compactors.join(", "));
    let may = if s.may_compact { "may" } else { "may not" };
    println!("this installation: {} ({may} compact)", s.client_id);
    for lease in s.leases {
        println!("lease held by {} until {}", lease.client, lease.expires);
    }
    Ok(())
}

pub fn verify(env: &Env, repository: &str) -> Result<()> {
    let report = packvcs::verify::verify(&open(env, repository)?)?;
    for note in &report.notes {
        println!("note: {note}");
    }
    for problem in &report.problems {
        println!("problem: {problem}");
    }
    println!(
        "checked {} containers, {} objects, {} chunks",
        report.containers, report.objects, report.chunks
    );
    if !report.is_clean() {
        return Err(Error::Integrity(format!(
            "{} problems found",
            report.problems.len()
        )));
    }
    println!("no problems found");
    Ok(())
}

fn tool(name: &str, argument: &str, command: &mut std::process::Command) -> Result<()> {
    let output = command
        .arg(argument)
        .output()
        .map_err(|e| Error::Transport(format!("cannot run {name}: {e}")))?;
    let text = String::from_utf8_lossy(&output.stdout);
    println!("{}", text.lines().next().unwrap_or(name));
    Ok(())
}

pub fn doctor(env: &Env, repository: &str, reset_watermarks: bool) -> Result<()> {
    println!("client id: {}", env.client_id);
    println!("state directory: {}", env.dirs.state.display());
    println!("cache directory: {}", env.dirs.cache.display());
    tool("git", "version", &mut plain_command())?;
    let connector = connector(repository)?;
    if connector.duplicate_admin()?.is_some() {
        let rclone = std::env::var_os("PACKVCS_RCLONE").unwrap_or_else(|| "rclone".into());
        tool("rclone", "version", &mut std::process::Command::new(rclone))?;
    }
    let backend = connector.connect(env)?;
    let capabilities = backend.fs_info()?;
    println!("transport: {}", transport(backend.durability_class()));
    if backend.durability_class() == DurabilityClass::DirectConfirmed
        && capabilities.hashes.is_empty()
    {
        println!("the remote offers no hashes: every upload is read back to confirm it");
    }
    let repo = Repository::open(env.clone(), backend)?;
    if reset_watermarks {
        repo.reset_watermarks()?;
        println!("watermarks reset");
    }
    let view = repo.view(Guard::Reader)?;
    println!(
        "repository is readable: {} refs, manifest {}",
        view.state().refs.len(),
        view.effective.seq
    );
    Ok(())
}
