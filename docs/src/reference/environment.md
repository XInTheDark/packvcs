# Environment variables

| Variable | Effect | Default |
| :--- | :--- | :--- |
| `PACKVCS_CONFIG_DIR` | Where the installation id lives | See below |
| `PACKVCS_STATE_DIR` | Where rollback protection and the `rclone` lock live | See below |
| `PACKVCS_CACHE_DIR` | Where downloaded files are cached | See below |
| `PACKVCS_CACHE_MAX_BYTES` | Cache size limit, in bytes | 4 GiB (`4294967296`) |
| `PACKVCS_GIT` | The `git` to run | `git` from `PATH` |
| `PACKVCS_RCLONE` | The `rclone` to run | `rclone` from `PATH` |
| `PACKVCS_AUTO_COMPACT` | Set to `foreground` to wait for automatic compaction during `git push` instead of running it in the background | `background` |
| `PACKVCS_VFS_RC_URL` | The remote control of the `rclone mount` holding a directory repository, as `http://[user:pass@]host:port` or `unix:///path` | Unset |
| `RCLONE_RC_USER`, `RCLONE_RC_PASS` | Credentials for `rclone-rc://` addresses and for `PACKVCS_VFS_RC_URL` | Unset |

Your usual `rclone` variables, such as `RCLONE_CONFIG`, apply to the `rclone` processes packvcs starts. It turns `RCLONE_METADATA` off for them, because uploads with metadata would break the clock check.

## Local directories

| Directory | Linux | macOS | What's in it |
| :--- | :--- | :--- | :--- |
| Config | `~/.config/packvcs` | `~/.config/packvcs` | `client_id`, this installation's id |
| State | `~/.local/state/packvcs` | `~/Library/Application Support/packvcs` | What this machine has seen of each repository, and a lock |
| Cache | `~/.cache/packvcs` | `~/Library/Caches/packvcs` | Copies of remote files |

Each one is chosen from the `PACKVCS_*_DIR` variable first, then from `XDG_CONFIG_HOME`, `XDG_STATE_HOME`, or `XDG_CACHE_HOME`, then from the default above. Relative paths are ignored.

The cache is safe to delete at any time. Keep the state directory: without it a machine can't tell that a repository has been rolled back or that a listing is behind. A new `client_id` is a new installation, so if you delete the config directory on your compacting machine, you need to [take over](../guide/maintenance.md#if-the-old-machine-is-gone) from the old id.
