# Command line

```text
packvcs <command> [options]
```

Wherever a command takes `<repository>`, you can give the name of a `packvcs::` remote of the git repository you're in, or a [repository address](addresses.md). A remote name wins if both would match. `init`, `clone`, and `setup-remote` are the exceptions and take an address only, so `packvcs init origin` would create a repository in a folder called `origin`.

Durations are written as `90s`, `15m`, `72h`, or `14d`, and sizes as `256K`, `4M`, or `1G` (powers of 1024). A plain number means seconds or bytes.

`packvcs <command> --help` prints the options, and `packvcs --version` the version.

## packvcs init

```text
packvcs init <repository> [options]
```

Creates a repository. Running it again on an existing one changes nothing, and running it on a half-created one finishes it. It fails if a repository with a different object format is already there.

| Option | Default | Meaning |
| :--- | :--- | :--- |
| `--object-format sha1\|sha256` | `sha1` | Git's hash algorithm |
| `--initial-branch <name>` | `main` | The branch `HEAD` points at |
| `--designated-compactors <id,...>` | `*` | Who may compact. `*` allows any installation with direct access |
| `--mixed-clients` | off | Mounted directories will push too, so use 14-day grace periods. Assumed when the address is a directory |
| `--grace <duration>` | `72h`, or `14d` for mixed clients | Sets all 4 grace periods |
| `--cdc-min-blob <size>` | `2M` | Files smaller than this are never chunked |
| `--cdc-min-chunk <size>` | `256K` | Smallest chunk |
| `--cdc-avg-chunk <size>` | `1M` | Average chunk |
| `--cdc-max-chunk <size>` | `4M` | Largest chunk |
| `--cdc-normalization <1-3>` | `2` | FastCDC normalization level |
| `--cdc-text-ceiling <size>` | `128M` | Files larger than this are always chunked |
| `--force-unsafe-grace` | off | Allows grace periods under 1 hour. For tests only |

The `--cdc-*` values can't be changed after the repository is created.

## packvcs clone

```text
packvcs clone <repository> [directory] [-- <git options>]
```

Runs `git clone`, adds the refspec for [conflict refs](../guide/conflicts.md), and fetches them. Without a directory it uses the last part of the address, minus any `.git`.

Anything after `--` is passed to `git clone`:

```bash
packvcs clone rclone://gdrive:repos/project -- --depth 1
```

`--depth`, `--shallow-since`, and `--shallow-exclude` apply to the fetch of conflict refs too, so it doesn't bring back the history you left out.

## packvcs setup-remote

```text
packvcs setup-remote <name> <repository>
```

Run inside a git repository. Adds the remote, or changes the URL of an existing one, and adds the conflict refspec. Relative directory paths are made absolute.

## packvcs status

```text
packvcs status <repository>
```

Prints refs, conflicts, waiting pushes, file sizes, compactors, and any active compaction lease. [Everyday git](../guide/everyday-git.md#checking-on-a-repository) explains the lines.

## packvcs compact

```text
packvcs compact <repository> [--full] [--takeover] [--force]
```

[Compacts](../guide/maintenance.md#compaction) the repository. Needs `rclone://` or `rclone-rc://`, or a folder that [git's settings send to one](../guide/storage.md#an-rclone-mount).

| Option | Meaning |
| :--- | :--- |
| `--full` | Rewrite every pack |
| `--takeover` | Act on a policy change naming this installation that the previous compactor never recorded. Refused while that compactor holds a lease |
| `--force` | Compact without being a designated compactor. Other leases are still respected |

## packvcs gc

```text
packvcs gc <repository> [--takeover] [--force]
```

Deletes expired files without repacking. The options and requirements are the same as for `compact`.

## packvcs dedupe

```text
packvcs dedupe <repository>
```

Merges doubled folders and removes duplicate files, which Google Drive allows. Needs an `rclone://` address, or a folder that git's settings send to one. It exits with code 6 if other packvcs sessions on this machine stay busy.

## packvcs set-head

```text
packvcs set-head <repository> <branch>
```

Changes the branch `HEAD` points at. The branch must exist, unless the repository has no refs yet.

## packvcs policy

```text
packvcs policy show <repository>
packvcs policy set <repository> [options]
```

`show` prints the [policy](configuration.md#policy) as JSON. `set` changes it and publishes the change like a push.

| Option | Meaning |
| :--- | :--- |
| `--designated-compactors <id,...>` | Who may compact |
| `--grace <duration>` | Sets all 4 grace periods |
| `--orphan-grace <duration>` | Wait before deleting files nothing refers to |
| `--tombstone-grace <duration>` | Wait before deleting replaced packs and indexes |
| `--manifest-grace <duration>` | Wait before deleting old manifests |
| `--op-grace <duration>` | Wait before deleting compacted pushes |
| `--fuse-grace` | Raise every grace period to at least 14 days |
| `--dead-data <duration>` | How long deleted history stays recoverable |
| `--auto-compact-threshold <count>` | Compact after a push once this many pushes are waiting. `0` disables it |
| `--lease-ttl <duration>` | How long a compaction lease lasts without renewal |
| `--force-unsafe-grace` | Allows grace periods under 1 hour. For tests only |

A specific grace option overrides `--grace`. No grace period may be shorter than the orphan grace.

## packvcs conflicts

```text
packvcs conflicts list <repository>
packvcs conflicts drop <repository> <ref>...
```

Lists [conflict refs](../guide/conflicts.md), or discards the ones you name.

## packvcs restore

```text
packvcs restore <repository>
packvcs restore <repository> <commit> <ref>
```

Without a commit, lists the tips of history that only quarantine still holds. With one, creates `<ref>` pointing at it. The ref must be written in full, such as `refs/heads/recovered`, and must not exist.

## packvcs verify

```text
packvcs verify <repository>
```

Downloads everything the repository depends on and checks hashes, formats, and that no object is missing. Exits with code 3 if it finds problems.

## packvcs doctor

```text
packvcs doctor <repository> [--reset-watermarks]
```

Prints this installation's id and local directories, the version of `git` (and of `rclone` for `rclone://` addresses), and the transport, then checks the repository can be read. `--reset-watermarks` forgets the states this machine has seen, [after a deliberate rollback](../guide/recovery.md#rolled-back-repositories).

## packvcs client-id

```text
packvcs client-id
```

Prints this installation's id, which is how [compactors](../guide/maintenance.md#who-may-compact) are named.

## git-remote-packvcs

Git runs this for any remote whose URL starts with `packvcs::`. You don't call it yourself.

## Exit codes

| Code | Meaning |
| :--- | :--- |
| `0` | Success |
| `1` | I/O failure, or the remote hasn't caught up yet. Retry |
| `2` | Usage or configuration error, including an operation the transport doesn't allow |
| `3` | Integrity failure, clock jump, or a duplicate that can't be repaired |
| `4` | A push or ref change was rejected |
| `5` | The transport is unavailable or refused access |
| `6` | Compaction, `gc`, or `dedupe` skipped: not allowed, or something else is working on it |

Errors from `git push` and `git fetch` come through git, which uses its own exit codes.
