//! What goes wrong: late and lost uploads, duplicates, lagging listings and
//! crashes.

use std::collections::BTreeSet;

use super::rng::Rng;
use crate::testing::drive::{Call, Fault};
use crate::testing::fuse::FakeMount;
use crate::testing::harness::World;
use crate::testing::scenarios::support::stored;

/// Uploads a random subset of what the mount has queued.
pub(super) fn flush_some(mount: &FakeMount, rng: &mut Rng) {
    let share = 30 + rng.below(71);
    let chosen: BTreeSet<String> = mount
        .pending()
        .into_iter()
        .filter(|_| rng.chance(share))
        .collect();
    mount.flush_where(|p| chosen.contains(p));
}

/// A second Drive object under an existing name: identical, or cut short as an
/// interrupted concurrent upload would leave it.
pub(super) fn duplicate(world: &World, rng: &mut Rng) {
    let files: Vec<String> = stored(world).into_iter().collect();
    let Some(path) = rng.pick(&files) else {
        return;
    };
    let Some(data) = world.drive.read(path) else {
        return;
    };
    let mut copy = data.to_vec();
    if rng.chance(50) {
        copy.truncate(rng.index(copy.len()));
    }
    world.drive.create(path, copy, 0);
}

/// Makes one upload or deletion in the near future fail.
pub(super) fn arm_crash(world: &World, rng: &mut Rng) {
    let call = if rng.chance(70) {
        Call::Put
    } else {
        Call::Delete
    };
    let keep = rng.chance(30).then(|| rng.index(2_000));
    world.drive.inject(Fault {
        after: rng.below(5),
        count: 1,
        keep_bytes: keep,
        ..Fault::on(call, "")
    });
}
