# Everyday git

Once a remote is set up, you work with it through git. This page covers where packvcs behaves differently from a server such as GitHub.

## Pushing

A successful push isn't final yet. Google Drive has no way to say "write this only if nothing changed", so packvcs records each push as a new file and settles it later, when it [compacts](maintenance.md).

Most of the time this makes no difference. The case where it matters is 2 machines pushing the same branch at the same moment. Both pushes report success, the branch keeps the value it had before, and both new commits are kept as [conflict refs](conflicts.md) for you to merge. Nothing is thrown away.

The usual checks still apply to a push made after someone else's has arrived:

- A push that isn't a fast-forward is rejected, and git tells you to fetch first.
- `--force`, `--force-with-lease`, `--atomic`, `--dry-run`, `--delete`, `--mirror`, and `--prune` work. See [Git support](../reference/git-support.md) for the details.

Each push uploads everything the repository doesn't hold in compacted form, so pushes grow slowly until the next compaction.

## Fetching

`git fetch` and `git pull` work normally. If you set the remote up with `packvcs setup-remote` or `packvcs clone`, a fetch also brings down conflict refs. To drop the local copies of conflicts someone has since resolved, use:

```bash
git fetch --prune
```

Because a collision leaves a branch at its older value, a fetch can occasionally report a "forced update" even though nobody forced anything. Your commit is then in a conflict ref.

## Branches, tags, and HEAD

Branches and tags work as usual. `HEAD`, the branch a fresh clone checks out, is set when you create the repository:

```bash
packvcs init rclone://gdrive:repos/project --initial-branch trunk
```

You can change it later to any branch the remote has:

```bash
packvcs set-head origin trunk
```

Cloning a repository that has no commits yet leaves `HEAD` on your own `init.defaultBranch`, since git's helper protocol can't name a branch that doesn't exist.

## Checking on a repository

```bash
packvcs status origin
```

```text
repository: 41c39b5c-b5ce-41cc-bc48-d2dc80a865d6 (sha1)
transport: direct (uploads confirmed)
HEAD: refs/heads/main
refs: 1, conflicts: 0
manifest: 0
pushes: 4 to compact, 0 arriving, 0 quarantined
packs: 0 files, 0.0 MiB
chunk packs: 0 files, 0.0 MiB
quarantine: 0 files, 0.0 MiB
files awaiting deletion: 0
compactors: laptop-747a1331b11c
this installation: laptop-747a1331b11c (may compact)
```

| Line | What it tells you |
| :--- | :--- |
| `manifest` | How many times the repository has been compacted or cleaned up. `forked` means 2 of those happened at once, and the next compaction will join them |
| `pushes: ... to compact` | Pushes that are visible but not yet final |
| `arriving` | Pushes whose files haven't all reached the remote |
| `quarantined` | Pushes set aside because data they need is gone |
| `quarantine` | Deleted history that can [still be recovered](recovery.md) |
| `files awaiting deletion` | Old files waiting out their grace period |

## Speed

On Google Drive the time goes into API latency more than into moving data. With a small repository on a home connection, expect roughly 12 s for a push, 4 s for a fetch, and 25 s for a compaction.
