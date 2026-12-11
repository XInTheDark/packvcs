# Push and fetch

Git starts `git-remote-packvcs` and speaks the remote helper protocol with it. `list` answers with the refs [computed from the remote](refs.md), then git asks to fetch or push.

## Push

1. **Read the remote** and evaluate the current refs and conflicts.
2. **Check each ref.** Rejections use the exact strings git recognizes: `fetch first`, `non-fast forward`, `needs force`, and `stale info`. With `--atomic`, one rejection stops everything. With `--dry-run`, the push ends here.
3. **Guard mounted pushes.** Through a mounted directory, refuse if the orphan grace is under 7 days.
4. **Choose objects.** git lists everything reachable from the new tips, leaving out what the current refs and conflicts already reach, including those that [waiting pushes](#leaning-on-waiting-pushes) set.
5. **Route large blobs** to [chunking](chunking.md) or to the git pack.
6. **Build the files.** `git pack-objects` gets an explicit list of object ids (`--revs` would trip over the chunked blobs), commits first, then tags, trees, and blobs. The pack is self-contained. New chunks go into one chunk pack.
7. **Upload and confirm** the chunk pack and the pack, side by side. Through `rclone`, packvcs checks the size and the remote's hash, or reads the file back if the remote has none.
8. **Publish the op**, recording the manifests and ops this push was based on.

If the repository has no branches yet and none of the new ones is the one `HEAD` names, the op also moves `HEAD` to one of them, except in atomic pushes.

After git is done and the session is closed, the helper compacts if enough ops are waiting and this machine is allowed to. A failure there is only a warning, since the push already succeeded.

### Leaning on waiting pushes

A push leaves out objects and chunks that an earlier, not yet compacted push uploaded. That is safe because the new op records that push as one it had seen, so whatever happens to the earlier push happens to the new one too. If its data is lost, compaction quarantines it along with every op built on it. If the data is merely moved to quarantine, because the ref that needed it was deleted or rewritten, compaction brings back what a waiting op needs, and `gc` doesn't expire it in the meantime.

## Fetch

1. **Plan.** A repository with no refs that asks for everything takes every current pack. Any other fetch walks the commits and trees from the wanted tips, stopping at objects already local, and lists exactly the objects that are missing. A shallow fetch first works out the cut, by depth, date, or excluded ref, and stops there. A partial clone skips what its filter leaves out. If a waiting op relies on objects that a compaction has since quarantined, those are read from quarantine.
2. **Read.** Whole packs are downloaded into the cache and checked against their hash. When only some objects or chunks are wanted from a file over 64 MiB, packvcs reads them with ranged requests, a MiB at a time. A request waits on the provider about as long as downloading 32 MiB takes, so once the requests and their bytes would cost more than the whole file, or it would hold more than 256 MiB in memory, it downloads all of it.
3. **Assemble one pack.** A single pack with nothing to add is streamed as it is. Otherwise entries are copied across with their delta offsets re-measured, chunked blobs are reassembled, and duplicate objects are written once. A delta whose base the repository already has stays a delta.
4. **Install** it with a single `git index-pack --stdin --keep`, adding `--fix-thin` when delta bases may have been left out and `--promisor` for a partial clone. Git only remembers one lock file per fetch, so more than one pack would leak `.keep` files.
5. **Record the cut.** A shallow fetch writes `$GIT_DIR/shallow`, which git's helper protocol leaves to the helper.
6. **Check connectivity** when git asks for it, with the same `rev-list` walk git would run. A partial clone is missing objects by design, so it isn't checked.

Ranged reads aren't covered by a hash of their own. What they return is checked against its name instead: git computes each object's id from its contents, and each chunk is checked against its BLAKE3.

`fetch.fsckObjects` and `transfer.fsckObjects` are honored, which makes packvcs pass `--strict` to `index-pack`, or `--fsck-objects` in a partial clone.

## What `list` has to read

Deciding between concurrent fast-forwards needs commit ancestry. packvcs gets it from the `COMMIT_PARENTS` section of remote packs, never from the local repository. For large packs it reads just that section by byte range.
