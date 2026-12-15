# Troubleshooting

Start with `doctor`, which checks the tools, the transport, and whether the repository can be read:

```bash
packvcs doctor origin
```

Every failure also has an [exit code](../reference/cli.md#exit-codes) that tells you what kind it was.

## Setting up

**`git: 'remote-packvcs' is not a git command`**
Git can't find the helper. Put `git-remote-packvcs` in a directory on your `PATH`. It is installed next to `packvcs`.

**`no packvcs repository here; create one with packvcs init`**
The address doesn't point at a repository. Check the path, or create one.

**`didn't find section in config file`**
`rclone` has no remote with that name. `rclone listremotes` shows the ones it has.

**`<name> is not a packvcs remote`**
You gave a command the name of a git remote whose URL doesn't start with `packvcs::`.

## Pushing and fetching

**`! [rejected] main -> main (fetch first)` or `(non-fast-forward)`**
The usual git rejection. Fetch, merge or rebase, and push again.

**`FUSE push blocked: remote orphan_grace_seconds < 7d`**
You are pushing through a mounted directory to a repository with short grace periods. See [Mounted and synced directories](storage.md#mounted-and-synced-directories).

**`unsupported filter ...; packvcs supports blob:none, blob:limit=<size> and tree:0`**
Use one of those filters, or none. If you ran `git fetch --filter` in an existing repository, git has already saved the filter in your config. The error prints the `git config --unset` commands that remove it.

**`shallow update not allowed: the remote lacks history this clone cut off`**
You are pushing from a shallow clone to a repository that doesn't have the history below the cut, such as a new one. Run `git fetch --unshallow` against the repository you cloned from, then push again.

**`no commits are recent enough or outside what was excluded`**
`--shallow-since` or `--shallow-exclude` left nothing to fetch. Use an earlier date, or exclude something older.

**A push succeeded, but the branch didn't move**
Someone pushed the same ref at the same moment. Your commit is in a [conflict ref](conflicts.md).

## Warnings

**`... pushes are waiting to be compacted, which slows every operation; ...`**
Nothing is wrong yet, but no machine that may compact has done so for a while. The rest of the warning says what to run, either on one of the compactors or to hand the job to this machine. See [Who may compact](maintenance.md#who-may-compact).

**`manifest ... is waiting for files that have not arrived`** or **`push ... is waiting for files that have not arrived`**
Some files aren't visible on the remote yet. This is normal while a mounted client is still uploading, or while Drive's listing catches up. packvcs ignores that item and carries on, and it appears once the files do.

**`this remote reports no file hashes`**
The backend can't report hashes, so each upload is downloaded again to check it. Pushes work, just more slowly.

**`the previous background compaction failed: ...`**
An earlier push started compaction in the background and it failed. Your push itself succeeded. Fix the underlying cause and run `packvcs compact` to clear the warning.

**`skipping Drive dedupe: another local packvcs session is active`**
Another packvcs process on this machine was busy. Run `packvcs dedupe` once it is done.

## Maintenance

**`... is not a designated compactor`**
Only the machines named in the policy may compact. See [Who may compact](maintenance.md#who-may-compact).

**`compact needs direct rclone access`**
`compact` and `gc` don't run on a mounted directory. Use the repository's `rclone://` address, or, for an `rclone mount`, [tell git which remote is behind it](storage.md#an-rclone-mount) and keep using the path.

**`holds more than one folder named ...`**
Google Drive ended up with a doubled folder. Run `packvcs dedupe` with an `rclone://` address.

**`the clock reads ... seconds before the current manifest was written`** or **`the clock differs from the remote's by ... seconds`**
Compaction stops when this machine's clock is more than 5 minutes out, because deletion depends on it. Fix the clock (check that NTP is running) and try again.

## Remote state looks old or missing

**`transient: ... seen earlier is missing or incomplete in the listing`**
This machine has seen a newer state of the repository than the remote now shows. Usually the listing is lagging, so try again in a little while. With an `rclone mount`, this happens after something on the same machine reaches the repository over `rclone`, such as a compaction, and the mount hasn't caught up. [Telling git which remote is behind the mount](storage.md#an-rclone-mount) avoids it. If the repository really was rolled back on purpose, run:

```bash
packvcs doctor origin --reset-watermarks
```

**Exit code 3, `integrity: ...`**
A file doesn't match its name or hash, or something else can't be trusted. Run `packvcs verify` to see every problem. Don't delete files from the repository folder by hand.
