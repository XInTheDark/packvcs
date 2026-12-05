# packvcs

Git repositories stored on Google Drive, any other `rclone` remote, or a mounted
directory, with no server. `git-remote-packvcs` lets ordinary `git push` and
`git fetch` use them; the `packvcs` command creates and maintains them.

The design is in [docs/SPEC.md](docs/SPEC.md). Where the implementation departs
from it, and why, is in [docs/SPEC_ISSUES.md](docs/SPEC_ISSUES.md).

## Requirements

- macOS or Linux.
- Git 2.40 or later (developed and tested with 2.54).
- `rclone` for `rclone://` remotes (developed and tested with 1.75; older
  releases are untested).
- Rust 1.95 or later to build (developed with 1.96).

## Install

```bash
cargo install --path .
```

This installs `packvcs` and `git-remote-packvcs`. Both must be on `PATH`.

## Quick start

Create a repository on a remote that `rclone` already knows, then use it from an
existing git repository:

```bash
packvcs init rclone://gdrive:repos/project
```

```bash
packvcs setup-remote origin rclone://gdrive:repos/project
```

```bash
git push -u origin main
```

On another machine:

```bash
packvcs clone rclone://gdrive:repos/project
```

`setup-remote` and `clone` also add the refspec that fetches conflict refs. Plain
`git clone packvcs::rclone://gdrive:repos/project` works without it.

## Addresses

| Address | Transport |
| :--- | :--- |
| `rclone://<remote>:<path>` | A private `rclone rcd` started for each session |
| `rclone-rc://<host:port>/<remote>:<path>` | An `rcd` you already run |
| `rclone-rc://%2Fpath%2Fto.sock/<remote>:<path>` | The same over a Unix socket |
| `file:///path` or a directory path | A mounted or synced directory |

Git remote URLs are these with `packvcs::` in front. Commands that take a
repository also accept the name of a `packvcs::` remote.

## Direct and mounted access

Use `rclone://` where you can. It confirms each upload (size and hash, or by
reading the file back on remotes without hashes) before publishing anything that
refers to it.

A mounted directory (`rclone mount --vfs-cache-mode full`, Dropbox, Syncthing,
SMB) cannot confirm uploads. It supports `clone`, `fetch`, `push`, `status`,
`verify` and `restore`; `compact`, `gc` and `dedupe` are refused. Repositories
that mounted clients push to need long grace periods (at least 7 days; this sets
14):

```bash
packvcs init rclone://gdrive:repos/project --mixed-clients
```

For an existing repository use `packvcs policy set <repository> --fuse-grace`.
On an `rclone mount`, set `PACKVCS_VFS_RC_URL` to its remote-control address so
directory listings are refreshed before they are read.

## What `git push` guarantees

Google Drive has no compare-and-swap, so a push is recorded as a new file and
takes final effect when it is **compacted**. Until then it is provisional: if
another client pushed the same ref at the same time, the ref keeps its previous
value and both new values appear as conflict refs.

```text
refs/packvcs/conflicts/heads%2Fmain/<push id>
```

Nothing is discarded. To resolve a conflict, merge it and delete it in one push:

```bash
git merge refs/packvcs/conflicts/heads%2Fmain/<push id>
```

```bash
git push origin main :refs/packvcs/conflicts/heads%2Fmain/<push id>
```

`packvcs conflicts drop` discards one without merging.

## Speed on Google Drive

Time is dominated by Drive's API latency, not by data size. With a small
repository on a home connection, expect roughly 12 s for a push, 4 s for a fetch,
and 25 s for a compaction.

## Maintenance

`compact` folds pushes into a new manifest, repacks, and deletes data whose grace
period has ended. By default only the installation that ran `init` may do it.
That single compactor is what makes ref values final.

```bash
packvcs compact origin
```

- A direct push from the compactor compacts automatically once enough pushes are
  pending (`--auto-compact-threshold`; `0` disables).
- `gc` deletes expired files without repacking.
- `dedupe` merges the folders and removes the duplicate files that Google Drive
  permits under one name. `compact` and `gc` do this first.
- `policy set <repository> --designated-compactors <id,...>` moves or shares the
  role (`packvcs client-id` prints an installation's id). `*` allows anyone, at
  the cost of final ref values while two compactors overlap.
- If the designated compactor is gone, `compact --takeover` acts on a policy
  change naming this installation.

Data that becomes unreachable (deleted branches, force pushes) is kept in
quarantine for 30 days. `packvcs restore <repository>` lists what can still be
recovered and recreates a ref for it.

Deleted files go to Google Drive's trash, so quota is not reclaimed until the
trash is emptied. If you would rather delete permanently, set
`use_trash = false` for the remote in your `rclone` configuration; you then lose
that second safety net.

## Checking a repository

```bash
packvcs status origin
```

```bash
packvcs verify origin
```

```bash
packvcs doctor origin
```

`verify` downloads and checks everything the repository depends on. `doctor`
checks the tools and the transport. If a repository was deliberately rolled back
(for example restored from a backup), clients refuse the older state until you
run `packvcs doctor <repository> --reset-watermarks` on each.

| Exit code | Meaning |
| :--- | :--- |
| 0 | Success |
| 1 | I/O failure, or the remote has not caught up yet; retry |
| 2 | Usage or configuration error |
| 3 | Integrity failure, clock jump, or unrepairable duplicate |
| 4 | A push or ref change was rejected |
| 5 | The transport is unavailable or refused access |
| 6 | Compaction skipped: not the compactor, or another one holds the lease |

## Large files

Binary files of 2 MiB or more are split into content-defined chunks, so an edit
uploads only the chunks it touched. Text files stay in ordinary git packs, where
delta compression works better. `.gitattributes` overrides the choice:

```text
*.bin    packvcs-chunk
*.sql    packvcs-chunk=false
```

`binary` and `-delta` also select chunking; `text` or `delta` keeps a file in git
packs (`text=auto` decides nothing). Files over 128 MiB are always chunked.
Chunking parameters are fixed at `init`.

## Limitations

- Google Drive allows two files or folders with one name. Direct clients refuse
  a repository with a doubled folder until `packvcs dedupe` merges it. A mounted
  directory shows only one of them and cannot repair either: run `packvcs dedupe`
  through an `rclone://` address.
- `init` creates the repository's folders, but not safely against itself. Do not
  run it at the same moment for one new address, or for several repositories
  under a folder that does not exist yet; Drive can create that folder twice.
  `rclone dedupe --dedupe-mode skip <remote>:<parent>` merges them.
- No shallow or partial clones. `--depth` and `--filter` are refused. If you ran
  `git fetch --filter` in an existing repository, the error shows the
  `git config --unset` commands that undo what git recorded.
- Signed pushes are not supported.
- A new chunked file version is deduplicated only against compacted data, so
  several uncompacted pushes each upload the large-file changes made since the
  last compaction.
- Cloning an empty repository leaves `HEAD` on your own `init.defaultBranch`;
  git's helper protocol cannot name a branch that does not exist yet.
- Clients need roughly correct clocks. Compaction stops if the local clock
  disagrees with Drive's by more than five minutes.
- The format is version 1 and has no migration history yet.

## Environment variables

| Variable | Effect |
| :--- | :--- |
| `PACKVCS_CONFIG_DIR` | Where the installation id lives |
| `PACKVCS_STATE_DIR` | Rollback protection and the `rclone` configuration lock; keep it |
| `PACKVCS_CACHE_DIR` | Downloaded remote files; safe to delete |
| `PACKVCS_CACHE_MAX_BYTES` | Cache size limit in bytes (default 4 GiB) |
| `PACKVCS_GIT`, `PACKVCS_RCLONE` | Which `git` and `rclone` to run |
| `PACKVCS_VFS_RC_URL` | Remote control of the mount holding a directory remote |

Each directory defaults to the matching XDG location, or the usual macOS one.

## Development

See [AGENTS.md](AGENTS.md).

## License

[MIT](LICENSE).
