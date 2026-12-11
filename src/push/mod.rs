//! Push: validate, send what the remote lacks, publish one op (SPEC §2.6).

mod head;
mod payload;
mod select;
mod submit;
mod validate;

use std::collections::BTreeMap;

pub use submit::{Draft, submit};

use self::payload::Payload;
use self::validate::{Change, Planned, Validator};
use crate::backend::{DurabilityClass, parallel};
use crate::error::{Error, Result};
use crate::format::envelope::ContainerKind;
use crate::format::writer::BuiltContainer;
use crate::gitcli::Git;
use crate::ids::{ContentId, Oid};
use crate::meta::policy::MOUNT_MINIMUM_GRACE_SECONDS;
use crate::repo::{Guard, RepoView, Repository};

pub const ALLOW_CONFLICT_DELETE: &str = "allow-conflict-delete";
pub const ALLOW_SHORT_FUSE_GRACE: &str = "allow-short-fuse-grace";
const ATOMIC_SIBLING: &str = "atomic push failed";

/// One `push <+><src>:<dst>` request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RefSpec {
    pub force: bool,
    /// `None` deletes the target.
    pub source: Option<String>,
    pub target: String,
}

#[derive(Clone, Debug, Default)]
pub struct PushOptions {
    pub atomic: bool,
    pub dry_run: bool,
    pub force: bool,
    /// Compare-and-swap expectations; `None` expects the ref to be absent.
    pub leases: BTreeMap<String, Option<Oid>>,
    pub push_options: Vec<String>,
}

impl PushOptions {
    pub fn has(&self, option: &str) -> bool {
        self.push_options.iter().any(|o| o == option)
    }
}

#[derive(Debug, Default)]
pub struct PushReport {
    /// Each target with its rejection reason, if rejected.
    pub results: Vec<(String, Option<String>)>,
    pub op: Option<ContentId>,
    /// Live ops after this push, as far as this client saw.
    pub live_ops: usize,
    /// Whether this installation should compact now.
    pub compaction_due: bool,
}

impl PushReport {
    pub fn all_accepted(&self) -> bool {
        self.results.iter().all(|(_, error)| error.is_none())
    }

    fn rejecting(specs: &[RefSpec], reason: &str) -> Self {
        PushReport {
            results: specs
                .iter()
                .map(|s| (s.target.clone(), Some(reason.to_string())))
                .collect(),
            ..PushReport::default()
        }
    }
}

pub fn push(
    repo: &Repository,
    local: &Git,
    specs: &[RefSpec],
    options: &PushOptions,
) -> Result<PushReport> {
    let shallow = require_same_format(repo, local)?;
    let view = repo.view(Guard::Reader)?;
    if fuse_grace_too_short(repo, &view, options) {
        return Ok(PushReport::rejecting(
            specs,
            "FUSE push blocked: remote orphan_grace_seconds < 7d",
        ));
    }
    let mut plan = Validator {
        env: &repo.env,
        view: &view,
        local,
        revisions: local.presence()?.into(),
        specs,
        options,
    }
    .plan()?;
    let atomic = is_atomic(&plan, options);
    if atomic && plan.iter().any(|p| p.outcome.is_err()) {
        fail_siblings(&mut plan);
    }
    let mut draft = collect(&plan, atomic);
    let nothing = draft.updates.is_empty() && draft.resolutions.is_empty();
    if options.dry_run || nothing {
        return Ok(report(repo, &view, plan, None));
    }
    // Another first push may move HEAD at the same moment, which would reject
    // an atomic push for it.
    if !draft.atomic {
        draft.head = head::first_branch(local, view.state(), &draft.updates)?;
    }
    let moved = draft.head.as_ref().map(|h| h.new_target.clone());
    let op = publish(repo, local, &view, shallow, draft)?;
    if let Some(branch) = moved {
        repo.env.note(format!(
            "HEAD now points at {branch}, the first branch pushed"
        ));
    }
    let report = report(repo, &view, plan, Some(op));
    warn_if_overdue(repo, &view, report.live_ops);
    Ok(report)
}

/// Returns whether the local history is cut short.
fn require_same_format(repo: &Repository, local: &Git) -> Result<bool> {
    let (ours, shallow) = local.probe()?;
    if ours != repo.format() {
        return Err(Error::Usage(format!(
            "this repository uses {} but the remote uses {}",
            ours.name(),
            repo.format().name()
        )));
    }
    Ok(shallow)
}

/// A mount may upload an op days before its pack; short grace periods would let
/// GC sweep either in between.
fn fuse_grace_too_short(repo: &Repository, view: &RepoView, options: &PushOptions) -> bool {
    let blocked = repo.backend().durability_class() == DurabilityClass::MountBestEffort
        && view.state().policy.gc.orphan_grace_seconds < MOUNT_MINIMUM_GRACE_SECONDS
        && !options.has(ALLOW_SHORT_FUSE_GRACE);
    if blocked {
        repo.env.warn(format!(
            "pushing through a mounted directory needs a grace period of at least 7 days; run \
             `packvcs policy set <repository> --fuse-grace`, or push with \
             -o {ALLOW_SHORT_FUSE_GRACE}"
        ));
    }
    blocked
}

/// Resolving a conflict together with updates is atomic, so that a rejected
/// update never deletes the conflict it was meant to settle.
fn is_atomic(plan: &[Planned], options: &PushOptions) -> bool {
    let has = |test: fn(&Change) -> bool| plan.iter().any(|p| p.outcome.as_ref().is_ok_and(test));
    let settles = has(|c| matches!(c, Change::Resolve(_)));
    let updates = plan
        .iter()
        .any(|p| matches!(p.outcome, Ok(Change::Update(_)) | Err(_)));
    options.atomic || (settles && updates)
}

fn fail_siblings(plan: &mut [Planned]) {
    for planned in plan.iter_mut().filter(|p| p.outcome.is_ok()) {
        planned.outcome = Err(ATOMIC_SIBLING.to_string());
    }
}

fn collect(plan: &[Planned], atomic: bool) -> Draft {
    let mut draft = Draft {
        atomic,
        ..Draft::default()
    };
    for planned in plan {
        match &planned.outcome {
            Ok(Change::Update(update)) => draft.updates.push(update.clone()),
            Ok(Change::Resolve(resolution)) => draft.resolutions.push(resolution.clone()),
            Ok(Change::Nothing) | Err(_) => {}
        }
    }
    draft
}

/// Uploads data first, then the op that makes it count.
fn publish(
    repo: &Repository,
    local: &Git,
    view: &RepoView,
    shallow: bool,
    mut draft: Draft,
) -> Result<ContentId> {
    let tips: Vec<Oid> = draft.updates.iter().filter_map(|u| u.new_oid).collect();
    if !tips.is_empty() {
        let selection = select::select(repo, local, view, &tips, shallow)?;
        let payload = payload::build(repo, local, view, &selection)?;
        upload(repo, payload, &mut draft)?;
    }
    submit(repo, view, draft)
}

/// Both containers must be there before the op; neither needs the other.
fn upload(repo: &Repository, payload: Payload, draft: &mut Draft) -> Result<()> {
    let size = |built: &Option<BuiltContainer>| built.as_ref().map_or(0, BuiltContainer::size);
    let total = size(&payload.chunk_pack) + size(&payload.pack);
    let put = |kind, built: Option<BuiltContainer>| {
        built.map(|b| repo.put_container(kind, b)).transpose()
    };
    let (chunk_pack, pack) = repo.announcing_upload(total, || {
        parallel::join(
            repo.backend().parallelism(),
            || put(ContainerKind::ChunkPack, payload.chunk_pack),
            || put(ContainerKind::Pack, payload.pack),
        )
    })?;
    draft.chunk_packs.extend(chunk_pack);
    draft.packs.extend(pack);
    Ok(())
}

fn report(
    repo: &Repository,
    view: &RepoView,
    plan: Vec<Planned>,
    op: Option<ContentId>,
) -> PushReport {
    let live_ops = view.ops.live.len() + usize::from(op.is_some());
    PushReport {
        results: plan
            .into_iter()
            .map(|p| (p.target, p.outcome.err()))
            .collect(),
        compaction_due: op.is_some() && compaction_due(repo, view, live_ops),
        live_ops,
        op,
    }
}

/// Pushes pile up when no machine that may compact ever pushes itself, and
/// every operation reads all of them.
fn warn_if_overdue(repo: &Repository, view: &RepoView, live_ops: usize) {
    let policy = &view.effective.policy.compaction;
    let overdue = 2 * policy.auto_compact_op_threshold;
    if overdue == 0 || (live_ops as u64) < overdue {
        return;
    }
    let me = repo.env.client_id.as_str();
    let how = if repo.backend().durability_class() != DurabilityClass::DirectConfirmed {
        "run `packvcs compact` with its rclone:// address from a machine that has `rclone`".into()
    } else if view.effective.policy.allows_compactor(me) {
        return;
    } else {
        let others = policy.designated_compactors.join(", ");
        format!(
            "run `packvcs compact <repository>` on {others}, or move compaction here with \
             `packvcs policy set <repository> --designated-compactors {me}` and then \
             `packvcs compact <repository> --takeover`"
        )
    };
    repo.env.warn(format!(
        "{live_ops} pushes are waiting to be compacted, which slows every operation; {how}"
    ));
}

/// Auto-compaction belongs to a designated compactor with confirmed uploads.
fn compaction_due(repo: &Repository, view: &RepoView, live_ops: usize) -> bool {
    let threshold = view.state().policy.compaction.auto_compact_op_threshold;
    threshold > 0
        && live_ops as u64 >= threshold
        && repo.backend().durability_class() == DurabilityClass::DirectConfirmed
        && view
            .effective
            .policy
            .allows_compactor(repo.env.client_id.as_str())
}
