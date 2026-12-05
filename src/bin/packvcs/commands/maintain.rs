//! `compact`, `gc` and `dedupe`.

use packvcs::compact::{DedupeOutcome, Options, Report, Task, dedupe_phase, maintain};
use packvcs::env::Env;
use packvcs::{Error, Result};

use crate::cli::{Authority, Compact};
use crate::target::connector;

fn run(env: &Env, authority: &Authority, task: Task, full: bool) -> Result<Report> {
    let options = Options {
        full,
        takeover: authority.takeover,
        force: authority.force,
    };
    maintain(
        env,
        connector(&authority.repository)?.as_ref(),
        task,
        &options,
    )
}

fn describe(report: &Report) {
    match report.manifest {
        Some(id) => println!("wrote manifest {}", id.short()),
        None => println!("nothing needed writing"),
    }
    if report.folded > 0 {
        println!("folded {} pushes", report.folded);
    }
    for id in &report.quarantined {
        println!("quarantined push {} (its data is missing)", id.short());
    }
    if !report.deleted.is_empty() {
        println!("deleted {} expired files", report.deleted.len());
    }
    if report.orphans > 0 {
        println!(
            "{} unreferenced files await their grace period",
            report.orphans
        );
    }
}

pub fn compact(env: &Env, arguments: &Compact) -> Result<()> {
    describe(&run(
        env,
        &arguments.authority,
        Task::Compact,
        arguments.full,
    )?);
    Ok(())
}

pub fn gc(env: &Env, authority: &Authority) -> Result<()> {
    describe(&run(env, authority, Task::Gc, false)?);
    Ok(())
}

pub fn dedupe(env: &Env, repository: &str) -> Result<()> {
    let connector = connector(repository)?;
    match dedupe_phase(env, connector.as_ref())? {
        DedupeOutcome::Done => println!("duplicates removed"),
        DedupeOutcome::NotApplicable => {
            return Err(Error::Usage(
                "this transport cannot hold duplicate files; use an rclone:// address".into(),
            ));
        }
        DedupeOutcome::Busy => {
            return Err(Error::Skipped(
                "other packvcs sessions on this machine are active; try again later".into(),
            ));
        }
    }
    Ok(())
}
