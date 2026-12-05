//! `set-head`, `policy`, `conflicts` and `restore`.

use packvcs::admin;
use packvcs::env::Env;
use packvcs::ids::ContentId;
use packvcs::meta::policy::{MOUNT_GRACE_SECONDS, Policy};
use packvcs::repo::Guard;
use packvcs::{Error, Result};

use crate::cli::{ConflictCommand, PolicyCommand, PolicySet};
use crate::target::open;

fn published(change: Option<ContentId>) {
    match change {
        Some(id) => println!("published as push {}", id.short()),
        None => println!("nothing to change"),
    }
}

pub fn set_head(env: &Env, repository: &str, branch: &str) -> Result<()> {
    published(admin::set_head(&open(env, repository)?, branch)?);
    Ok(())
}

fn apply(policy: &mut Policy, set: &PolicySet) {
    if let Some(compactors) = &set.designated_compactors {
        policy.compaction.designated_compactors = compactors.clone();
    }
    let gc = &mut policy.gc;
    let fields = [
        (&mut gc.orphan_grace_seconds, set.orphan_grace),
        (&mut gc.tombstone_grace_seconds, set.tombstone_grace),
        (&mut gc.manifest_grace_seconds, set.manifest_grace),
        (&mut gc.op_grace_seconds, set.op_grace),
    ];
    for (field, own) in fields {
        *field = own.or(set.grace).unwrap_or(*field);
        if set.fuse_grace {
            *field = (*field).max(MOUNT_GRACE_SECONDS);
        }
    }
    if let Some(seconds) = set.dead_data {
        policy.retention.dead_data_seconds = seconds;
    }
    if let Some(threshold) = set.auto_compact_threshold {
        policy.compaction.auto_compact_op_threshold = threshold;
    }
    if let Some(ttl) = set.lease_ttl {
        policy.compaction.lease_ttl_seconds = ttl;
    }
}

pub fn policy(env: &Env, command: PolicyCommand) -> Result<()> {
    match command {
        PolicyCommand::Show { repository } => {
            let view = open(env, &repository)?.view(Guard::Reader)?;
            let text = serde_json::to_string_pretty(&view.state().policy)
                .map_err(|e| Error::Io(e.to_string()))?;
            println!("{text}");
        }
        PolicyCommand::Set(set) => {
            let repo = open(env, &set.repository)?;
            let change = |policy: &mut Policy| apply(policy, &set);
            published(admin::set_policy(&repo, change, set.force_unsafe_grace)?);
        }
    }
    Ok(())
}

pub fn conflicts(env: &Env, command: ConflictCommand) -> Result<()> {
    match command {
        ConflictCommand::List { repository } => {
            let view = open(env, &repository)?.view(Guard::Reader)?;
            for (name, conflict) in &view.state().conflicts {
                println!("{} {} {name}", conflict.oid, conflict.target);
            }
        }
        ConflictCommand::Drop {
            repository,
            references,
        } => {
            let id = admin::drop_conflicts(&open(env, &repository)?, &references)?;
            published(Some(id));
        }
    }
    Ok(())
}

pub fn restore(env: &Env, repository: &str, request: Option<(String, String)>) -> Result<()> {
    let repo = open(env, repository)?;
    if let Some((commit, reference)) = request {
        let id = admin::restore(&repo, commit.parse()?, &reference)?;
        published(Some(id));
        return Ok(());
    }
    let found = admin::restorable(&repo)?;
    if found.is_empty() {
        println!("nothing in quarantine is unreachable");
    }
    let keep = repo
        .view(Guard::Reader)?
        .state()
        .policy
        .retention
        .dead_data_seconds;
    for entry in found {
        let left = (entry.quarantined_at + keep).saturating_sub(env.now());
        println!(
            "{} {} (about {} days left)",
            entry.oid,
            entry.summary,
            left / 86_400
        );
    }
    Ok(())
}
