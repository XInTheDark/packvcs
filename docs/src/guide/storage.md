# Setting up storage

packvcs can reach a repository in 2 ways, and the choice affects what it can safely do.

| | Through `rclone` (recommended) | Through a directory |
| :--- | :--- | :--- |
| Address | `rclone://<remote>:<path>` | A path, or `file:///path` |
| Examples | Google Drive, other `rclone` backends | `rclone mount`, Dropbox, Syncthing, SMB, a local disk |
| Uploads confirmed | Yes | No |
| `clone`, `fetch`, `push`, `status`, `verify`, `restore` | Yes | Yes |
| `compact`, `gc`, `dedupe` | Yes | No |

Use `rclone://` where you can. After each upload packvcs asks the remote for the file's size and hash, and only then publishes anything that refers to it. A mounted directory accepts a write long before it reaches the cloud, so packvcs can't know whether it ever will.

## Google Drive

1. [Install `rclone`](https://rclone.org/install/).
2. Run `rclone config`, choose a new remote, name it `gdrive`, and pick Google Drive as its type. Follow [rclone's instructions for Drive](https://rclone.org/drive/).
3. While you're there, [make your own client ID](https://rclone.org/drive/#making-your-own-client-id). rclone's shared one is being retired.
4. Check that it works:

```bash
rclone lsd gdrive:
```

Then create a repository in any folder of that remote:

```bash
packvcs init rclone://gdrive:repos/project
```

Each repository needs its own folder.

## Other rclone remotes

Anything `rclone` can list, upload to, and delete from should work, but Google Drive is the backend that gets real testing against a live service. Treat the others as less proven.

Some backends, such as `crypt`, can't report file hashes. packvcs then downloads every file it uploads to check it, which makes pushes slower and uses twice the bandwidth.

packvcs doesn't encrypt anything itself. If you don't want your provider to be able to read the repository, put it on an [`rclone crypt`](https://rclone.org/crypt/) remote.

## A local disk or network drive

You can point packvcs straight at a directory, but then it counts as a mounted directory, and nothing can compact it through that path. If nothing compacts a repository, every operation has to read each push ever made, so it gets slower and slower. For a disk this machine can reach, go through `rclone`'s local backend instead, which can compact:

```bash
packvcs init rclone://:local:/Volumes/backup/project
```

## Mounted and synced directories

A directory address works with `rclone mount --vfs-cache-mode full`, Dropbox, Syncthing, SMB shares, and similar:

```bash
packvcs clone ~/Dropbox/repos/project
```

Because the sync tool may upload files late and in any order, a repository that mounted clients push to needs long grace periods before anything is deleted: at least 7 days, and the setting below uses 14. Choose it when you create the repository:

```bash
packvcs init rclone://gdrive:repos/project --mixed-clients
```

For a repository that already exists:

```bash
packvcs policy set <repository> --fuse-grace
```

Without this, a push through a directory is rejected with `FUSE push blocked: remote orphan_grace_seconds < 7d`. Repositories created with a directory address get the long grace periods automatically.

Someone still has to compact such a repository, so keep at least one machine that reaches it with `rclone://`.

If the directory is an `rclone mount`, start the mount with its remote control enabled and set [`PACKVCS_VFS_RC_URL`](../reference/environment.md) to that address. packvcs then refreshes the mount's directory listing before reading it, so you don't see stale state for as long as `--dir-cache-time`.

Google Drive allows 2 folders with the same name, and a mounted directory shows only one of them. If a repository ever ends up like that, run `packvcs dedupe` through an `rclone://` address.
