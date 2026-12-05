//! The end of a history: everything uploads, all graces pass, and nothing broken
//! or expired may remain (invariants 4 and 5).

use std::collections::BTreeSet;

use super::stage::Stage;
use crate::compact::Task;
use crate::meta::TombstoneKind;
use crate::meta::layout::op_path;
use crate::repo::{Guard, RepoView};
use crate::testing::clock::DAY;
use crate::testing::oracle::assert_healthy;
use crate::testing::scenarios::support::stored;

fn maintain(stage: &Stage, task: Task) {
    let outcome = stage.actors[0].client.maintain(task, &Default::default());
    if let Err(error) = outcome {
        panic!(
            "{task:?} failed once everything was quiet: {error}\n{}",
            stage.trace.join("\n")
        );
    }
}

/// Longer than the retention of dead data and every grace period.
const LONG: u64 = 31 * DAY;

pub(super) fn finish(stage: &mut Stage) {
    stage.world.drive.clear_faults();
    stage.world.drive.set_list_lag(0);
    stage.lag = 0;
    for actor in &stage.actors {
        if let Some(mount) = &actor.mount {
            mount.flush();
        }
    }
    stage.world.clock.advance(DAY);
    stage.judge(1);
    maintain(stage, Task::Compact);
    stage.judge(1);
    stage.world.clock.advance(LONG);
    maintain(stage, Task::Gc);
    stage.world.clock.advance(LONG);
    maintain(stage, Task::Gc);
    stage.judge(0);
    assert_healthy(&stage.world);
    let view = stage
        .observer
        .open()
        .and_then(|r| r.view(Guard::Reader))
        .expect("view");
    assert_reclaimed(stage, &view);
}

fn assert_reclaimed(stage: &Stage, view: &RepoView) {
    let m = &view.effective;
    let now = crate::clock::Clock::now(&*stage.world.clock);
    let gc = &m.policy.gc;
    let dead = m
        .policy
        .retention
        .dead_data_seconds
        .max(gc.orphan_grace_seconds);
    let trace = stage.trace.join("\n");
    for q in &m.quarantine_packs {
        assert!(
            now - q.quarantined_at < dead,
            "expired quarantine: {q:?}\n{trace}"
        );
    }
    for t in &m.tombstones {
        let grace = match t.kind {
            TombstoneKind::File => gc.tombstone_grace_seconds,
            TombstoneKind::Manifest => gc.manifest_grace_seconds,
            TombstoneKind::Op => gc.op_grace_seconds,
        };
        assert!(
            now - t.tombstoned_at < grace,
            "expired tombstone: {t:?}\n{trace}"
        );
    }
    for o in &m.orphan_candidates {
        assert!(
            now - o.first_seen_at < gc.orphan_grace_seconds,
            "expired orphan: {o:?}\n{trace}"
        );
    }
    let mut accounted: BTreeSet<String> = m.referenced_paths();
    accounted.extend(m.tombstones.iter().map(|t| t.path.clone()));
    accounted.extend(m.orphan_candidates.iter().map(|o| o.path.clone()));
    for op in &view.ops.live {
        accounted.insert(op_path(op.id));
        accounted.extend(op.op.files().map(|f| f.path.clone()));
    }
    // The newest manifest cannot list itself.
    accounted.extend(
        view.manifests
            .tips
            .iter()
            .map(|id| crate::meta::layout::manifest_path(view.snapshot.manifests[id].seq, *id)),
    );
    let unaccounted: Vec<String> = stored(&stage.world)
        .difference(&accounted)
        .cloned()
        .collect();
    assert!(
        unaccounted.is_empty(),
        "files nobody tracks: {unaccounted:?}\n{trace}"
    );
}
