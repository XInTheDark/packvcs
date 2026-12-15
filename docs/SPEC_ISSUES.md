# Spec issues found before implementation (SPEC v5)

**Owner decisions (2026-12-05):** fix all data-loss bugs; apply the rules in section C;
on backends without remote hashes, verify uploads by reading them back (C2);
live Google Drive tests may use `packvcs-ci-*` subfolders of the owner's scratch folder;
fuzzing toolchain may be installed.

Severity: **A** = loses or strands user data, **B** = spec cannot be met as written,
**C** = gap or ambiguity that needs a rule.

## A. Data-loss bugs

### A1. Unresolved conflicts vanish after an unrelated push (§2.5.2)
1. Pushes `o1 (X->A)` and `o2 (X->B)` are concurrent. Evaluation keeps `main = X` and emits conflict refs for `A` and `B`.
2. A third client sees that state, commits `Y` on `X` and pushes `main`. Its op has `parent_ops = [o1, o2]` and no `conflict_resolutions`.
3. Causal-leaf extraction drops `o1` and `o2`. Only `o3` remains, so `main = Y` and **no conflict ref is generated**.
4. The next compaction quarantines `A` and `B`; they are purged after 30 days.

If a compaction happens to run between steps 1 and 2, `A` and `B` survive. This also breaks invariant 1 (§5.2).

**Fix:** conflicts are cumulative. Every conflict present in `Eval(ancestors_op(o) ∩ S)` for any `o ∈ S` stays in the result until an aligned, non-rejected `conflict_resolutions` entry removes it.

### A2. A re-uploaded identical pack can be swept by GC (§2.6.3, §2.8.C)
`.pvk`/`.pvc` names are pure content hashes, so a retried or repeated push can produce the same name as a file that is already an expired orphan or tombstone. A compactor whose listing predates the new op deletes the pack. The push reported `ok`, the op stays pending forever and is later deleted.

**Fix:** ops already carry a `nonce`; packs need one too. Write 16 random bytes into the header's `reserved` field of `.pvk`/`.pvc` files created by a push. Readers ignore it.

### A3. Standalone `gc` can purge quarantine data that a live op needs (§2.8.C)
In T7b a pusher excludes blob `B` because it is retained, and `B` is then quarantined. Rescue happens only in `compact`. `gc` protects the unfolded op's own packs (`UnfoldedLiveOpsAndPacks`) but not the quarantine pack holding `B`.

**Fix:** `gc` defers expiry of any quarantine pack that an unfolded live op's object closure depends on.

### A4. Readers are never told to read quarantine packs (§2.5, §2.7)
Between the compaction that quarantines `B` and the one that folds the pusher's op, `B` exists only in quarantine. §2.5 and §2.7 read active and op packs only, so clone and fetch fail.

**Fix:** fall back to quarantine packs for ancestry checks and for objects a live op needs.

### A5. Repacking can leave dangling links inside active packs (§2.8.B)
Found after the owner decisions above; fixed under the same "fix data-loss bugs" instruction.
A dead commit in an untouched large pack may reference a tree in a small pack. Repacking the
small pack quarantines that tree and later purges it, while the dead commit stays active.
Clone with `fetch.fsckObjects=true` then fails (`did not receive expected object`), and
`git fsck` reports broken links.

**Fix:** objects referenced by anything remaining in an untouched pack stay live until that
pack is itself repacked. A pack's dead ratio counts the resolved size of dead CDC blobs, so
large dead blobs still trigger the repack that frees them.

### A6. Drive can create a folder twice, and what is in one of them goes unread (§3.1, §2.8)
Found by the live Drive tests; fixed under the same instruction.
`ops/` and `packs/` were left for the first upload into them to create. When writers find a folder
missing at the same moment, Drive creates one each under the same name. A recursive listing shows
the files of all of them, but reading by name reaches only one: with four concurrent uploads, three
`ops` folders appeared and three of the four files failed with `directory not found`. A push could
report `ok`, go unread by other clients, and have its pack swept as an orphan.

**Fix:** `init` creates every directory before writing `config.toml`, which is what lets others
write. Direct-mode listings include directories and refuse a repository in which one exists twice
(exit 3, naming `packvcs dedupe`), so nothing is read or deleted from an incomplete view. Dedupe,
which `compact` and `gc` run first, merges folders (`rclone dedupe --dedupe-mode skip`) before it
judges files. Mounted directories cannot see the second folder; see the README limitations.

## B. Cannot be met as written

| ID | Section | Problem | Resolution |
| :-- | :-- | :-- | :-- |
| B1 | §0, §2.6.3, B3 | `--window-memory` is **per thread**. Measured on this 10-core machine with 240 blobs of 7 MB and `--window-memory=256m`: 676 MB peak RSS, over the 512 MiB budget; `--threads=1` gave 375 MB. | Treat `window_memory_bytes` as a total budget and set `--threads` so the product stays within it. |
| B2 | §5.4 B1 | `<= 2 put` is impossible for the "new 4 MiB binary" variant: `.pvc`, `.pvk` and the op are three uploads. | Budget 2 puts for the text variant, 3 for the binary one. |
| B3 | §5.4 B1 | `<= 6 list/stat` fails with one `list` per directory, because git reads state twice (`list for-push`, then `push`). | Add a recursive whole-repo listing to the `Backend` trait. |
| B4 | §2.6.2, B2 | Chunk dedup is "strictly against the compacted index", so every uncompacted push re-uploads all large-file changes since the last compaction. The 8 MiB per-edit budget holds only with a compaction between edits. | Superseded by D2. |
| B5 | §4.1 | Refusing every `option deepen-relative` breaks ordinary fetches: git 2.54 sends `deepen-relative false` while following annotated tags (`backfill_tags`), next to `depth 0`. | Accept `deepen-relative false` as a no-op. Since D5, `true` is supported too. |
| B6 | §2.6.2, T7 | `git rev-list --objects <new> --not <retained>` excludes only the trees next to the new commits, so files shared with another retained branch are uploaded again and T7b never arises. | Use `--objects-edge-aggressive`, which also excludes the trees of every retained tip. |
| B7 | §5.4 B3 | `--window-memory` cannot cap delta search between revisions of one very large text file: git must hold both. Measured: one 100 MiB blob packs in 150 MiB, two revisions in 530 MiB, whatever the window. | Budget the specified single-blob case and report the other. `hard_text_ceiling` (128 MiB) bounds the worst case to about 700 MiB. |

## C. Gaps and ambiguities, with the rule I will apply

| ID | Section | Gap | Rule |
| :-- | :-- | :-- | :-- |
| C1 | §3.4 | `* text=auto` (very common) would count as "sets `text`" and disable CDC for every binary. | Only `text` = set counts; `auto` is treated as unspecified. |
| C2 | §2.6.3, §1.2 | Direct mode requires a remote hash. `crypt` and some other backends have none. | Download the uploaded file and verify its BLAKE3 (owner decision). |
| C3 | §2.3.3 | Both watermarks are one-way latches. A restored or lost manifest makes every client fail with exit 1 forever. | Add an explicit `packvcs doctor --reset-watermarks <url>`. |
| C4 | §2.5.2 | Concurrent differing `head_symref` / `policy` updates have no resolution rule. | Keep the base value, mark the ops conflicted, warn. |
| C5 | §2.5.1 | A stale `force`/`delete` whose target already equals the current value is "diverted", creating a pointless conflict ref. | Treat it as an aligned no-op. |
| C6 | §2.8.A.5 | "Abort Pass-2" on clock skew would still commit a manifest with bad timestamps, which then trips the backwards-clock guard. | Abort before committing anything. |
| C7 | §2.8.A.4 | Nothing says what happens if a compactor sleeps past its lease TTL. | Re-verify the lease before commit and before Pass 2; exit 6. |
| C8 | §2.8.A.2 | `--force` is mentioned but never defined. | Overrides compactor authority only; still honours peer leases. |
| C9 | §1.2, §4.2 | No URL grammar for `rclone://` / `rclone-rc://`. | `packvcs::rclone://<remote>:<path>`; `packvcs::rclone-rc://<host:port or unix-socket>/<remote>:<path>`. |
| C10 | §4.2 | `clone`, `setup-remote`, `status`, `restore`, `verify`, `doctor` have no defined behavior. | `restore` recovers a quarantined commit into a ref; the others follow their names. |
| C11 | §1.2, §2.8 | `init` is absent from the FUSE operation list; default grace is 72h or 14d depending on prose. | Allow `init` on both; Direct defaults to 72h, mount to 14d. |
| C12 | §1.2 vs §2.3.3 | Lock path `~/.local/state` conflicts with "macOS Application Support". | One state directory for both: `$PACKVCS_STATE_DIR`, else `$XDG_STATE_HOME/packvcs`, else the platform default. |
| C13 | §2.8.C.3 | Pass 1 would sweep unrelated files such as `.DS_Store` inside repo directories. | Only files matching packvcs naming patterns are candidates. |
| C14 | §2.3.5 | `resolved_conflicts` grows without bound. | Entries carry a timestamp and expire after the manifest grace period. |
| C15 | §2.8.C | On Google Drive, `delete` moves files to trash (rclone default), so quota is not reclaimed immediately. | Keep the safer default and document `--drive-use-trash=false`. |
| C16 | §4.2 | Advertising `@<head> HEAD` when that ref does not exist leaves a clone of an empty repository without a `HEAD` file; advertising `HEAD` to `list for-push` makes `git push --mirror` try to delete it. | Advertise `HEAD` only when its target exists, and only to a plain `list`. |
| C17 | §4.2 | Git follows a new annotated tag only if the listing gives its peeled value; otherwise an ordinary fetch silently misses tags that arrive after their commits. | `list` adds `<oid> <tag>^{}` for annotated tags the local repository lacks (this reads those tag objects). |
| C18 | §2.8.A.3, T4 | "Unrepairable duplicate -> exit 3" also applies to names with no intact copy, such as truncated debris of failed uploads. Dedupe runs first, so compaction and gc (which would delete the debris) could never run again. Found by the seeded fuzzer. | If no copy is intact, warn and leave the name for gc. Exit 3 only when an intact copy exists that keeping the largest would not be sure to keep. |
| C19 | §2.3, §2.4 | Superseded manifests and folded ops stay listed for their grace period (3 to 14 days). Reading all of `M_all` and `O_all` made every new reader download each one, and pushed `list` past the B5 limit. | Skip files the history layers prove superseded; fetch a superseded manifest only when it is the common ancestor of a fork. `verify` still downloads everything. |
| C20 | §3.1, §3.5 | A lease name carries the client id in hex. With a hostname over 30 characters the name, once `rclone crypt` encrypts it, passes the 255 bytes most file systems allow, so compaction fails. Found by CI on a macOS runner. | New ids keep at most 30 characters of the hostname. |

## D. Departures made after implementation

Made to cut what pushes and fetches move, to support shallow and partial clones, and to let
mounted folders be compacted.

| ID | Section | The spec says | packvcs instead |
| :-- | :-- | :-- | :-- |
| D1 | §2.6.2 | `RetainedTips` is the manifest's refs and conflicts that no waiting op deletes or rewrites, so a push never leans on an op that isn't compacted. | A push leaves out everything the resolved refs and conflicts reach, waiting ops included. By the old rule each push sent everything since the last compaction again: 4 pushes of 1 MiB each uploaded 10 MiB in all, and a repository that only mounted clients reach, which nothing compacts, grew without bound. This is safe because the new op names the ops it saw in `parent_ops`. If one of them loses data, compaction quarantines the new op with it, and rescue and `gc` keep any quarantined data a live op needs. |
| D2 | §2.6.2 | Chunks are deduplicated strictly against the compacted chunk index. | The chunk packs of waiting ops count too, for the same reason as D1. |
| D3 | §2.6.3 | `pack-objects` is given the object list sorted. | It is given commits, then tags, trees, and blobs, newest first within each, and compaction keeps that order. Sorted by id, commits and trees were scattered among the blobs, so reading history by ranges touched most of the pack. |
| D4 | §2.7 | A fetch downloads whole packs and installs them. | Only a repository with no refs asking for everything does. Any other fetch takes exactly the objects it lacks, as a thin pack, reading files over 64 MiB by ranges. By the old rule a compaction that merged packs made the next fetch install old objects again: after one 5 MiB commit, the local packs held 21 MiB for 13 MiB of data. |
| D5 | §4.1, §4.2, T9(d) | `--depth` and `--filter` abort the fetch. | Shallow clones, with all of git's options for them, and partial clones with the `blob:none`, `blob:limit` and `tree:0` filters are supported. The helper writes `$GIT_DIR/shallow` itself, which git leaves to remote helpers. Other filters still abort. |
| D6 | §4.2 | `HEAD` is where `init` or `set-head` put it. | A first push whose branches don't include it moves it to one of them, except under `--atomic`, so that clones check something out. |
| D7 | §2.7 | Files are downloaded one at a time. | Through `rclone`, up to 4 independent files are transferred at once, including the 2 uploads of a push. |
| D8 | §1.2, §2.3.3 | A directory address is a mounted directory, where `compact` and `gc` are rejected. A mount that lags behind direct access needs `PACKVCS_VFS_RC_URL`. | The `packvcs` command applies git's `url.<base>.insteadOf` settings to directory addresses, as git itself does, so a folder in an `rclone mount` can stand for its remote and be compacted over `rclone`. Compaction through the mount's own files is still refused. `init` of a folder keeps the mounted-client grace periods. Refreshing the mount is not enough on macOS `nfsmount`, where the system's own listing cache outlasted it by minutes, because Drive does not change a folder's time when a file is added. |
| D9 | §2.8.B | Every compaction walks the full reachability graph from every ref and conflict across all active packs, including untouched large packs. | When `--full` is not set, there is a single manifest tip, no op deletes, force-updates, CAS-updates, or resolves a conflict, `dead_ratio_permille` did not decrease, and every changed manifest ref is proven to fast-forward through newly pushed commits (without peeling the old target, so replaced annotated tags still fall back), compaction runs incrementally: it walks only the live ops' new tips stopping at `M_eff.active_packs` (which issue A5 guarantees is transitively closed), checks untouched-pack membership against `pidx`/`cidx` layers without opening untouched packs, and keeps chosen active packs' objects live while quarantining any unreferenced object in an incoming pack. Any failure or non-monotonic change falls back to the full walk. |
| D10 | §2.8.A.2 | Automatic compaction after a push runs synchronously before `git-remote-packvcs` exits. | `git-remote-packvcs` closes its push session and locks, then spawns a detached background copy of itself to run compaction so `git push` does not wait. Failures (other than `Skipped`) are recorded in the state directory and reported on the next git operation until compaction succeeds. Set `PACKVCS_AUTO_COMPACT=foreground` for synchronous compaction. |
| D11 | §1.3, §3.5 | `init` defaults `policy.compaction.designated_compactors` to the single installation that ran `init`. | `init` defaults `designated_compactors` to `["*"]` (any installation with direct `rclone` access), so pushes from a second machine do not pile up uncompacted. Users who want strict single-compactor ref finality can still pass `--designated-compactors <id>` at `init` or via `policy set`. |
