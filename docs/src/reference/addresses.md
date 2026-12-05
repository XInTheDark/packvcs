# Repository addresses

| Address | Transport |
| :--- | :--- |
| `rclone://<remote>:<path>` | A private `rclone rcd` that packvcs starts for each session |
| `rclone-rc://<host:port>/<remote>:<path>` | An `rclone rcd` you already run |
| `rclone-rc://%2Fpath%2Fto.sock/<remote>:<path>` | The same over a Unix socket, with the socket path percent-encoded |
| `/path/to/repo` or `file:///path/to/repo` | A [directory](../guide/storage.md#mounted-and-synced-directories). Percent escapes work in the `file://` form |

Git remote URLs are the same addresses with `packvcs::` in front:

```bash
git clone packvcs::rclone://gdrive:repos/project
```

The `packvcs` command accepts addresses with or without the prefix. Most commands also accept the name of a `packvcs::` remote, but `init`, `clone`, and `setup-remote` need an address. `setup-remote` and `clone` turn a relative directory into an absolute path, so the remote keeps working from any directory.

`<remote>:<path>` is whatever `rclone` accepts, including on-the-fly remotes such as `:local:/path/to/repo`.

## Using your own rclone daemon

Starting `rclone` takes a moment. If you run many commands, you can keep one daemon running and point packvcs at it. It needs `--rc-serve`, and must not run with `--metadata` (`-M`):

```bash
RCLONE_RC_USER=me RCLONE_RC_PASS=secret rclone rcd --rc-serve --rc-addr 127.0.0.1:5572
```

packvcs reads the same 2 variables to log in:

```bash
RCLONE_RC_USER=me RCLONE_RC_PASS=secret packvcs status rclone-rc://127.0.0.1:5572/gdrive:repos/project
```

`dedupe` isn't available through `rclone-rc://`, because the daemon may use a different configuration from your local `rclone`. `compact` and `gc` work, but skip the dedupe step.
