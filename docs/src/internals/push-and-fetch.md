# Push and fetch

Git starts `git-remote-packvcs` and speaks the remote helper protocol with it. `list` answers with the refs [computed from the remote](refs.md), then git asks to fetch or push.

## Push

1. **Read the remote** and evaluate the current refs and conflicts.
2. **Check each ref.** Rejections use the exact strings git recognizes: `fetch first`, `non-fast forward`, `needs force`, and `stale info`. With `--atomic`, one rejection stops everything. With `--dry-run`, the push ends here.
3. **Guard mounted pushes.** Through a mounted directory, refuse if the orphan grace is under 7 days.
4. **Choose objects.** git lists everything reachable from the new tips, leaving out only what the remote is certain to keep. That means the manifest's refs and conflicts, minus any that a waiting op deletes or rewrites. Relying on anything weaker could leave out an object that is about to be removed.
5. **Route large blobs** to [chunking](chunking.md) or to the git pack.
6. **Build the files.** `git pack-objects` gets an explicit list of object ids (`--revs` would trip over the chunked blobs), and the pack is self-contained. New chunks go into one chunk pack.
7. **Upload and confirm** the chunk pack and the pack. Through `rclone`, packvcs checks the size and the remote's hash, or reads the file back if the remote has none.
8. **Publish the op**, recording the manifests and ops this push was based on.

After git is done and the session is closed, the helper compacts if enough ops are waiting and this machine is allowed to. A failure there is only a warning, since the push already succeeded.

Because the exclusions in step 4 come from the manifest, each push re-uploads whatever earlier, not yet compacted pushes added. That costs bandwidth but means no push depends on another op surviving.

## Fetch

1. **Plan.** Walk from the wanted commits to find which packs are needed, stopping at objects already local. If a waiting op relies on objects that a compaction has since quarantined, those are read from quarantine.
2. **Download** each needed pack whole into the cache and check its hash.
3. **Assemble one pack.** A single pack with nothing to add is streamed as it is. Otherwise entries are copied across with their delta offsets re-measured, chunked blobs are reassembled, and duplicate objects are written once.
4. **Install** it with a single `git index-pack --stdin --keep`. Git only remembers one lock file per fetch, so more than one would leak `.keep` files.
5. **Check connectivity** when git asks for it, with the same `rev-list` walk git would run.

`fetch.fsckObjects` and `transfer.fsckObjects` are honored, which makes packvcs pass `--strict` to `index-pack`.

## What `list` has to read

Deciding between concurrent fast-forwards needs commit ancestry. packvcs gets it from the `COMMIT_PARENTS` section of remote packs, never from the local repository. For large packs it reads just that section by byte range.
