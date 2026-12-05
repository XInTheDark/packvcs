# `packvcs` / `git-remote-packvcs` Technical Specification (v5)

> **Document Status:** Clean, finalized architecture incorporating four full adversarial reviews verified against Git 2.54.0 (`transport-helper.c`, `connected.c`, `builtin/clone.c`, `builtin/fetch.c`), `rclone` (`fs/rc/internal.go`, `dedupe.go`, `backend/drive/metadata.go`), and `fastcdc-rs` 5.0.0 (`src/v2020/mod.rs`).

---

## 0. Verified External Tool & Library Capabilities

All third-party tool behaviors and crate bounds relied upon by this specification have been verified directly against source code and empirical runs:

| Dependency | Verified Capability | Explicit Limitation & Design Consequence |
| :--- | :--- | :--- |
| **`git` (`pack-objects`, `index-pack`, `rev-list`, `check-attr`, `cat-file`, `log --raw`)** | `git pack-objects --stdout --window=<W> --depth=<D> --window-memory=<M> --delta-base-offset` (reading an explicit non-CDC OID list on `stdin`, **never `--revs`**) computes sliding-window cross-commit deltas. `git index-pack --stdin [--strict] --keep=<msg>` verifies checksums/OIDs and installs packs atomically. `git check-attr --source=<commit> --stdin -z text binary delta packvcs-chunk` evaluates `.gitattributes` from a specific commit tree. | 1. **Never pass `--revs` to `git pack-objects`:** CDC-routed blobs are absent from `.pvk` Git packs, so `--revs` tree-walking would fail with `bad object`. Always feed an explicit non-CDC OID list.<br>2. **Memory & missing-tip guards:** Always set `--window-memory` (256 MiB) and filter `RetainedTips` through `git cat-file --batch-check` before `--not`.<br>3. **Latency:** Spawning `git` (~10–50 ms) is ~1 order of magnitude faster than a Drive API call (50–400 ms) and orders of magnitude faster than multi-megabyte Drive pack transfers. |
| **`gitremote-helpers(7)` & `transport-helper.c` / `connected.c` / `builtin/fetch.c`** | Supports `capabilities` (`fetch`, `push`, `option`, `object-format`), `option object-format true`, `option atomic`, `option dry-run`, `option force-if-includes`, `option push-option`, `option depth 0` (no-op), and `option cas <ref>:<expect>` (C-style octal-quoted when non-ASCII/special, all-zero OID for expect-absent, `+` omitted on `push`). | 1. **Single `lock` line:** `transport-helper.c` retains only the *first* `lock <path>.keep` line and warns (`%s also locked %s`) on subsequent ones, permanently leaking extra `.keep` files. Emit **at most one** `lock` line per fetch batch.<br>2. **Exact push error tokens:** Git classifies rejections only on exact strings: `non-fast forward` (space), `stale info` (no trailing text), `fetch first`, `needs force`.<br>3. **Connectivity check:** Git's `connected.c` runs `rev-list --objects --not --all` (which walks everything on a fresh clone since `--all` is empty, and only new history on incremental fetch). `packvcs` uses `git rev-list --objects --quiet <fetched_oids> --not --all`.<br>4. **Annotated-tag backfill & push options:** `builtin/fetch.c` (`backfill_tags`) sends `option depth 0` before fetching annotated tags on ordinary `git fetch`; `depth 0` must return `ok` as a no-op (only non-zero `depth` is rejected). Git also aborts if a helper rejects `option dry-run` or `option force-if-includes`. |
| **`gix-pack` / `gix-object` / `gix-hash` (Gitoxide)** | Pure-Rust pack/index reading, parallel delta-tree resolution (`OFS_DELTA`), and commit/tree parsing. | Do **not** assume sliding-window delta search in `gix-pack`. Use `gix-pack`/`gix-object` strictly on the read path (reading remote commits during `list`, tree walks, pack verification); delegate delta compression to `git pack-objects`. |
| **`fastcdc` 5.0.0 (`v2020::StreamCDC`)** | Gear-hash FastCDC 2020 (`Normalization::Level1..Level3`), streaming with a `max_size` buffer. Hard limits in `src/v2020/mod.rs`: `MINIMUM_MIN=64`, `MINIMUM_MAX=1 MiB`, `AVERAGE_MIN=256`, `AVERAGE_MAX=4 MiB`, `MAXIMUM_MIN=1024`, `MAXIMUM_MAX=16 MiB` (`MASKS` has 26 entries). | 1. **Runtime validation mandatory:** `fastcdc-rs`'s checks are `debug_assert!` only and do not check `min <= avg <= max`; `avg >= 16 MiB` with `Level2` panics out-of-bounds in `MASKS`. `packvcs` enforces the crate's exact constants + `min <= avg <= max` at runtime.<br>2. **Probabilistic resync only:** On high-entropy data an edit invalidates ~1–2 chunks in expectation (up to `2 * max_chunk_size` if a boundary is destroyed/crossed); on low-entropy regions with forced `max_size` cuts, an insertion shifts subsequent forced cuts until the next natural boundary (no worst-case bound). |
| **`rclone` (`rcd --rc-serve`, `rc`, `dedupe.go`, `backend/drive/metadata.go`)** | `rclone rcd --rc-addr unix://<socket> --rc-serve --rc-serve-no-modtime` (**never** `--metadata`/`-M`) serves JSON-RPC (`operations/list`, `operations/stat`, `operations/uploadfile`, `operations/deletefile`, `operations/fsinfo`, `vfs/refresh`) and direct HTTP GET over a private `0700` Unix socket, with credentials via `RCLONE_RC_USER` / `RCLONE_RC_PASS` env vars. | 1. **`core/command` is NOT in-process:** `fs/rc/internal.go` (`rcRunCommand`) spawns `exec.CommandContext(os.Executable(), ...)`. Every `packvcs` session `rcd` holds a **shared** (`LOCK_SH`) `flock` on `~/.local/state/packvcs/rclone-conf.lock` for its lifetime (allowing parallel fetches/pushes), while `rclone dedupe` acquires a timed **exclusive** (`LOCK_EX`, `5s` timeout — skipping dedupe on contention rather than starving/deadlocking) only when no `LOCK_SH` is held by the same process (external processes like `rclone mount` are outside this lock).<br>2. **Server `btime` invariant:** `backend/drive/metadata.go` lets Google Drive assign its own server `createdTime` (`btime`) on upload only when `rcd` does **not** run with `--metadata`/`-M` and upload omits `btime`; `operations/stat` passes `opt: {metadata: true}` only on reads.<br>3. **`dedupe --dedupe-mode rename` hazard:** `dedupe.go` renames *every* copy (`<id>-1.pvk`), temporarily removing the canonical name. Never invoke `rename` on a live repo.<br>4. **Non-linearizable `list` & local `rcd` `Date`:** Drive does not promise linearizable listings, and `rcd`'s HTTP `Date` header is the local clock—never remote time. |

---

## 1. Architecture & Transport Decision

### 1.1 Transport Abstraction

```rust
trait Backend {
    fn fs_info(&self) -> Result<BackendCapabilities>; // remote hash types (md5/sha1), duplicate-id support
    fn list(&self, dir: &str) -> Result<Vec<RemoteEntry>>; // path, size, Option<DriveId>, hashes
    fn stat(&self, path: &str, with_metadata: bool) -> Result<Option<RemoteEntry>>; // includes Option<btime> when supported
    fn get(&self, path: &str, range: Option<(u64, u64)>, sink: &mut dyn Write) -> Result<()>;
    fn put_immutable(&self, path: &str, src: PutSource, expected_hashes: &HashMap<HashType, String>) -> Result<PutReceipt>;
    fn delete(&self, path: &str) -> Result<()>;
    fn durability_class(&self) -> DurabilityClass; // DirectConfirmed | MountBestEffort
}
```

### 1.2 Transport Modes & Role Separation

| Dimension | Primary: Direct `rclone` (`rclone://`, `rclone-rc://`) | Secondary: POSIX FUSE Mount (`file://`, bare path) |
| :--- | :--- | :--- |
| **Supported operations** | **All operations:** `clone`, `fetch`, `push`, **`compact`**, **`gc`**, **`dedupe`**, `verify`, `restore`. | **Client sync only:** `clone`, `fetch`, `push`, `status`, `verify`, `restore`. **`compact` and `gc` are rejected (exit `2`)** because a FUSE mount cannot guarantee manifest upload durability ahead of remote Pass-2 deletes (VFS deletes execute immediately while uploads queue). |
| **Mechanism** | Session-scoped `rclone rcd --rc-addr unix://<0700-dir>/rc-<pid>-<rand>.sock --rc-serve --rc-serve-no-modtime` (**never** `--metadata`/`-M`) with `RCLONE_RC_USER`/`RCLONE_RC_PASS` env vars (loopback TCP + env auth on Windows). Every session `rcd` holds a **shared** (`LOCK_SH`) `flock` on `~/.local/state/packvcs/rclone-conf.lock` so concurrent fetches/pushes never block each other; `rclone dedupe` runs outside `rcd` (never converting locks in-place) under a timed **exclusive** (`LOCK_EX`, `5s` timeout) lock (external user processes such as `rclone mount` are not covered by this lock). | Standard POSIX I/O against any mounted directory (`rclone mount --vfs-cache-mode full`, Dropbox, Syncthing, SMB). `PACKVCS_VFS_RC_URL` (`vfs/refresh`) is strongly recommended on FUSE mounts so stale dir caches do not trip the `highest_seen_manifest` reader guard (§2.3.3). |
| **Pack-before-op durability** | **Confirmed on backend:** HTTP 200 from `operations/uploadfile` + `operations/stat` (`showHash: true`) verifying **both** `Size` and remote hash (e.g., Drive MD5) before writing `.op`/manifest. | **Local VFS only:** writeback reordering can upload `.op` hours/days ahead of `.pvk`; VFS cache loss permanently orphans `.op`. |
| **Directory freshness** | Bypasses FUSE dcache by querying Drive directly (still subject to Drive's non-linearizable propagation window, guarded by local monotonic watermarks in §2.3). | Stale up to `--dir-cache-time` / `--poll-interval`. |
| **Write amplification** | **1x** (direct streaming upload). | **1x–2x** (buffered in VFS cache). |

### 1.3 Exact Durability & Finality Guarantees

| Guarantee | Direct `rclone` + Single Designated Compactor (Default) | Direct `rclone` + Multi-Compactor (`"*"`) | FUSE Push/Fetch Client + Direct Single Compactor |
| :--- | :--- | :--- | :--- |
| Pack durable on Drive before `.op` published | **Yes** (size + remote hash verified) | **Yes** (size + remote hash verified) | **No** (VFS-queued; protocol tolerates reordering) |
| `git push` `ok` means ref update is final | **No — provisional** until compacted | **No — provisional** until compacted | **No — provisional** until uploaded & compacted |
| **Manifest ref values monotonic / no rollback** | **Yes** (enforced by single compactor + local `last_written_manifest` & `highest_seen_manifest` watermarks against Drive `list` lag) | **No — eventual, non-lossy convergence only** (concurrent manifests merge back to LCAs + conflicts until next merge manifest) | **Yes** (readers use `highest_seen_manifest`; compaction runs in Direct mode) |
| Crash / wiped VFS cache corrupts canonical refs | **No** | **No** | **No** (orphaned `.op` ignored as pending, swept by 2-pass Direct GC) |

> **Explicit CAP Trade-Off:** Google Drive provides neither conditional put (CAS) nor linearizable `list`. Strict manifest finality therefore requires (1) a **single designated compactor** (`policy.compaction.designated_compactors = ["<install-client-id>"]`, the default from `packvcs init`), plus (2) **local monotonic watermarks** (`last_written_manifest` so the compactor never self-forks on a lagging Drive listing, and `highest_seen_manifest` so readers never regress to an older manifest if a new pack lags in Drive's listing). Opting into `designated_compactors = ["*"]` explicitly trades strict finality for multi-host compaction availability while preserving deterministic, non-lossy merge.

---

## 2. Formal State-Machine Specification

### 2.1 Remote Snapshot & Availability

Listing the flat remote directories (`manifests/`, `ops/`, `packs/`, `chunks/`, `indexes/`) yields:
- `M_all`: all valid-JSON manifests listed in `manifests/` (`BLAKE3(raw_bytes) == filename_hash`).
- `O_all`: all valid-JSON ops listed in `ops/` (`BLAKE3(raw_bytes) == filename_hash`).
- `D_all`: `path -> Vec<RemoteEntry>` across `packs/`, `chunks/`, `indexes/` (preserving all duplicate Drive IDs and remote hashes).

A file `f` with declared `(file_size, expected_id)` is **available** (`f ∈ D_avail`) iff `f ∈ D_all`, at least one entry has `entry.size == file_size`, and (when read) `BLAKE3(bytes) == expected_id`.

### 2.2 Decoupled Index Lifecycles & Append-Only History DAG (`hdag`)

`indexes/` contains three cleanly separated, single-purpose immutable layer families:
1. **`indexes/pidx_<id>.pvx`** — `.pvk` object index layers (lifecycle tied 1:1 to `.pvk` geometric repacking).
2. **`indexes/cidx_<id>.pvx`** — `.pvc` chunk index layers (lifecycle tied 1:1 to `.pvc` geometric repacking). The union of `M_eff.chunk_index_layers` formally defines **`M_eff.live_chunk_index`** (covering strictly `M_eff.active_chunk_packs`, never `quarantine_packs` or uncompacted ops).
3. **`indexes/hdag_<id>.pvx`** — **append-only, never-discarded History-DAG layers** storing both:
   - Folded Op-DAG edges: `op_id -> (dag_height, parent_ops[])`
   - Superseded Manifest-DAG edges: `manifest_id -> (seq, parent_manifests[])`
   - Compacted geometrically (`r = 2` by entry count) on its own schedule, **carrying 100% of historical edges forward verbatim**. Because `op_id` and `parent_ops` are incompressible 32-byte BLAKE3 hashes, expect **~76+ bytes per op entry** (~7.6 MB for 100,000 pushes across `O(log N)` cached files).

---

### 2.3 State Transition 1: Active Manifest Selection, Watermarks & Concurrent Merge

```
Input: M_all, D_avail, local watermark.json
Output: M_eff, M_tips, M_pending
```

1. **Manifest Validity (`M_vis`):** `m ∈ M_all` is **visible** (`m ∈ M_vis`) iff **every** file in `m.active_packs`, `m.active_chunk_packs`, `m.pack_index_layers`, `m.chunk_index_layers`, and `m.history_dag_layers` is in `D_avail` (size-matched; BLAKE3-verified on read). Any manifest missing a required pack or index layer enters `M_pending` (non-fatal `stderr` warning).
2. **Full-Graph Manifest Supersession:** Combine `LAYER_MANIFEST_DAG` from all `hdag` layers of `M_vis` with `parent_manifests` from **all listed manifests `M_all`** (including `M_pending`). `is_manifest_superseded(m)` holds iff `m` is a strict ancestor of some `m' ∈ M_vis`. Let `M_tips = { m ∈ M_vis | !is_manifest_superseded(m) }`. Resurrected old manifests are immediately recognized via `hdag` and ignored.
3. **Monotonic Local Watermarks (`~/.local/state/packvcs/<repo_uuid>/watermark.json`, `$XDG_STATE_HOME` / macOS Application Support — never under disposable `~/.cache`):**
   - **Compactor self-fork guard:** Before compacting or running GC, if `last_written_manifest` exists, assert it is either in `M_tips` or `is_manifest_superseded(last_written_manifest)` holds. If Drive `list` lags and hides it, retry with backoff up to 30s, then abort with exit `1` rather than forking from an older manifest.
   - **Reader regression guard:** If `highest_seen_manifest` exists and is neither in `M_tips` nor superseded by any `m ∈ M_tips` (e.g., Drive `list` temporarily lagged on a newly uploaded pack, pushing `M_11` into `M_pending`), do **not** silently fall back to `M_10`—retry `list` with backoff, then fail with transient error exit `1`. Once a newer tip is confirmed, advance `highest_seen_manifest`. *(FUSE note: if a user reads the same repo through both Direct mode and a FUSE mount without `PACKVCS_VFS_RC_URL` configured for `vfs/refresh`, the FUSE reader can hit this guard and exit `1` for up to `--dir-cache-time`; configure `PACKVCS_VFS_RC_URL` on FUSE mounts or keep FUSE-only readers on one mount.)*
4. **Single Tip (`|M_tips| == 1`):** `M_eff = unique(M_tips)`.
5. **Concurrent Manifest Merge (`|M_tips| >= 2`, `{M_1, ..., M_k}`):**
   Computed deterministically in memory until the next compaction seals `M_merge` (`parent_manifests = sorted(M_tips)`, `seq = max(M_i.seq) + 1`):
   - **Active Wins Over Tombstoned (ALL Referenced Files Protected):**
     - `M_eff.active_packs = ⋃_i M_i.active_packs`
     - `M_eff.active_chunk_packs = ⋃_i M_i.active_chunk_packs`
     - `M_eff.quarantine_packs = (⋃_i M_i.quarantine_packs) \ (M_eff.active_packs ∪ M_eff.active_chunk_packs)` (`max(quarantined_at)` on overlap)
     - `M_eff.quarantined_ops = ⋃_i M_i.quarantined_ops` (`max(quarantined_at)` on overlap)
     - `M_eff.pack_index_layers = ⋃_i M_i.pack_index_layers`
     - `M_eff.chunk_index_layers = ⋃_i M_i.chunk_index_layers`
     - `M_eff.history_dag_layers = ⋃_i M_i.history_dag_layers`
     - Let `AllReferenced(M_eff)` be the union of all paths in `active_packs`, `active_chunk_packs`, `quarantine_packs`, `quarantined_ops` (both each quarantined op file `ops/<op_id>.json` AND its explicitly listed `packs` and `chunk_packs`), `pack_index_layers`, `chunk_index_layers`, `history_dag_layers`, and `op_frontier_files` (where `op_frontier_files = { "ops/<id>.json" | id ∈ M_eff.op_frontier }`).
     - **`M_eff.tombstones = (⋃_i M_i.tombstones) \ AllReferenced(M_eff)`** (`max(tombstoned_at)` on overlap — prevents deleting any live `pidx`/`cidx`/`hdag` layer kept by a sibling manifest!).
     - `M_eff.orphan_candidates = (⋃_i M_i.orphan_candidates) \ LiveSet(M_eff)` (`max(first_seen_at)` on overlap).
     - Readers search index layers in descending `(owner_manifest_seq, layer_id)` order (using the `seq` of the manifest `M_i` that owns each layer) and fall back to embedded `.pvk`/`.pvc` indexes until the next compaction rebuilds clean geometric layers.
   - **Op-DAG Frontier:** `M_eff.op_frontier = OpAntichain(⋃_i M_i.op_frontier)` via `M_eff.history_dag_layers` + `O_all`.
   - **Refs, `head_symref`, Policy & Conflicts (Generalizing to Multiple Maximal LCAs):**
     - Compute the set of maximal common ancestors `LCAs = MaximalAntichain(⋂_i Ancestors(M_i))`.
     - **Case A (All `a ∈ LCAs` have JSON available AND agree on `V_lca = a.refs.get(R)`):**
       Let `changed = { (M_i, M_i.refs.get(R)) | M_i.refs.get(R) != V_lca }`.
       - If `changed` is empty or unanimous -> `M_eff.refs[R] = unanimous_val`.
       - If `changed` has 2+ distinct values: if all are `Some(oid)` fast-forwards from `V_lca`, compute `A = CommitAntichain(oids)` from `M_eff.active_packs`; if `|A| == 1`, `M_eff.refs[R] = Some(unique(A))`; otherwise keep `M_eff.refs[R] = V_lca` and emit `refs/packvcs/conflicts/<enc(R)>/m_<M_i.manifest_id_64> -> oid` for each maximal tip (or each distinct changed `Some(oid)` on force/delete collision).
     - **Case B (Any `a ∈ LCAs` was already GC'd, OR `LCAs` disagree on `R` across a cross-merged fork):**
       Order `M_tips` descending by `(seq, manifest_id)`. Highest-ranked `M_hi`'s `M_hi.refs.get(R)` stays canonical; any differing `M_j.refs.get(R) = Some(oid)` not an ancestor of `M_hi.refs.get(R)` becomes `refs/packvcs/conflicts/<enc(R)>/m_<M_j.manifest_id_64> -> oid`.
     - Same LCA rule applies to `head_symref` and `policy` (highest `(seq, manifest_id)` tie-break with `stderr` warning on divergence).
     - `M_eff.conflicts = ((⋃_i M_i.conflicts) \ (⋃_i M_i.resolved_conflicts)) ∪ newly_generated_merge_conflicts`.

---

### 2.4 State Transition 2: Op-DAG Supersession & Pending-Op Causal Filtering

1. **Exact Op-DAG Supersession (`is_op_superseded(op_id, M_eff)`):** Walk `parent_ops` backwards from `M_eff.op_frontier` through **both** `O_all` (all listed ops) **and** `M_eff.history_dag_layers` (`LAYER_OP_DAG`), pruning branches with `dag_height < target.dag_height`.
2. **Direct & Transitive Pending-Op Filter (Excluding Quarantined Ops & Their Descendants):**
   Let `QuarantinedOpIds = { q.op_id | q ∈ M_eff.quarantined_ops }`.
   Compute the transitive **quarantined causal closure**:
   `QuarantinedClosure = { o.op_id | o ∈ O_all ∧ (o.op_id ∈ QuarantinedOpIds ∨ ∃ po ∈ o.parent_ops : po ∈ QuarantinedClosure) }`.
   Let `O_unsup = { o ∈ O_all | !is_op_superseded(o.op_id, M_eff) ∧ o.op_id ∉ QuarantinedClosure }`.
   *(Excluding the full `QuarantinedClosure` prevents both quarantined ops AND any causal descendants built on them from entering `O_live`, advancing refs to missing objects via FF promotion, or entering `UnfoldedLiveOpsAndPacks`. Emit a `stderr` warning naming any descendant ops blocked by a quarantined ancestor.)*
   An op `o ∈ O_unsup` is **directly pending** iff ANY of:
   1. `∃ p ∈ o.packs : p ∉ D_avail`, OR
   2. `∃ c ∈ o.chunk_packs : c ∉ D_avail`, OR
   3. `∃ bm ∈ o.base_manifests : bm ∉ M_vis ∧ !is_manifest_superseded(bm)`, OR
   4. `∃ po ∈ o.parent_ops : po ∉ O_all ∧ !is_op_superseded(po, M_eff)`.
   Compute transitive closure `O_pending = { o ∈ O_unsup | o is directly pending ∨ ∃ po ∈ o.parent_ops : po ∈ O_pending }`.
   Set `O_live = O_unsup \ O_pending`. Emit non-fatal `stderr` warning for `O_pending`; never sleep, retry-loop, block, or error.

---

### 2.5 State Transition 3: Deterministic Multi-Head & Synchronous Atomic Ref Resolution

**Determinism Rule:** All `is_ancestor(X, Y)` checks read commit parents exclusively from remote packs (`M_eff.active_packs ∪ packs(O_live)`, cached locally) via `COMMIT_PARENTS` or `gix-pack`—never `$GIT_DIR/objects`.

Define `Eval(M_eff, S, RejectedAtomics)` for downward-closed `S ⊆ O_live`:

1. **Inductive Causal Lease Check (`EffBefore`):**
   Process `o ∈ S` in topological order (ties by `op_id`):
   - Compute `(RefsBefore, ConflictsBefore, HeadBefore, PolicyBefore) = Eval(M_eff, ancestors_op(o) ∩ S, RejectedAtomics ∩ ancestors_op(o))` (memoized).
   - If `o ∈ RejectedAtomics`: divert all `Some(new_oid)` updates in `o`; ignore `conflict_resolutions`, `head_symref_update`, `policy_update`.
   - Otherwise check each component of `o`:
     - **Ref update `u` on `R`:**
       - **Exact lease match:** `u.old_oid == RefsBefore.get(R)` AND (`u.kind != "cas"` OR `u.lease_oid == RefsBefore.get(R)`) -> **Aligned**.
       - **Compaction-order-independent FF promotion:** If `u.old_oid != RefsBefore.get(R)` AND `u.kind ∈ {"fast_forward", "create"}` AND `RefsBefore.get(R) == Some(b)` AND `u.new_oid == Some(n)`:
         - If `n == b` or `is_ancestor(n, b)`: already subsumed -> no-op.
         - **If `is_ancestor(b, n)` (strictly ahead of canonical `b`):** promote `u` to **Aligned**! *(Preserves manifest finality because `b` is never rolled back, AND guarantees `C0->C1` compacted before `C0->C3` resolves identically to `C3`!)*
         - Otherwise (diverged from `b`): **Misaligned** (divert to conflict ref).
       - All other stale-lease updates (`force`, `cas`, `delete`, or diverged `fast_forward` with `old_oid != RefsBefore.get(R)`): **Misaligned** (divert; never rolls back canonical `R`).
     - **`conflict_resolutions`:** Each `c` aligned iff `c ∈ ConflictsBefore`. (A conflict-delete-only op with `updates = []` is vacuously ref-aligned.)
     - **`head_symref_update`:** Aligned iff `old_target == HeadBefore`.
     - **`policy_update`:** Aligned iff `old_policy_hash == JCS_BLAKE3(PolicyBefore)` (canonical RFC 8785 JSON hash over integer/string/bool/array policy fields—zero floats!).
   - If `o.atomic_group == true` and ANY component fails alignment -> divert entire `o`.

2. **Causal Leaf Extraction, Antichain Resolution & Stable Conflict Naming:**
   For each ref `R` with `Aligned[R] != ∅`:
   - Extract causal leaves `L[R]` (drop `(o1, u1)` if `∃ (o2, u2) ∈ Aligned[R]` with `o1 ∈ ancestors_op(o2)`).
   - Let `Base[R]` be the effective value of `R` at `⋂_{o ∈ L[R]} (ancestors_op(o) ∩ S)`.
   - `|L[R]| == 1` or unanimous `new_oid` -> apply cleanly.
   - `|L[R]| >= 2` with differing targets:
     - Classify leaves as `FF` (`u.new_oid == Some(h)`, `u.kind ∈ {"fast_forward", "create", "cas"}`, and `Base[R] == None || is_ancestor(Base[R], h)`), `NonFF` (`force` or non-FF `cas`), or `Del` (`None`).
     - **Subcase 2A (all `FF`):** Compute `A = CommitAntichain({h_i})`. If `|A| == 1` -> fast-forward to `unique(A)`. If `|A| >= 2` -> keep `Base[R]`, mark all `o_i ∈ L[R]` **conflicted on `R`**.
     - **Subcase 2B (any `NonFF` or `Del`):** Keep `Base[R]`, mark all `o_i ∈ L[R]` **conflicted on `R`**. Target OIDs to preserve = `CommitAntichain(FF targets) ∪ distinct(NonFF targets)`.
     - **Immutable Conflict Naming Rule (Never Renames on Late Ops):** For each conflicted leaf op `o_i` whose `new_oid = Some(h)` is in the preserved target set:
       - If `M_eff.conflicts` ALREADY contains a conflict ref on `R` pointing to `h`, reuse it (do not emit a duplicate or rename it).
       - Otherwise emit `refs/packvcs/conflicts/<enc(R)>/<o_i.op_id>` -> `h`! Because each leaf op uses its own `op_id`, a late op with a smaller `op_id` can never rename an existing conflict ref.
   - Diverted updates on `R`: take only maximal Op-DAG tips of `Diverted[R]` and apply the same immutable conflict naming rule.
   - Apply `conflict_resolutions`, `head_symref_update`, and `policy_update` from all non-rejected, aligned ops.

3. **Synchronous Per-Round Fixed-Point Atomic Enforcement:**
   Start with `RejectedAtomics_0 = ∅`. In round `r = 0, 1, ...`:
   - Run `Eval(M_eff, O_live, RejectedAtomics_r)`.
   - Collect `NewlyConflicted = { o ∈ O_live \ RejectedAtomics_r | o.atomic_group == true ∧ o conflicted on any ref/head/policy }`.
   - If `NewlyConflicted == ∅`, stop and return the result.
   - Otherwise set `RejectedAtomics_{r+1} = RejectedAtomics_r ∪ NewlyConflicted` (all conflicted atomic ops added **simultaneously per round**, completely order-independent!) and repeat. Guaranteed termination in `<= |O_live|` rounds.

---

### 2.6 State Transition 4: Push (Prune-vs-Dedup Safe)

1. **Re-Read & Pre-Push Validation:** Re-evaluate `(M_eff, M_tips, O_live, EffectiveRefs, EffectiveConflicts, EffectivePolicy)`.
   - **FUSE grace-period safety guard:** If pushing over a POSIX FUSE mount (`MountBestEffort`) and `EffectivePolicy.gc.orphan_grace_seconds < 604_800` (7 days, default FUSE minimum) and `-o allow-short-fuse-grace` was not passed: inside `git-remote-packvcs`, reject every ref in the batch via protocol lines `error <dst> FUSE push blocked: remote orphan_grace_seconds < 7d` (plus `stderr` guidance to run `packvcs policy set --fuse-grace`) and upload `0` files (never abrupt process exit mid-protocol).
   - Conflict namespace (`refs/packvcs/conflicts/*`): reject non-deletes; reject deletes unless paired with an update to target ref `R` in the same batch OR `option push-option allow-conflict-delete`. **Auto-atomicity:** If a batch combines `conflict_resolutions` with `updates`, automatically set `atomic_group = true` even if `--atomic` was not passed, so a diverged ref `R` never deletes an old conflict ref!
   - CAS (`dst ∈ CasLeases`): require `cur == CasLeases[dst]`; on mismatch emit exact wire token `error <dst> stale info` (details to `stderr`).
   - Non-FF (without force/CAS): if `cur == Some(c)` not in local ODB -> `error <dst> fetch first`; else if `!is_ancestor_local(c, new)` -> `error <dst> non-fast forward`.
   - If `atomic_group == true` and any ref fails -> upload `0` files, emit exact error for failing ref(s) and `error <sibling> atomic push failed`.
   - If `option dry-run true` -> stop here after validation, upload `0` files, emit `ok <dst>` for valid refs.
2. **Prune-vs-Dedup Safe Object Selection (Fast Merge-Aware Diff Path Lookup):**
   - `RetainedTips = { oid | (ref, oid) ∈ M_eff.refs ∪ M_eff.conflicts ∧ ref not deleted/rewritten in O_live }`.
   - Filter `RetainedTips` via `git cat-file --batch-check='%(objectname) %(objecttype)'` to `LocalRetainedTips`.
   - Compute `ObjSend` via `git rev-list --objects <pushed_oids> --not <LocalRetainedTips>`.
   - Filter `ObjSend` via `git cat-file --batch-check='%(objectname) %(objecttype) %(objectsize)'` to find ONLY `LargeBlobs = { oid | type == "blob" ∧ size >= cdc.min_blob_size }`. If `LargeBlobs == ∅`, skip path/attribute lookup completely.
   - If `LargeBlobs != ∅`, collect `(commit_oid, path)` pairs for `LargeBlobs` via per-commit diffs including merges (`git log --raw --root --diff-merges=first-parent --no-abbrev --no-renames --format=%H <pushed_oids> --not <LocalRetainedTips>`, costing `O(changed files)` rather than `O(commits × tree size)`), matching lines whose new blob OID is in `LargeBlobs`, and route via §3.4. Any blob in `LargeBlobs` matching no diff line (e.g., an annotated tag pointing directly to a blob) skips path-attribute Rules 3–4 and is routed by Rules 1, 2 (`hard_text_ceiling`), and 5 (UTF-8 sampling). Deduplicate CDC chunks strictly against `M_eff.live_chunk_index`.
3. **Self-Contained Packing & Durability Barrier:**
   - Pipe the explicit sorted list of non-CDC Git OIDs (never `--revs`!) into `git pack-objects --stdout --window=<push_window> --depth=<push_depth> --window-memory=<window_memory> --delta-base-offset` (no `--thin`).
   - > **Explicit Self-Contained Pack Trade-Off:** Because `.pvk` packs have zero cross-pack deltas, a single-commit incremental push editing a 10 MiB text blob whose prior version lives in an older manifest pack uploads 1 zlib-compressed copy (~1–2 MiB). Multi-commit pushes touching that file delta commits 2..N within the push pack immediately, and compaction merges recent pushes into one geometric tier where `git pack-objects` collapses versions to `< 4 KiB` deltas.
   - Wrap Git pack + `CDC_RECIPES` + `COMMIT_PARENTS` + `PACK_OBJECT_INDEX` -> `packs/<pack_id>.pvk`; bundle new chunks -> `chunks/<cpack_id>.pvc`.
   - Upload `.pvc` and `.pvk` first. In `DirectConfirmed` mode, assert `operations/stat` (`showHash: true`) confirms **both** `Size` and remote hash (e.g., Drive MD5) before uploading the op.
   - Set `base_manifests = sorted(M_tips)`, `parent_ops = OpAntichain(M_eff.op_frontier ∪ O_live)`, `dag_height = 0` if `parent_ops == ∅` else `1 + max(p.dag_height)`, `nonce = uuid_v4()`. Upload `ops/<op_id>.json` (confirming size + remote hash in Direct mode).

---

### 2.7 State Transition 5: Fetch (Single-Lock & Unified OID Dedup)

1. Resolve `(M_eff, O_live, EffectiveRefs, EffectiveConflicts)` (updating `highest_seen_manifest` watermark).
2. Download needed `.pvk` / `.pvc` whole-file sequentially into local cache, verifying `BLAKE3(entire_file) == filename_id`.
3. **Single-Pack Ingestion & Single `lock` Line:**
   - **Fast path (1 `.pvk`, 0 CDC blobs):** Pipe `.pvk`'s `GIT_PACK` into `git index-pack --stdin --keep=packvcs-<pid>` -> emit **1** `lock <path>.keep` line.
   - **Multi-pack / CDC path:** Maintain a single `seen_oids: HashSet<Oid>` spanning **both** `GIT_PACK` objects and `CDC_RECIPES` blobs (handling the case where the same blob OID was stored as a Git object in one `.pvk` and a CDC recipe in another).
     - If all fetched `.pvk` object sets and CDC recipes are pairwise disjoint: raw-concatenate `GIT_PACK` entry bodies (preserving `OFS_DELTA` relative offsets verbatim without decompression) + append `GitOID`-verified reassembled CDC blobs -> pipe into **ONE** `git index-pack --stdin --keep=packvcs-<pid>`.
     - If any OID overlaps across packs/recipes: stream deduplicated objects (each OID emitted once) into **ONE** `git index-pack --stdin --keep=packvcs-<pid>` (passing `--strict` / `fetch.fsckObjects=true`).
     - Emit **at most ONE** `lock <path>.keep` line!
4. **Connectivity Check:** If `option check-connectivity true`, run `git rev-list --objects --quiet <fetched_oids> --not --all` (identical to Git's `connected.c`: walks entire history on fresh clone where `--all` is empty, and only newly fetched objects on incremental fetch!). Emit `connectivity-ok` iff exit `0`, followed by blank line.

---

### 2.8 State Transition 6: Direct-Only Compaction, Quarantine Rescue & Two-Pass GC

#### A. Preconditions, Authority & Advisory Lease
1. **Direct Mode Required:** `packvcs compact` and `packvcs gc` require `DurabilityClass::DirectConfirmed` (refuse FUSE mounts with exit `2`, preventing VFS deletes from outrunning queued manifest uploads).
2. **Authority & Safe Handover Check (Zero-Fork Normal Handover + Explicit `--takeover`):** Both `compact` and `gc` check `client_id` against `M_eff.policy.compaction.designated_compactors`:
   - **Normal live handover (zero fork, zero flags):** Operator runs `packvcs policy set --designated-compactors <hostB>`. Old compactor A folds that `policy_update` op into a manifest `M_handover` (recording `hostB` in `M_handover.policy`) and steps down. Once `M_handover` is committed, `hostB` sees itself in `M_eff.policy` and compacts normally with zero overlap.
   - **Dead-compactor takeover (explicit `--takeover`):** Because a healthy compactor A only holds a lease while actively compacting, an idle gap cannot prove A is dead (no background liveness daemon is used). If A is permanently gone and cannot fold `policy_update`, the operator explicitly runs `packvcs compact --takeover` (or `packvcs gc --takeover`) on `hostB`. `--takeover` permits `hostB` to act on an uncompacted `policy_update` naming `hostB` in `EffectivePolicy`, provided no unexpired lease from A is currently present in `leases/`. Without `--takeover` (or `--force`), `hostB` exits `6`.
   - **Auto-compaction ownership:** Auto-compaction (`|O_live| >= auto_compact_op_threshold`) may run after a `DirectConfirmed` push **only** on a designated compactor already in `M_eff.policy` and **only after** the push session shuts down its `rcd` and closes its `LOCK_SH` lockfile (preventing self-deadlock!).
3. **Serialized Drive Dedupe Phase (Non-Deadlocking Timed `LOCK_EX` Outside `rcd`):** Before starting `rcd` (with no `LOCK_SH` held by this process—never converting locks in-place), attempt to acquire `LOCK_EX` on `~/.local/state/packvcs/rclone-conf.lock` with a **`5s` timeout**:
   - If `LOCK_EX` times out (e.g., busy local IDE polling holding `LOCK_SH`): **skip dedupe for this run** with a non-fatal `stderr` warning (`skipping Drive dedupe: another local packvcs session is active; run 'packvcs dedupe' when idle`) and proceed directly to step 4 (prevents writer starvation!).
   - If `LOCK_EX` is acquired: inspect duplicates via `rclone lsjson --hash` and run `rclone dedupe`:
     - Byte-identical duplicates -> `rclone dedupe --dedupe-mode skip <remote:subdir>` (zero rename window).
     - Non-identical `leases/` duplicates -> `rclone dedupe --dedupe-mode newest`.
     - Truncated partial CAS duplicate alongside exact-size valid copy -> `rclone dedupe --dedupe-mode largest --include "<filename>"` (valid copy untouched, zero rename window).
     - Same-size/oversized corrupt CAS duplicate -> **fail safe** with exit `3`, reporting colliding Drive IDs (never runs `--dedupe-mode rename` on a live repo).
   - Close/release the `LOCK_EX` fd completely, then open a fresh `LOCK_SH` fd before starting the session `rcd` (launched **without** `--metadata`/`-M`).
4. **Advisory Compaction Lease:** Filename `leases/compact_<started:012>_<expires:012>_<client_hex>_<nonce_16>.json`. List `leases/`; if **any** other unexpired lease exists, back off (exit `6`). Write own lease (`TTL = 900s`, without setting `btime` metadata), wait jittered `2–3s`, re-list; if **any** peer unexpired lease appeared, delete own lease and exit `6`. Background heartbeat renews every `300s` (write new lease, delete old); delete on completion.
5. **Simple Clock Sanity (Zero Probe Files):**
   - `packvcs` uses the designated compactor's local UTC clock (`now = SystemTime::now()`), assuming standard NTP sync on the designated compactor (no extra probe files, no false positives after multi-week vacations).
   - **Backwards-clock guard (with 300s peer-skew tolerance):** If `now + 300 < M_eff.created_at`, abort Pass-2 deletion with exit `3`.
   - **Opportunistic free `btime` cross-check:** Because `rcd` never runs with `--metadata`/`-M` and lease uploads omit `btime`, Google Drive assigns its own server `createdTime` (`btime`) on the **already-uploaded advisory lease file**. When statting that lease (`operations/stat` with `opt: {metadata: true}`), if `Metadata.btime` is present, assert `|now - lease.btime| <= 300s`; on >5 min skew (catching both forward and backward CMOS/VM clock jumps with zero extra uploads and zero vacation false positives!), abort Pass-2 deletion with exit `3`. On generic backends without server-assigned `btime`, rely on local NTP + the backwards-clock guard.

#### B. Compaction Execution (Cross-Tier Reachability + Quarantine Rescue)
1. Check compactor `last_written_manifest` watermark (§2.3.3). Compute `(M_eff, M_tips, O_live, O_pending, EffectiveRefs, EffectiveConflicts, EffectiveHeadSymref, EffectivePolicy)`.
2. **Object-Closure Check on `O_live` & Quarantined Descendants:** Verify every object reachable from `o ∈ O_live` exists in `M_eff.active_packs ∪ M_eff.quarantine_packs ∪ packs(O_live)`. Any op failing closure (and any new descendant op in `QuarantinedClosure \ QuarantinedOpIds`) is **not** folded into `M_new.op_frontier` and is recorded in `M_new.quarantined_ops` with `{ op_id, packs, chunk_packs, quarantined_at: now }` (excluded from `O_live` on all subsequent reads and retained for `max(dead_data_seconds, orphan_grace_seconds)` with its original `quarantined_at` preserved untouched until expiry).
3. **Full Cross-Tier Reachability Walk:** Compute `ReachableAll` (Git OIDs) and `ReachableChunks` (CDC chunk IDs from all `CDC_RECIPES` whose `blob_oid ∈ ReachableAll`) by walking `EffectiveRefs ∪ EffectiveConflicts` across **ALL active packs (`P_0..P_{n-1}` — never stopping at untouched large packs!), `packs(O_live)`, AND `M_eff.quarantine_packs`**. (Blobs in untouched packs need not be decompressed or copied, only referenced by OID.)
4. **Independent Geometric Repacking (`r = 2`):**
   - **`.pvk` Packs:** Sort `M_eff.active_packs` ascending by `file_size` (`P_0 <= ... <= P_{n-1}`, excluding packs `>= max_pack_size` unless `--full` or dead ratio `> dead_ratio_permille / 1000`). Select prefix `0..=k` violating `size(P_{k+1}) >= r * (sum_{j<=k} size(P_j) + size(packs(O_live)))`.
     - **Live Objects (including Quarantine Rescue):**
       `LiveAll = ((ObjectsIn(P_0..P_k ∪ packs(O_live)) ∪ ObjectsIn(M_eff.quarantine_packs)) ∩ ReachableAll) \ ObjectsIn(P_{k+1}..P_{n-1})`
     - **Single-Representation Deduplication & Packing:** For any blob OID present in `LiveAll` as **both** a Git object (in one source pack) and a `CDC_RECIPE` (in another), pick **exactly one** representation so `PACK_OBJECT_INDEX` never contains duplicate OIDs: prefer the **Git object** if `resolved_size <= cdc.hard_text_ceiling`, else prefer the **`CDC_RECIPE`**. Partition the resulting unique OIDs into `LiveGitOids` (packed via explicit OID list to `git pack-objects --stdout --window=50 --depth=50 --window-memory=256m --delta-base-offset`, never `--revs`!) and `LiveCdcRecipes` (copied directly from source `.pvk` `0x02 CDC_RECIPES` sections, including rescued quarantine recipes, into the new live `.pvk`'s `0x02 CDC_RECIPES` section!). Emit **1 new `indexes/pidx_<id>.pvx`** replacing only `P_0..P_k`'s `pidx` layers.
     - **Dead Objects:** `DeadAll = ObjectsIn(P_0..P_k ∪ packs(O_live)) \ ReachableAll` -> separate `QUARANTINE` `.pvk` (with both dead Git objects and dead `CDC_RECIPES`, stamped `quarantined_at = now`, excluded from `pack_index_layers`).
   - **`.pvc` Chunk-Packs (Independent Schedule):** Same `r = 2` rule (`max_chunk_pack_size = 256 MiB`):
     - `LiveChunks = ((ChunksIn(C_0..C_m ∪ cpacks(O_live)) ∪ ChunksIn(quarantine_cpacks)) ∩ ReachableChunks) \ ChunksIn(C_{m+1}..C_{p-1})` *(rescues quarantined chunks!)*
     - `DeadChunks = ChunksIn(C_0..C_m ∪ cpacks(O_live)) \ ReachableChunks` -> `QUARANTINE` `.pvc` (`quarantined_at = now`).
     - Emit **1 new `indexes/cidx_<id>.pvx`** replacing only `C_0..C_m`'s `cidx` layers.
   - **`hdag` History-DAG Layers (Append-Only):** Geometrically merge prefix `H_0..H_q` + new folded op edges + new manifest edges into **1 new `indexes/hdag_<id>.pvx`**, carrying **100%** of historical edges forward verbatim.

#### C. Two-Pass Orphan GC & Expiry Lifecycle (Safe for Both `compact` and Standalone `gc`)
1. **Drop Expired Entries BEFORE Computing `LiveSet(M_new)`:**
   Before finalizing `M_new`, partition prior expiry-tracked sets using `now`:
   - `ExpiredQuarantines` = entries in `M_eff.quarantine_packs ∪ M_eff.quarantined_ops` with `now - quarantined_at >= max(retention.dead_data_seconds, gc.orphan_grace_seconds)`.
   - `ExpiredTombstones` = entries in `M_eff.tombstones` with `now - tombstoned_at >= grace(kind)` (`tombstone_grace_seconds`, `manifest_grace_seconds`, or `op_grace_seconds`, never dropping `op_frontier_files`).
   - `ExpiredOrphans` = entries in `M_eff.orphan_candidates` with `now - first_seen_at >= gc.orphan_grace_seconds`.
   - Build `M_new` containing **only the unexpired** `quarantine_packs`, `quarantined_ops`, and `tombstones` (plus any newly created ones from this run).
   - Let `PendingDeleteFiles` be the set of all file paths from `ExpiredOrphans ∪ ExpiredTombstones ∪ ExpiredQuarantines` (including each expired quarantined op's `ops/<op_id>.json` and its listed `packs` & `chunk_packs`).
2. **Exact `LiveSet(M_new)`:**
   `LiveSet(M_new) = AllReferenced(M_new) ∪ UnfoldedLiveOpsAndPacks ∪ M_new.tombstones`
   where `UnfoldedLiveOpsAndPacks` = all ops in `O_live` (and their `.pvk`/`.pvc` packs) NOT folded into `M_new.op_frontier` (protecting live uncompacted pushes during standalone `packvcs gc`). Because `M_new` already dropped expired quarantines and tombstones in step 1, genuinely expired files are **no longer in `LiveSet(M_new)`**, while any content-addressed path still referenced by a live pack/op/index in `M_new` stays protected!
3. **Pass 1 (Mark):** For every remote file `f` in `packs/`, `chunks/`, `indexes/`, `ops/`, `manifests/` with `f ∉ LiveSet(M_new)` AND `f ∉ PendingDeleteFiles` (including `O_pending` and its packs): preserve existing `first_seen_at` if already in `M_eff.orphan_candidates`, else add `(f, first_seen_at = now)`. Clear any candidate now in `LiveSet(M_new)`.
4. **Commit `M_new` Durably FIRST:** Upload all new `.pvk`, `.pvc`, `pidx`, `cidx`, `hdag` files (verifying size + remote hash via `operations/stat`), upload `manifests/m_<seq:012>_<blake3_64>.json` (verifying size + remote hash), and persist `last_written_manifest` in local `watermark.json`.
5. **Pass 2 (Sweep — ONLY AFTER `M_new` IS DURABLY CONFIRMED):**
   - For every `f ∈ PendingDeleteFiles`: **re-check `f ∉ LiveSet(M_new)`**, then physically delete `f`. (If the process crashes before Pass 2 finishes, any straggler files are no longer referenced by `M_new` and will be marked and swept safely by a future GC run.)
   - **Expired leases:** Delete when `expires_unix + 3600 < now`.

**Unified Grace Period Invariant:**
`tombstone_grace_seconds >= orphan_grace_seconds`, `manifest_grace_seconds >= orphan_grace_seconds`, and `op_grace_seconds >= orphan_grace_seconds`!
- **Direct-only default:** `259_200s` (72h) for all four.
- **FUSE / Mixed-client default:** `1_209_600s` (14d) for all four (preventing a concurrent compactor from deleting a pack while a delayed manifest referencing it is still invisible).
- **Hard floor:** `3600s` (overridable only via `--force-unsafe-grace` for tests).

---

## 3. Exact On-Disk & Binary Formats

### 3.1 Remote Directory Layout (100% Write-Once — Zero In-Place Mutations)

```text
<repo-root>/
  config.toml                                                           # Write-once at init (strictly immutable)
  manifests/
    m_<seq:012>_<blake3_64>.json                                        # Immutable manifests
  ops/
    <op_id_blake3_64>.json                                              # Immutable ops
  packs/
    <pack_id_blake3_64>.pvk                                             # Self-contained pack container
  chunks/
    <cpack_id_blake3_64>.pvc                                            # FastCDC chunk bundle
  indexes/
    pidx_<layer_id_blake3_64>.pvx                                       # .pvk object index layer
    cidx_<layer_id_blake3_64>.pvx                                       # .pvc chunk index layer
    hdag_<layer_id_blake3_64>.pvx                                       # Append-only Op-DAG + Manifest-DAG layer
  leases/
    compact_<started:012>_<expires:012>_<client_hex>_<nonce_16>.json    # Advisory lease (write-once)
```

### 3.2 Common Binary Container Envelope (`.pvk`, `.pvc`, `.pvx`)

Little-endian; all offsets, sizes, and fanout counts are `u64`.
- **Header (64 bytes, offset `0`):** `magic: [u8; 8]` (`PVKPACK\0` / `PVCHUNK\0` / `PVXINDX\0`), `version: u16` (`1`), `object_format: u8` (`1=SHA-1`, `2=SHA-256`), `subtype: u8` (`0` for `.pvk`/`.pvc`; `1=pidx`, `2=cidx`, `3=hdag` for `.pvx`), `incompat_flags: u32`, `compat_flags: u32`, `section_count: u32`, `section_table_offset: u64`, `total_file_size: u64`, `reserved: [u8; 24]`.
- **Section Offset Table (`section_count * 56` bytes):** `section_id: u32`, `section_flags: u32` (`bit 0 = zstd`), `offset: u64`, `length: u64`, `section_blake3: [u8; 32]`.
- **Footer (96 bytes, at `total_file_size - 96`):** `footer_magic: [u8; 8]` (`PVKEND01` / `PVCEND01` / `PVXEND01`), `section_table_offset: u64`, `section_count: u32`, `reserved: u32`, `total_file_size: u64`, `section_table_blake3: [u8; 32]`, `body_blake3: [u8; 32]` (`BLAKE3(file[0 .. total_file_size - 32])`; filename `<id>` is `BLAKE3(entire_file)`).
- **Authenticated Suffix Range Reads (`> 64 MiB`, Direct mode only):** Manifest entries store `footer_blake3 = BLAKE3(footer_96_bytes)`, authenticating `manifest -> footer_blake3 -> section_table_blake3 -> section_blake3` end-to-end.

### 3.3 Section Payloads (`OID_LEN = 20 | 32`)

- **`.pvk`:**
  - `0x01 GIT_PACK`: Self-contained Git packfile v2 (`OFS_DELTA` only, trailing Git checksum).
  - `0x02 CDC_RECIPES`: `recipe_count: u64`, sorted by `blob_oid`: `(blob_oid: [u8; OID_LEN], resolved_size: u64, chunk_count: u32, flags: u32, [(chunk_id: [u8; 32], raw_len: u64); chunk_count])`.
  - `0x03 COMMIT_PARENTS`: `commit_count: u64`, sorted by `commit_oid`: `(commit_oid: [u8; OID_LEN], committer_time: i64, parent_count: u32, [[u8; OID_LEN]; parent_count])`.
  - `0x04 PACK_OBJECT_INDEX`: `fanout: [u64; 256]` + sorted (`OID_LEN + 28` bytes): `(oid, base_type: u8 [1=commit,2=tree,3=blob,4=tag], storage_kind: u8 [0=git_full,1=git_ofs_delta,2=cdc_recipe], flags: u16, data_offset: u64, resolved_size: u64, compressed_size: u64)`.
- **`.pvc`:**
  - `0x10 CHUNK_DATA`: Concatenated chunk payloads.
  - `0x11 CHUNK_INDEX`: `fanout: [u64; 256]` + sorted 60-byte records: `(chunk_id: [u8; 32] [BLAKE3 of raw uncompressed chunk], compression: u8 [0=none,1=zstd], flags: u8, reserved: u16, data_offset: u64, resolved_size: u64, compressed_size: u64)`.
- **`pidx_*.pvx` (`subtype = 1`):** `0x20 LAYER_PACK_TABLE` (80B/pack: `pack_id`, `pack_kind=0`, `reserved[7]`, `file_size`, `footer_blake3`) + `0x21 LAYER_OBJECT_INDEX` (`fanout: [u64; 256]` + sorted `OID_LEN + 32` bytes).
- **`cidx_*.pvx` (`subtype = 2`):** `0x20 LAYER_PACK_TABLE` (`pack_kind=1`) + `0x22 LAYER_CHUNK_INDEX` (`fanout: [u64; 256]` + sorted 64-byte records).
- **`hdag_*.pvx` (`subtype = 3`):** `0x24 LAYER_OP_DAG` (`op_count: u64`, sorted: `op_id`, `dag_height`, `parent_count`, `parent_ops[]`) + `0x25 LAYER_MANIFEST_DAG` (`manifest_count: u64`, sorted: `manifest_id`, `seq`, `parent_count`, `parent_manifests[]`).

### 3.4 Content-Aware CDC Routing, Precedence & Runtime Validation

1. **Runtime `config.toml` CDC Validation (Mandatory in Release Builds):**
   Enforce `fastcdc::v2020`'s exact constants:
   - `64 <= min_chunk_size <= 1_048_576` (`MINIMUM_MIN..=MINIMUM_MAX`)
   - `256 <= avg_chunk_size <= 4_194_304` (`AVERAGE_MIN..=AVERAGE_MAX`)
   - `1024 <= max_chunk_size <= 16_777_216` (`MAXIMUM_MIN..=MAXIMUM_MAX`)
   - `min_chunk_size <= avg_chunk_size <= max_chunk_size` and even values. Reject invalid config with exit `2`.
2. **Routing Precedence for Blob of Size `S` Across All `(commit_oid, path)` Occurrences:**
   Query `git check-attr --source=<commit_oid> --stdin -z text binary delta packvcs-chunk` for each occurrence:
   1. If `S < cdc.min_blob_size` (`2 MiB`) -> **Git pack (`.pvk`)**.
   2. **Hard OOM Ceiling (overrides `.gitattributes`):** If `S > cdc.hard_text_ceiling` (`128 MiB`) -> **FastCDC (`.pvc`)** (unconditionally prevents `git pack-objects` OOM on multi-gigabyte blobs).
   3. If any path sets `packvcs-chunk=false`, `text`, or explicit `delta` -> **Git pack (`.pvk`)** (conservative text-wins rule when the same OID appears at multiple paths).
   4. If any path sets `packvcs-chunk=true`, `binary`, or `-delta` -> **FastCDC (`.pvc`)**.
   5. Otherwise, sample up to 3 × 16 KiB slices (head, middle, tail) with UTF-8 multi-byte boundary trimming (skip up to 3 leading continuation bytes `(b & 0xC0) == 0x80` on middle/tail; ignore incomplete trailing lead sequence where `error_len() == None`): no NUL + valid UTF-8 -> **Git pack**; binary -> **FastCDC** (`256 KiB / 1 MiB / 4 MiB`, `Level2`; zstd-1 iff `compressed_len < 0.92 * raw_len`).

### 3.5 Metadata Schemas

- **Per-Installation `client_id`:** Generated once on first run into `~/.config/packvcs/client_id` as `<sanitized-hostname>-<uuid_v4_12>` (eliminates hostname collisions across laptops/containers).
- **`config.toml`:** Strictly immutable after `init` (stores `repo_uuid` [UUIDv4], `format_version`, `object_format`, `history_mode`, and frozen `[cdc]` parameters).
- **Manifest `policy` (Integer-Only — Canonicalized via RFC 8785 JCS for `policy_hash`):**
  ```json
  {
    "compaction": {
      "designated_compactors": ["macbook-pro-4f8c2e109b3a"],
      "auto_compact_op_threshold": 16,
      "lease_ttl_seconds": 900
    },
    "repack": {
      "geometric_factor": 2,
      "push_delta_window": 10,
      "push_delta_depth": 50,
      "compact_delta_window": 50,
      "compact_delta_depth": 50,
      "window_memory_bytes": 268435456,
      "max_pack_size": 536870912,
      "max_chunk_pack_size": 268435456,
      "dead_ratio_permille": 300
    },
    "gc": {
      "orphan_grace_seconds": 1209600,
      "tombstone_grace_seconds": 1209600,
      "manifest_grace_seconds": 1209600,
      "op_grace_seconds": 1209600
    },
    "retention": {
      "dead_data_seconds": 2592000
    }
  }
  ```
- **Op & Manifest JSON:** Plain UTF-8 JSON hashed over raw file bytes (`BLAKE3`). Manifest stores `"quarantined_ops": [{ "op_id": "...", "packs": ["packs/...pvk"], "chunk_packs": ["chunks/...pvc"], "quarantined_at": 1796370000 }]`; Op includes `"base_manifests"`, `"parent_ops"`, `"dag_height"`, `"atomic_group"`, `"updates"`, `"conflict_resolutions"`, `"head_symref_update"`, `"policy_update"`.

---

## 4. Git Remote Helper & Native CLI Specification

### 4.1 Complete `gitremote-helpers(7)` Option Matrix

| Option | Response | Behavior |
| :--- | :--- | :--- |
| `option verbosity <n>`, `option progress {true\|false}`, `option cloning {true\|false}`, `option followtags {true\|false}`, `option object-format true`, `option check-connectivity {true\|false}`, `option atomic {true\|false}`, `option force {true\|false}`, `option dry-run {true\|false}`, `option cas <ref>:<expect>`, `option force-if-includes {true\|false}`, `option push-option <str>`, **`option depth 0`** | `ok` | Fully supported. `option depth 0` (sent by `builtin/fetch.c` `backfill_tags` on ordinary `git fetch` to follow annotated tags) is a no-op returning `ok` without clearing any earlier unsupported option flag. `force-if-includes` is enforced client-side by Git before `push`; `dry-run` validates without uploading; `cas` C-unquotes non-ASCII refs. |
| `option depth <n>` (`n > 0`), `option deepen-since <ts>`, `option deepen-not <ref>`, `option deepen-relative {true\|false}`, `option update-shallow {true\|false}`, `option filter <spec>` | `unsupported` + **abort `fetch`** | Because `builtin/clone.c` ignores `unsupported` on `depth` and `filter` and `git fetch --depth` only warns, the helper records the unsupported request and **aborts `fetch` non-zero with a clear `stderr` error**. On `git clone`, aborting causes Git to delete the clone directory cleanly. On `git fetch --filter` in an *existing* repo, Git's `partial_clone_register` already wrote `promisor = true` / `partialclonefilter` into `.git/config` before calling `fetch`, so the `stderr` error explicitly prints the `git config --unset` commands to clean up `.git/config`. |
| `option pushcert {true\|false\|if-asked}`, `option signed {true\|false}`, `option from-promisor {true\|false}`, `option no-dependents {true\|false}`, unknown options | `unsupported` | Git aborts signed pushes (`--signed`) cleanly; unknown options fail safely. |

### 4.2 Conflict Naming, Wire Transcripts & CLI

- **Conflict Ref Format:** `refs/packvcs/conflicts/<enc(R)>/<op_id_64>` where `enc(R)` strips leading `refs/` and percent-encodes `%` -> `%25`, `/` -> `%2F` (`heads%2Fmain`, `tags%2Fv1`). Never advertised under `refs/heads/*`; `--mirror` deletions rejected unless paired with target ref `R` or `-o allow-conflict-delete`.
- **Wire Transcripts:**
  - **Fetch:** Emits `:object-format sha1|sha256`, `@<head_symref> HEAD`, canonical refs, and `refs/packvcs/conflicts/...`; ingests all needed packs/CDC blobs into **1** local pack -> **1** `lock <path>.keep` line -> verifies `git rev-list --objects --quiet <fetched_oids> --not --all` -> `connectivity-ok`.
  - **Push (CAS + `--atomic` + `--dry-run` + `--force-if-includes`):** Accepts `option cas`, `option atomic`, `option dry-run`, `option force-if-includes`; on mid-push CAS race emits exact `error <dst> stale info` + `error <sibling> atomic push failed` (exact `non-fast forward`, `fetch first`, `needs force` for other rejections).
- **Retention vs. Shallow:** v1 supports `history_mode = "full"` + 30-day `QUARANTINE` dead-data retention; `history_mode = "shallow"` is deferred to v2 (gated by `incompat_flags` bit 0, writing `$GIT_DIR/shallow` only when parents are missing locally and rejecting branches forked before `shallow_boundaries` by default).
- **Native CLI (`packvcs`):** `init`, `clone`, `setup-remote`, `status`, `compact` (Direct-only, `--takeover`), `gc` (Direct-only, `--takeover`), `dedupe` (Direct-only, timed `LOCK_EX` outside `rcd`), `set-head`, `policy set`, `conflicts list|drop`, `restore`, `verify`, `doctor`.
  - **Exit Codes:** `0` ok, `1` I/O or transient Drive-lag retry failure, `2` usage/config/FUSE-compaction-rejected error, `3` integrity/clock-jump/unrepairable-duplicate error, `4` ref/CAS/atomic rejection, `5` transport/auth unavailable, `6` compaction/GC skipped (unauthorized compactor or active peer lease).

---

## 5. Testing, Verification & Performance Benchmarking Architecture

Testing is organized into three layers with automated correctness oracles, deterministic seeded state-machine fuzzing, fault-injection scenarios (`T1..T12`), and Drive-physics performance budgets (`B1..B6`).

### 5.1 Three-Layer Test Harness

1. **Layer 1 — Deterministic In-Process Simulation (`cargo test --lib`):**
   - **`VirtualClock` trait:** Replaces `SystemTime::now()` across the engine so 14-day grace windows, 30-day quarantine purges, 900s lease heartbeats, and clock skews execute deterministically in milliseconds with zero `sleep()` calls.
   - **`FakeDriveBackend` (implements `Backend`):** Stores files keyed by synthetic `DriveId` (allowing multiple files with the exact same path), tracks separate server-assigned `btime` vs. client-supplied `mtime`, computes MD5 hashes, supports per-file visibility lag (non-linearizable `list`), injected I/O errors/truncations, and records exact instrumentation counters (`api_calls_by_op`, `bytes_uploaded`, `bytes_downloaded`, simulated Drive wall-time model: `150 ms/API call + bytes / 20 MB/s`).
   - **`FakeFuseProxy` (wraps `FakeDriveBackend`):** Simulates per-client `--dir-cache-time` directory snapshots, client-preserved `mtime`, per-file out-of-order writeback queues (e.g., flushing `ops/*.json` ahead of `packs/*.pvk`), immediate remote `unlink()` while uploads remain queued, and VFS cache wipes.

2. **Layer 2 — Real `git` End-to-End Integration (`cargo test --test e2e`):**
   - Compiles a test-only transport (`--features test-sim`, URL scheme `packvcs::sim://<unix-socket-to-harness>`) so **real `git` binaries** (`git clone`, `git fetch`, `git push --atomic --force-with-lease --force-if-includes --dry-run --mirror --prune`, `git merge`, `git tag -a`, `git fsck --full --strict`) spawn the real `git-remote-packvcs` executable over live `stdin`/`stdout` pipes while the harness drives `FakeDriveBackend` / `FakeFuseProxy` and `VirtualClock`.
   - Every `git` subprocess assertion captures wire traces, exit codes, `stderr` warnings, `.git/config` mutations, and `$GIT_DIR/objects/pack/*.keep` files.

3. **Layer 3 — Real `rclone` & Live-Drive Integration Smoke Suite (`cargo test --test rclone_live -- --ignored`):**
   - **Local `rclone` CI suite** (runs wherever `rclone` is installed, using `rclone`'s `local:` / `memory:` backend): exercises the real `rclone rcd --rc-addr unix://... --rc-serve --rc-serve-no-modtime` (verifying `--metadata`/`-M` is NOT passed), `RCLONE_RC_USER`/`RCLONE_RC_PASS` env auth, `operations/stat` `showHash` + `metadata: true`, `LOCK_SH`/`LOCK_EX` `flock` across multiple real processes, and `rclone dedupe`.
   - **Optional real Google Drive nightly/manual suite** (gated by `PACKVCS_TEST_GDRIVE_REMOTE=gdrive_test:packvcs-ci-<uuid>`): verifies real Google Drive duplicate-ID creation, server-assigned `createdTime` (`btime`) cross-check, `rclone dedupe --dedupe-mode skip|largest`, and end-to-end `clone`/`push`/`compact`/`gc` against live Drive APIs.

### 5.2 Automated Correctness Oracles & Fuzzing

Every fault-injection test (`T1..T12`) and randomized fuzz run validates state against two independent oracles (never just "command exited 0"):

1. **Fresh-Clone & Content Oracle (`assert_clone_oracle`):**
   - Clones the remote into a brand-new empty directory using `git -c fetch.fsckObjects=true clone`.
   - Runs `git fsck --full --strict --dangling` (asserting exit `0` and zero missing/corrupt objects).
   - Asserts all canonical refs, `HEAD` symref, and unresolved conflict refs match expected OIDs bit-for-bit.
   - Checks out every canonical tip and verifies every file's SHA-256 against the ground-truth working tree (catching any silent CDC chunk-reassembly mismatch).
   - Asserts zero leftover `.keep` files in `$GIT_DIR/objects/pack/` and zero `also locked` warnings.

2. **Raw-Storage Structural Oracle (`assert_storage_invariants`):**
   - Scans every raw file on the backend directly without trusting the engine's cache:
     - Verifies `BLAKE3(entire_file) == filename_id`, `footer.body_blake3`, `footer.section_table_blake3`, every `section_blake3`, and `manifest_entry.footer_blake3` consistency.
     - Verifies **zero duplicate OIDs** inside every `.pvk` `PACK_OBJECT_INDEX`, **zero `REF_DELTA` entries**, and that every `OFS_DELTA` base offset resolves strictly within the same `GIT_PACK` section.
     - Verifies **active closure**: every Git object, CDC recipe, and CDC chunk reachable from `M_eff.refs ∪ M_eff.conflicts` resides in `M_eff.active_packs ∪ M_eff.active_chunk_packs` (never exclusively in `quarantine_packs` or `tombstones`).
     - Verifies `hdag` continuity: every manifest in `M_all` and every folded op traces back cleanly to genesis `M_0`.

3. **Seeded State-Machine Fuzzer (`PACKVCS_FUZZ_SEED`, `proptest`):**
   - Runs 100+ randomized histories of 50–200 operations across 3–5 clients (mix of Direct + FUSE) and 1–2 compactors: random commits (small text, large binary, merge commits, annotated tags), pushes (FF, force, CAS, atomic, delete), out-of-order FUSE flushes, VFS cache wipes, Drive duplicate injections, `list` lags, mid-upload/mid-GC crashes, compactions, GCs, and conflict resolutions.
   - Asserts five **universal invariants** after every step:
     1. *No lost committed work:* Every commit whose push op became visible and was not explicitly deleted/force-rewritten remains reachable from a canonical ref or conflict ref.
     2. *Single-compactor finality:* In single-compactor mode, once a manifest commits `refs[R] = X`, no reader or later manifest regresses `R` (except via explicit force/delete against `X`).
     3. *Cross-client determinism:* Any two clients seeing the same remote snapshot produce byte-identical `list` output regardless of local `$GIT_DIR/objects`.
     4. *Post-purge integrity:* Advancing `VirtualClock` past `max(dead_data_seconds, orphan_grace_seconds)` + running 2 GC passes always passes `assert_clone_oracle` and `assert_storage_invariants`.
     5. *Eventual space reclamation:* Once all clients flush/quiesce and clock advances past all grace periods + 2 GC passes, `0` expired orphans, expired tombstones, or expired quarantines remain on the backend.

4. **Binary Parser Fuzzing (`cargo-fuzz`):**
   - Fuzz targets on `.pvk`, `.pvc`, and `pidx`/`cidx`/`hdag` `.pvx` decoders (bit flips, truncations, hostile `u64` lengths/offsets `> 2^32`, malformed fanout tables, zstd bombs). Asserts zero panics, bounded memory allocation (`<= max_section_cap`), and explicit `IntegrityError` (exit `3`) on any tampered byte.

### 5.3 Fault-Injection Verification Matrix

All `T1..T12` tests run automatically in Layer 1 + Layer 2 and invoke both `assert_clone_oracle` and `assert_storage_invariants` at every checkpoint:

| # | Scenario | Fault Injection & Setup | Quantitative Bounds / Timing | Expected Result & Hard Assertions |
| :--- | :--- | :--- | :--- | :--- |
| **T1** | **Multi-day writeback delay, pack/op reordering & out-of-order parent ops** | (a) FUSE push `op_A (C0->C1)` at `T=0`; pack arrives `T=+96h` (`mtime = T-10d`). Direct client pushes `C0->C2` and compacts `M_1` at `T=+2h`; Direct GC runs at `T=+24h, +72h`.<br>(b) FUSE pushes `op_1 (C2->C3)` then `op_2 (C3->C4, parent_ops=[op_1])`; `op_2` arrives `T=+10h`, Direct compaction runs `T=+11h`, `op_1` arrives `T=+12h`. | `orphan_grace = tombstone_grace = 14d`; delay `96h`; `mtime` age `10d` | (a) Never blocks (`< 2s`), ignores `mtime`, keeps `main = C2`, diverts `C1` to conflict ref at `T=+96h`.<br>(b) `op_2` stays pending at `T=+11h` (missing `parent_ops`), never creates spurious conflict, fast-forwards `main -> C4` at `T=+12h`. |
| **T2** | **Wiped VFS cache, standalone `gc`, quarantined-op closure & expiry deletion** | (a) `op_1` (pack permanently lost) + `op_2` (`parent_ops=[op_1]`).<br>(b) Live uncompacted `op_live` pushed while standalone `packvcs gc` runs repeatedly over 20 days without `compact`.<br>(c) Closure-failing `op_bad` quarantined in `M_1`, plus descendant `op_child` (`parent_ops=[op_bad]`, whose commit descends from `main`); run `list` and compactions at `T0 + 1d` and `T0 + 30d + 1s`. | `orphan_grace = 14d`; `dead_data = 30d`; probe `grace ± 1s` & `30d ± 1s` | (a) Both stay pending; retained at `grace - 1s`, deleted at `grace + 1s`.<br>(b) `op_live` and its packs stay in `LiveSet(M_new)` and are never deleted by `gc`.<br>(c) Both `op_bad` and `op_child` are excluded by `QuarantinedClosure` (cannot FF-promote `main`); `M_new` drops expired quarantine entries before `LiveSet` so Pass 2 **physically deletes** `op_bad`, `op_child`, and their packs at `30d + 1s`. |
| **T3** | **FUSE guards, stale dcache & clock-skew check** | (a) Run `packvcs compact`/`gc` on a FUSE mount; `git push` via FUSE to a repo with `orphan_grace = 72h`.<br>(b) FUSE reader holds stale listing from `M_5` while Direct compactor commits `M_6` and runs GC.<br>(c) Step compactor clock `-200s` (within tolerance), `-1h` behind `M_eff.created_at`, or `+5 days` ahead of Drive's `lease.btime` (`> 300s` skew); verify a normal 30-day idle vacation with synced NTP passes cleanly. | `dir_cache = 1h`; `tombstone_grace = 14d`; skew tolerance `300s` | (a) FUSE compact/gc exits `2`; FUSE push returns per-ref protocol `error <dst> FUSE push blocked...` with `0` uploads.<br>(b) Old packs survive `14d`; FUSE fetch passes `git fsck`.<br>(c) `-200s` skew & 30-day vacation succeed; `-1h` regression or `> 300s` `lease.btime` skew aborts Pass 2 with exit `3` (`0` deletes). |
| **T4** | **Drive duplicates & non-deadlocking `LOCK_SH`/`LOCK_EX` serialization** | Inject 2 Drive IDs for `packs/<id>.pvk`: (a) identical MD5; (b) `512 KiB` valid + `12 KiB` truncated; (c) `512 KiB` valid + `512 KiB` corrupt. Run two concurrent `git fetch` sessions (`LOCK_SH`), trigger auto-compaction after push, and trigger `packvcs gc` while a background fetch holds `LOCK_SH` > `5s`. | Parallel fetches never block; `LOCK_EX` timeout `5s`; `0` deadlocks; `0` rename windows | Concurrent fetches run in parallel; auto-compaction releases push `rcd`/`LOCK_SH` first (zero self-deadlock); `gc` skips `dedupe` cleanly with warning after `5s` contention without starving; when acquired, (a) `skip` leaves 1 valid ID, (b) `largest` deletes `12 KiB` copy, (c) exit `3`. |
| **T5** | **3-way divergence, compaction-order independence & uncompacted merge** | (a) `C0->C1`, `C0->C2` (`C1 < C2`), `C0->C3` (`C2 < C3`) in all 6 arrival orders, **both** uncompacted AND with a compaction injected between `op_1` and `op_3`.<br>(b) Diverged `o_1 (C0->C1)`, `o_2 (C0->C2)` resolved by uncompacted `o_merge (old=C0, new=C_m, parent_ops=[o_1, o_2], conflict_resolutions=[c1, c2])`.<br>(c) Late op `o_dup` targeting `C1` with smaller `op_id` arrives after `c1` exists. | 6 permutations × 2 compaction timings; empty local `$GIT_DIR` | (a) All cases resolve `main = C3`, `0` conflicts (via FF promotion on `is_ancestor(b, n)`).<br>(b) `o_merge` aligns via `EffBefore == C0`, advances `main = C_m`, clears `c1, c2` pre-compaction.<br>(c) `c1`'s refname never changes when `o_dup` arrives. Empty clone matches warm clone byte-for-byte. |
| **T6** | **Concurrent compactions, index tombstone safety, handover/`--takeover` & Drive lag** | (a) Under `"*"`, race Compactor A (keeps `P2` + `pidx_2`) and Compactor B (tombstones `P2` + `pidx_2`), advance past `tombstone_grace`, run GC.<br>(b) Handover: `policy set` names `hostB` while `M_eff` is 24h old -> `hostB` runs `compact` without `--takeover`; then test normal `hostA` fold into `M_handover` -> `hostB` compacts; separately test dead-`hostA` takeover via `hostB` `compact --takeover` (both with and without an active lease from A).<br>(c) Inject Drive `list` lag hiding `M_11` after `hostA` wrote it. | Clock skew `-300s`; `TTL = 900s`; duration `1200s` | (a) `pidx_2` stripped from tombstones and preserved by Pass 2 `∉ LiveSet`; `M_11a` stays in `M_vis`.<br>(b) `hostB` exits `6` without `--takeover` even after 24h (zero false takeover!); succeeds after `M_handover` OR with explicit `--takeover` when no lease from A is active (refuses if A holds an active lease).<br>(c) State-dir watermark blocks `hostA` self-fork and reader regression; heartbeat renews across `1200s`. |
| **T7a & T7b** | **Prune-vs-dedup safety, Quarantine Rescue & Physical Purge** | **T7a:** Delete `temp` -> compact (`B` quarantined) -> push `B` on `main` at `T0 + 29d23h` -> purge at `T0 + 30d1h`.<br>**T7b:** Pusher A starts at `t_0` excluding `B` (`RetainedTips[temp]`); B deletes `temp` & compacts `M_1` (quarantining `B`); A's op folds into `M_2`; purge `QUARANTINE` at `30d1h`. | `dead_data_seconds = 30d` | **T7a:** Pusher uploads `B`; at `30d1h` the expired quarantine pack is dropped from `M_new` before `LiveSet` and **physically deleted** from backend.<br>**T7b:** `M_2` rescues both Git objects and CDC chunks/recipes of `B` into live `.pvk`/`.pvc`; expired quarantine pack physically deleted at `30d1h`; fresh clone passes `git fsck`. |
| **T8a & T8b** | **Content-aware CDC, merge-commit routing, ceiling precedence & delta compression** | **T8a:** Seeded high-entropy `32 MiB` binary (1-byte interior & 10-byte boundary edits); `16 MiB` zero-padded binary (OID fidelity); `10 MiB` CJK UTF-8 spanning 16 KiB boundaries; `200 MiB` text file marked `packvcs-chunk=false` (`> hard_text_ceiling`); same blob OID at `a.txt` (`text`) and `b.bin` (`binary`); a `4 MiB` binary blob introduced **only inside a merge commit** (`--diff-merges=first-parent`) and an annotated tag pointing directly to a `4 MiB` binary blob; invalid CDC config (`avg = 16 MiB`, `min > avg`).<br>**T8b:** `10 MiB` `package-lock.json` across 5 commits (single multi-commit push & 5 pushes + compaction). | Fixed-seed high-entropy edit `<= 2 * max_chunk_size` (`8 MiB`); invalid config exit `2`; commits 2..5 delta `< 4 KiB` | **T8a:** High-entropy edit `<= 8 MiB`, exact Git OID; CJK stays in `.pvk`; `200 MiB` blob routes to `.pvc`; merge-only blob gets its path/attributes via `--diff-merges=first-parent`; tag-to-blob falls back cleanly to Rule 5 sampling; invalid CDC config exits `2` in release build.<br>**T8b:** Zero `.pvc` chunks; commits 2..5 delta to `< 4 KiB` each within multi-commit push and after compaction. |
| **T9** | **Atomic + CAS, annotated-tag `depth 0`, `--depth`/`--filter` refusal & `--mirror`** | (a) Mid-push CAS race under `--atomic`, plus `--dry-run` + `--force-if-includes` + non-ASCII `refs/heads/café`.<br>(b) Two atomic ops `o_1`, `o_2` concurrently colliding on `main` (where `o_1` also resolves `c1`).<br>(c) `git push --mirror` & `--prune` with unresolved conflicts.<br>(d) Ordinary `git fetch` on a repo with a new annotated tag (`backfill_tags` sends `option depth 0`); plus `git clone --depth 1`, `git clone --filter=blob:none`, and `git fetch --filter=blob:none` on an existing repo. | Exact tokens: `stale info`, `non-fast forward`, `fetch first` | (a) `--dry-run` & `--force-if-includes` succeed; CAS race returns exact `stale info`; `0` uploads.<br>(b) Synchronous per-round rejection rejects both atomically, preserving `c1`.<br>(c) `--prune` ignores `refs/packvcs/conflicts/*`; `--mirror` deletion rejected without `-o allow-conflict-delete`.<br>(d) Annotated-tag `git fetch` (`option depth 0` -> `ok`) succeeds; `clone --depth 1`/`--filter` aborts and removes clone dir; `fetch --filter` aborts and prints `.git/config` `--unset` cleanup instructions. |
| **T10** | **Op-DAG & Manifest-DAG supersession across repacks & GC** | Push `op_1..op_50` across `M_1..M_5`, repacking `.pvk` and `.pvc` multiple times (replacing `pidx`/`cidx`). GC `M_1..M_4` and `op_1..op_40`. Re-inject `op_10` and `M_2`. | 50 ops, 5 manifests, multiple `pidx`/`cidx` replacements | `hdag_*.pvx` retains 100% of op & manifest edges; both `op_10` and `M_2` recognized as superseded; zero rollback. |
| **T11** | **Cross-tier reachability & dual-representation compaction dedup** | Commit `C1` (`10 MiB`, tree `T1`, blobs `B1..B10`) in `P_small`; commit `C2` (`100 MiB`, parent `C1`, reusing `T1`/`B1..B10`) in `P_big`; `P_tiny` stores blob `B1` (`4 MiB`) as a `CDC_RECIPE` while `P_small` stores `B1` as a Git object. Compact (`r = 2` repacks `{P_small, P_tiny}`, leaving `P_big` untouched). Purge `QUARANTINE` after `30d`. | `P_small = 10 MiB`, `P_big = 100 MiB` (untouched) | Walk traverses `P_big`, retains `T1` and `B1..B10` (`0` live objects quarantined); `B1` is emitted **once** in new `.pvk`'s `PACK_OBJECT_INDEX` (Git object preferred since `<= hard_text_ceiling`); fresh clone passes `git fsck`. |
| **T12** | **Geometric bound, `u64` >4 GiB, authenticated range read & single `lock` fetch dedup** | (a) 64 × `1 MiB` pushes (`r = 2`, compact every 4).<br>(b) Synthetic `u64` offsets `> 5 GiB`.<br>(c) Corrupt 1 byte in `COMMIT_PARENTS` on `> 64 MiB` pack suffix read.<br>(d) Fetch 4 `.pvk` + 2 `.pvc` (including one blob stored as both Git object and CDC recipe across two packs) under `git -c fetch.fsckObjects=true fetch`. | Pack count `<= 8`; `lock` lines `<= 1` | (a) Active `.pvk <= 8`. (b) Clean `> 4 GiB` round-trip. (c) Authenticated footer -> section-table -> section chain exits `3`. (d) Exactly `1` `lock` line, `0` `also locked` warnings, `0` leaked `.keep` files, unified OID dedup passes `fsckObjects=true`. |

### 5.4 Performance & Drive-Physics Benchmark Suite (`cargo bench`)

Executed against `FakeDriveBackend` with hardware-independent I/O counters (API call count, bytes uploaded/downloaded, peak RSS) plus real local CPU timing so CI catches regressions deterministically:

| # | Benchmark Workload | Measured Metrics | Hard Pass/Fail Budget |
| :--- | :--- | :--- | :--- |
| **B1** | **Incremental small push on large repo** (50,000 commits, 10,000 files; push 1 commit modifying 10 files / `20 KiB`; repeat with 1 new `4 MiB` binary file) | Remote API calls; local CPU time; bytes uploaded | `<= 6` `list`/`stat` + `<= 2` `put` calls (**O(1)** in repo size); `< 200 ms` local CPU when `LargeBlobs == ∅`; `< 100 ms` diff lookup via `git log --raw --diff-merges=first-parent` when 1 large blob is added (proving no `50k × 10k` tree walk). |
| **B2** | **Large binary CDC efficiency** (10 sequential edits—interior & boundary-crossing—on a seeded `32 MiB` high-entropy binary) | Uploaded `.pvc` bytes per edit; Drive file count per push | `<= 2 * max_chunk_size` (`8 MiB`) per edit, median `< 5 MiB` (`< 16%` of blob size); **1** `.pvc` file upload per push (never 1 API call per chunk). |
| **B3** | **Large text delta compression & memory cap** (10 sequential 1-line edits to a `10 MiB` `package-lock.json` across 10 pushes + compaction; plus packing a `100 MiB` text blob) | Post-compaction stored bytes; peak `git pack-objects` RSS | Post-compaction total for all 10 versions `<= 1.15×` single zlib-compressed blob (`< 4 KiB` marginal delta per version); peak RSS `< 512 MiB` (verifying `--window-memory=256m` prevents multi-GB spikes). |
| **B4** | **Geometric compaction & layered index scaling** (100 sequential `1 MiB` pushes, compacting every 4 pushes with `r = 2`) | Active `.pvk` count; non-cascading `pidx` upload size; cumulative upload amplification | Active `.pvk <= 9` (`ceil(log2(100)) + 2`); non-cascading compaction uploads `< 5%` of total repo index bytes (proving no monolithic `.midx` rewrite); cumulative compaction upload volume `<= 10×` unique data (`O(N log N)` bound). |
| **B5** | **`list` latency & suffix range read** (a: `0–1` uncompacted head on a `500 MiB` repo; b: `3` divergent heads on a `100 MiB` pack in Direct mode) | API calls; bytes downloaded during `list` | (a) `0` `.pvk` downloads, `<= 5` `list` API calls (`< 1.5s` simulated Drive wall time). (b) Downloads only suffix footer + section table + `COMMIT_PARENTS` (`< 256 KiB` transferred instead of `100 MiB`). |
| **B6** | **Incremental `git fetch` on large repo** (fetch 1 new `50 KiB` commit on a `500 MiB` repo with 50,000 commits) | Bytes downloaded; local connectivity-check CPU time; `.keep` count | Downloads only the 1 new `.pvk` (`<= 1.05×` pack size, `0` untouched packs); `git rev-list --objects --quiet <fetched> --not --all` `< 100 ms`; `1` `.keep` file cleaned up by Git. |
