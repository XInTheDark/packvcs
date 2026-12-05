# Resolving conflicts

A conflict happens when 2 pushes change the same ref and neither saw the other. This needs them to be close together: if one push has already arrived, git rejects the second one in the ordinary way, and you fetch and merge before pushing again. Pushes through a [mounted directory](storage.md#mounted-and-synced-directories) that upload late can collide even when they were made far apart.

When it happens, the branch keeps its previous value and each new value gets a ref of its own:

```text
refs/packvcs/conflicts/heads%2Fmain/<push id>
```

`heads%2Fmain` is `refs/heads/main` with the `/` escaped. If one of the 2 new commits already contains the other, there's no conflict, and the branch moves to the newer one.

## See what's in conflict

```bash
packvcs conflicts list origin
```

Each line shows the commit, the ref it was meant for, and the conflict ref holding it. `packvcs status origin` shows the same list.

## Merge them

Fetch, so the conflict refs exist locally:

```bash
git fetch origin
```

Merge each conflict ref into the branch:

```bash
git merge refs/packvcs/conflicts/heads%2Fmain/<push id>
```

Then push the branch and delete the conflict refs in the same push:

```bash
git push origin main :refs/packvcs/conflicts/heads%2Fmain/<first id> :refs/packvcs/conflicts/heads%2Fmain/<second id>
```

Rebasing or cherry-picking instead of merging is fine too. What counts is the single push that updates the branch and deletes the conflicts.

packvcs makes that push atomic on its own, so if the branch update is rejected, the conflict refs stay where they are. It also refuses to delete a conflict ref unless the same push updates the ref it belongs to, so that a stray `git push :ref` can't lose someone's work. Conflict refs can't be created or moved by hand.

## Throw one away

If you don't want a conflicting value at all:

```bash
packvcs conflicts drop origin refs/packvcs/conflicts/heads%2Fmain/<push id>
```

`git push -o allow-conflict-delete origin :<conflict ref>` does the same. Either way the commits remain [recoverable](recovery.md) for the retention period after the next compaction, 30 days by default.

## Missing conflict refs

If `git fetch` doesn't bring conflict refs down, the remote was probably added with plain `git`. Running `setup-remote` again with the same name adds the refspec:

```bash
packvcs setup-remote origin rclone://gdrive:repos/project
```
