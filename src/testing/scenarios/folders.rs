//! T4 for folders: Drive can create one twice, and then a name reaches only one
//! of them.

use super::support::*;
use crate::meta::layout::ALL_DIRS;
use crate::repo::InitOptions;
use crate::testing::drive::Call;
use crate::testing::harness::World;
use crate::testing::oracle::assert_healthy;

const PUSH_OTHER: &str = "refs/heads/main:refs/heads/other";

/// Two first pushes overlap. `init` has made every folder, so neither creates one.
pub fn t4g_racing_first_pushes_share_folders(world: World) {
    let first = world.direct("first");
    world.init(&first, InitOptions::default());
    let second = world.direct("second");
    first.work.commit_file("a", b"1\n", "a");
    second.work.commit_file("b", b"2\n", "b");
    // The second push runs from start to end while the first one uploads.
    world.drive.before(Call::Put, "packs/", move || {
        second.publish(&[PUSH_OTHER]);
    });
    first.publish(&[PUSH_MAIN]);
    for dir in ALL_DIRS {
        assert_eq!(world.drive.folder_copies(dir), 1, "{dir}");
    }
    let refs = first.remote_refs();
    assert!(refs.contains_key(MAIN) && refs.contains_key("refs/heads/other"));
    assert_healthy(&world);
}

/// A second folder made some other way must not make a push silently vanish.
pub fn t4h_a_split_folder_is_refused_until_merged(world: World) {
    let direct = world.direct("direct");
    world.init(&direct, InitOptions::default());
    direct.work.commit_file("a", b"1\n", "c1");
    direct.publish(&[PUSH_MAIN]);
    let before = under(&world, "ops");
    let latest = direct.work.commit_file("a", b"2\n", "c2");
    direct.publish(&[PUSH_MAIN]);
    let op = under(&world, "ops").difference(&before).next().cloned();
    world.drive.split_off(&op.expect("the second push"));

    let refused = direct.state().expect_err("an incomplete view");
    assert_eq!(refused.exit_code(), 3, "{refused}");
    let rejected = direct.fetch().expect_err("fetch").to_string();
    assert!(rejected.contains("more than one folder"), "{rejected}");
    direct.work.commit_file("a", b"3\n", "c3");
    assert!(direct.push(&[PUSH_MAIN]).is_err(), "nothing is built on it");

    // Compaction and gc merge before they look.
    direct.gc().expect("gc");
    assert_eq!(world.drive.folder_copies("ops"), 1);
    assert_eq!(main_of(&direct), latest, "the push is back");
    assert_healthy(&world);
}
