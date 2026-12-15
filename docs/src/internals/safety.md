# Safety and testing

When performance and keeping data conflict, packvcs gives up the performance.

## Rules the code follows

- Remote files are written once and never modified.
- Data is uploaded and confirmed before the op or manifest that refers to it.
- Nothing referenced by the manifest just written, or by a live op, is deleted. Deletion takes 2 passes separated by a grace period.
- A listing is never assumed to be complete or current.
- Everything read from the remote is treated as hostile. Hashes are verified, lengths and allocations are bounded, and bad data produces an integrity error instead of a crash.
- A change to an on-disk format needs a new version or feature flag, and a way forward for existing repositories.

## What a successful push promises

| | `rclone`, several compactors (default) | `rclone`, one compactor | Pushing from a mount |
| :--- | :--- | :--- | :--- |
| Data is on the remote before the op | Yes | Yes | No, it is queued locally |
| A push that reports `ok` is final | Not until compacted | Not until compacted | Not until uploaded and compacted |
| Compacted ref values never roll back | No, but nothing is lost | Yes | Yes (with one compactor) |
| A crash or wiped mount cache can corrupt refs | No | No | No |

If a mount's cache is lost before it uploads, that push is lost too: its op stays pending and is eventually swept.

## How it is tested

Time and randomness come from injected sources, so a whole run replays exactly from a seed, and grace periods of weeks pass in milliseconds.

- **A simulated Drive** reproduces duplicate names, listing lag, truncated uploads, and injected errors. A simulated mount adds stale directory caches, uploads that arrive out of order, and wiped caches.
- **End-to-end tests** run the real `git` binary and the real helper against that simulation.
- **Fault scenarios** run both in process and through `git`.
- **A seeded fuzzer** plays random histories across several clients and compactors, checking after every step that no committed work has been lost.
- **Parser fuzzing** with `cargo-fuzz` throws damaged files at every decoder.
- **`rclone` tests** run against `rclone`'s local backend, and optionally against real Google Drive.

Tests don't settle for a zero exit code. They clone the repository from scratch with object checking on, run `git fsck`, compare every file, and separately inspect the raw storage: hashes, closure, and that nothing live sits only in quarantine.

See [Building and testing](../contributing/development.md) to run them.
