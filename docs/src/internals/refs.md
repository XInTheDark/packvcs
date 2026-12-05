# How ref values are decided

Nothing on the remote says what `main` is right now. Each client computes it from the manifests and ops it can see. The computation is deterministic and never looks at the local git objects, so 2 clients with the same listing always agree.

## 1. Pick the manifest

A manifest counts only if every pack and index layer it lists is present with the right size. One with missing files is set aside with a warning, since its files may simply not have arrived.

Among the usable ones, any manifest that is an ancestor of another is ignored. Normally that leaves one. If compactions ran concurrently it leaves several, and they are merged in memory:

- A file referenced by any of them stays live. Nothing is deleted because one side forgot about it.
- A ref that only one side changed, relative to their common ancestor, takes that side's value.
- A ref changed differently on both sides moves forward if one value contains the others. Otherwise it stays at the ancestor's value, and the new values become conflicts.

If the common ancestor has already been deleted, the manifest with the highest sequence number wins, and differing values from the others become conflicts. The next compaction writes the merged result down.

## 2. Pick the ops

An op is **live** if the manifest doesn't already include it and everything it depends on is there. It is held back as **pending** if a pack, chunk pack, base manifest, or parent op hasn't appeared yet, and so is anything built on it. Ops that a compaction quarantined, because data they need is gone, are excluded along with their descendants.

## 3. Apply them

Ops form a graph through `parent_ops`. Each one is judged against the state produced by the ops it had seen:

- If the ref still has the value the op's author saw (`old_oid`), the update applies.
- If not, but the update is a fast-forward or a create whose new commit is strictly ahead of the current value, it still applies. This is why the result doesn't depend on whether a compaction happened in between.
- Anything else that is stale, such as a force push, a deletion, or a `--force-with-lease` against an old value, is diverted into a conflict. It never moves the ref backwards.

Then, where several ops that didn't see each other update the same ref:

- If they all set the same value, that value wins.
- If they are all fast-forwards and one commit contains the others, the ref moves to it.
- Otherwise the ref keeps the value from before them, and each value is preserved as a conflict ref.

An atomic push that conflicts anywhere is rejected as a whole. Rejecting one can change the outcome for others, so evaluation repeats until nothing new is rejected, adding every newly conflicted atomic op in the same round so that order doesn't matter.

## Conflicts stay until resolved

A conflict ref is named after the op whose value it holds:

```text
refs/packvcs/conflicts/<ref with refs/ removed and / escaped>/<op id>
```

Merges between manifests use `m_<manifest id>` instead. Once a conflict exists, it stays until an op explicitly resolves it, even if later pushes move the ref. Without that rule, someone who pushed after a collision could make both colliding commits disappear.

## Why a push is provisional

Suppose 2 machines both see `main` at `X` and push `A` and `B`:

| What a reader can see | `main` | Conflicts |
| :--- | :--- | :--- |
| Only the push of `A` | `A` | None |
| Both pushes | `X` | `A` and `B` |

The first reader isn't wrong, since the second op just hadn't appeared yet. A compaction fixes the history: it writes down the outcome of the ops it saw, and an op that turns up later is judged against that outcome. With a single designated compactor, a ref value written into a manifest never rolls back, except by a force push or deletion made against that value.

## Watermarks

Listings can lag, so a client could otherwise see an old manifest after a new one. Each machine remembers the newest manifest it has seen and refuses to go behind it: it retries, then fails with a transient error. The compactor applies the same check to manifests it wrote, so it can't fork the history just because Drive was slow to list its own upload.

## Finding superseded history cheaply

Old manifests and folded ops stay listed for their grace period. The `hdag` index layers record how all of them link together, permanently, so a reader can skip files already known to be superseded instead of downloading each one. The same layers let an old file that reappears be recognized as old.
