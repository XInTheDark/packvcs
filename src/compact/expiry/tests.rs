use super::*;
use crate::backend::RemoteEntry;
use crate::env::ClientId;
use crate::format::envelope::ContainerKind;
use crate::ids::ContentId;
use crate::meta::policy::{GcPolicy, Policy};
use crate::meta::{FileRef, QuarantineEntry, QuarantinedOp, Tombstone};

const DAY: u64 = 86_400;

fn id(name: &str) -> ContentId {
    ContentId::of(name.as_bytes())
}

fn pack(name: &str) -> FileRef {
    FileRef::new(ContainerKind::Pack, id(name), 1, id("f"))
}

fn manifest() -> Manifest {
    let mut policy = Policy::new(vec!["*".into()], 14 * DAY);
    policy.gc = GcPolicy::uniform(14 * DAY);
    Manifest::genesis(
        uuid::Uuid::nil(),
        ClientId::generate("t"),
        0,
        "refs/heads/main".into(),
        policy,
    )
}

#[test]
fn quarantine_lasts_as_long_as_the_longer_of_retention_and_grace() {
    let mut m = manifest();
    m.quarantine_packs = vec![QuarantineEntry {
        file: pack("q"),
        quarantined_at: 0,
    }];
    m.quarantined_ops = vec![QuarantinedOp {
        op_id: id("bad"),
        packs: vec![pack("bp").path],
        chunk_packs: vec![],
        quarantined_at: 0,
    }];
    let mut before = m.clone();
    assert!(drop_expired(&mut before, 30 * DAY - 1, &Default::default()).is_empty());
    let gone = drop_expired(&mut m, 30 * DAY + 1, &Default::default());
    assert_eq!(
        gone,
        [pack("q").path, pack("bp").path, op_path(id("bad"))].into()
    );
    assert!(m.quarantine_packs.is_empty() && m.quarantined_ops.is_empty());
}

#[test]
fn issue_a3_a_needed_quarantine_pack_is_kept() {
    let mut m = manifest();
    m.quarantine_packs = vec![QuarantineEntry {
        file: pack("q"),
        quarantined_at: 0,
    }];
    let deferred = [pack("q").path].into();
    assert!(drop_expired(&mut m, 90 * DAY, &deferred).is_empty());
    assert_eq!(m.quarantine_packs.len(), 1);
}

#[test]
fn orphans_expire_one_second_after_their_grace_and_not_before() {
    let mut m = manifest();
    m.orphan_candidates = vec![OrphanCandidate {
        path: pack("o").path,
        first_seen_at: 100,
    }];
    let mut early = m.clone();
    assert!(drop_expired(&mut early, 100 + 14 * DAY - 1, &Default::default()).is_empty());
    let late = drop_expired(&mut m, 100 + 14 * DAY + 1, &Default::default());
    assert_eq!(late, [pack("o").path].into());
}

#[test]
fn frontier_op_files_are_never_expired() {
    let mut m = manifest();
    m.op_frontier = vec![id("tip")];
    m.tombstones = [op_path(id("tip")), op_path(id("old"))]
        .map(|path| Tombstone {
            path,
            kind: TombstoneKind::Op,
            tombstoned_at: 0,
        })
        .to_vec();
    let gone = drop_expired(&mut m, 90 * DAY, &Default::default());
    assert_eq!(gone, [op_path(id("old"))].into());
}

#[test]
fn only_unreferenced_files_of_ours_become_candidates_and_keep_their_age() {
    let mut m = manifest();
    m.active_packs = vec![pack("live")];
    m.orphan_candidates = vec![OrphanCandidate {
        path: pack("old").path,
        first_seen_at: 5,
    }];
    let listed = [
        pack("live").path,
        pack("old").path,
        pack("new").path,
        "packs/.DS_Store".to_string(),
        "packs/.upload-x.pvk-partial".to_string(),
        "leases/whatever".to_string(),
        "config.toml".to_string(),
    ];
    let listing = Listing::new(
        listed
            .iter()
            .map(|p| RemoteEntry {
                path: p.clone(),
                ..Default::default()
            })
            .collect(),
    );
    let live = live_set(&m, &[]);
    mark_orphans(&mut m, &listing, &live, &Default::default(), 50);
    let mut found: Vec<(String, u64)> = m
        .orphan_candidates
        .iter()
        .map(|o| (o.path.clone(), o.first_seen_at))
        .collect();
    found.sort();
    let mut expected = vec![
        (pack("old").path, 5),
        (pack("new").path, 50),
        ("packs/.upload-x.pvk-partial".to_string(), 50),
    ];
    expected.sort();
    assert_eq!(found, expected);
}
