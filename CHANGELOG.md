# Changelog

## 0.3.0 - 2026-12-15

Existing repositories need no changes: the on-disk format is the same.

### Changed

- Routine compaction on fast-forward and branch-creation pushes runs incrementally without walking untouched history or downloading untouched packs. Deletions, force pushes, conflict resolutions, manifest forks, and `--full` still run a full reachability walk.
- Automatic compaction after `git push` runs in a detached background process so `git push` returns immediately. Set `PACKVCS_AUTO_COMPACT=foreground` to wait for it instead.
- `packvcs init` defaults `designated_compactors` to `["*"]` so any machine with direct `rclone` access can compact without pushes piling up. Pass `--designated-compactors <id>` if you want single-compactor finality.

## 0.2.0 - 2026-12-11

Existing repositories need no changes: the on-disk format is the same.

### Added

- Shallow clones: `--depth`, `--shallow-since`, `--shallow-exclude`, and `git fetch --deepen` or `--unshallow` afterwards.
- Partial clones with `--filter=blob:none`, `blob:limit=<size>`, `tree:0`, or a combination of them.
- `packvcs clone` passes options after `--` to `git clone`, for example `-- --depth 1`.
- Progress for large uploads and downloads.
- A warning that says what to run when pushes pile up and nothing compacts them.
- `--help` describes every command and argument.
- A folder in an `rclone mount` can be compacted. Tell git once which remote is behind it, with `url.<base>.insteadOf`, and `packvcs compact`, `gc` and `dedupe` take the folder's path and work over `rclone`.

### Fixed

- A push no longer sends everything since the last compaction again. Four 1 MiB commits pushed one at a time used to upload 10 MiB in total, and now upload 4 MiB.
- A fetch no longer installs objects the clone already has, which happened after a compaction had merged packs.
- A first push of a branch other than the one `HEAD` names no longer leaves clones with nothing checked out. `HEAD` moves to a pushed branch, except with `--atomic`.

### Changed

- Through `rclone`, up to 4 files are transferred at once.
- A fetch that needs only part of a file over 64 MiB can read just that part. New packs keep commits and trees ahead of file contents, so history can be read without them.
- Every `packvcs` command applies git's `url.<base>.insteadOf` settings to a directory address, as git already did for pushes and fetches.

## 0.1.0 - 2026-12-05

First release.
