# Compaction and deletion

Compaction is the only thing that deletes files, so most of its rules exist to make sure nothing needed is ever removed.

## Before it starts

1. The transport must confirm uploads, so a mounted directory is refused. A folder address that git's `url.<base>.insteadOf` settings turn into `rclone://` is compacted over `rclone`, without touching the folder.
2. The installation must be a designated compactor, or use `--takeover` or `--force`.
3. Duplicate folders and files on Drive are merged with `rclone dedupe`. This takes an exclusive local lock that every packvcs session holds shared, and is skipped if the others don't let go within 5 seconds.
4. It takes a lease: write a lease file, wait 2 to 3 s, and back off if another one has appeared. The lease lasts 15 minutes and is renewed while the work runs. If it lapses, for instance because the machine slept, nothing is committed.
5. The clock is checked. Compaction stops if the local time is more than 5 minutes behind the current manifest, or more than 5 minutes from the time the remote stamped on the lease, where the remote does that.

## Folding and repacking

The live ops are applied to the manifest. An op whose objects no longer exist anywhere is quarantined, and the refs are evaluated again without it.

packvcs then walks everything reachable from the refs and conflicts, across all packs, including quarantined ones. It repacks geometrically: packs are sorted by size, and the small ones are rolled together until each remaining pack is at least twice the size of everything below it. That keeps the number of packs logarithmic without rewriting big packs on every run. A pack is also rewritten when more than 30% of it is dead, and packs over 512 MiB are otherwise left alone. Chunk packs follow the same rule on their own schedule, with a 256 MiB limit.

A new object pack holds commits first, then tags, trees, and blobs, with newer data first within each. Walking history then reads one stretch of the pack, which keeps ranged reads small.

Within the rewritten packs:

- **Reachable objects** go into a new pack. If a quarantined object has become reachable again, it is brought back.
- **Unreachable objects** go into a quarantine pack, where [`restore`](../guide/recovery.md) can find them until they expire.
- **Objects that an untouched pack still refers to** stay live even if unreachable. Otherwise a dead commit left in a big pack would end up pointing at a missing tree, and a strict clone would fail.

New object and chunk index layers replace only the layers of the packs that were rewritten. The history layer is merged and carried forward in full.

## Committing and deleting

Deletion takes 2 passes with a grace period between them:

1. **Drop expired entries** from the new manifest: quarantine, tombstones, and orphans whose time is up.
2. **Mark.** Any file the new manifest doesn't refer to is remembered as an orphan candidate, with the time it was first seen.
3. **Commit.** Upload all new files, then the manifest, and confirm each.
4. **Sweep.** Only now delete the expired files, checking again that the committed manifest doesn't refer to them.

If the process dies between 3 and 4, the leftovers are unreferenced and get marked again next time.

| Kind of file | Waits for |
| :--- | :--- |
| Unreferenced (such as from a failed push) | `orphan_grace_seconds` |
| Replaced packs and index layers | `tombstone_grace_seconds` |
| Superseded manifests | `manifest_grace_seconds` |
| Folded ops | `op_grace_seconds` |
| Quarantined data | The longer of `dead_data_seconds` and `orphan_grace_seconds` |

The grace periods exist for readers that haven't caught up. A mounted client can upload a pack days after the op that needs it, or read from a directory listing that is hours old.

## gc

`packvcs gc` runs the expiry and sweep without folding anything. Ops that haven't been compacted are treated as live, along with their packs, and a quarantine pack that one of them depends on isn't allowed to expire.
