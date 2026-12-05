# Working on packvcs

People trust this library with their history. Prefer losing performance to
losing data.

## Sources of truth

1. `docs/SPEC.md` is the design.
2. `docs/SPEC_ISSUES.md` records every deliberate departure and the rules chosen
   where the spec was silent. Add an entry when you add a departure.

## Layout

| Path | Contents |
| :--- | :--- |
| `src/format` | Binary containers and sections: `.pvk`, `.pvc`, `.pvx` |
| `src/meta` | Manifests, ops, policy, leases, repository config |
| `src/backend` | Transport trait; mounted directory and `rclone` |
| `src/state` | Pure state transitions: manifest merge, op DAG, ref evaluation |
| `src/repo` | Opening, snapshots, caching, watermarks, uploads |
| `src/push`, `src/fetch` | Client operations |
| `src/compact` | Compaction, quarantine rescue, GC, leases, dedupe |
| `src/verify` | Independent full check of a repository |
| `src/helper` | `git-remote-packvcs` protocol |
| `src/admin`, `src/bin` | CLI behavior and entry points |
| `src/cdc`, `src/pack`, `src/objects`, `src/gitcli` | Chunking, pack writing and reading, `git` subprocesses |
| `src/testing` | Simulator, harness, scenarios, fuzzer (feature `test-sim`) |
| `tests/e2e` | Real `git` against the simulated transport |
| `tests/rclone_live` | Real `rclone`, and optionally real Drive |
| `benches/drive_physics` | Budgets B1–B6 |
| `fuzz` | `cargo-fuzz` parser targets (nightly) |

## Commands

```bash
cargo fmt --check
```

```bash
cargo clippy --all-targets -- -D warnings
```

```bash
cargo test --lib -- --test-threads=5
```

```bash
cargo test --test e2e -- --test-threads=5
```

```bash
cargo test --test rclone_live -- --ignored
```

```bash
cargo bench
```

Do not run two suites at once, and keep test threads at half the cores or fewer:
timing-sensitive tests and `git` subprocesses suffer.

Seeded histories (reproduce a failure with the seed it prints):

```bash
PACKVCS_FUZZ_SEED=1 PACKVCS_FUZZ_HISTORIES=120 cargo test --release --lib seeded_histories -- --nocapture
```

Parser fuzzing, one target at a time (`envelope`, `tamper`, `sections`,
`git_entries`, `metadata`):

```bash
cargo +nightly fuzz run envelope -- -max_total_time=300
```

Live Drive tests create, fill and purge directories whose names start with the one
given, which must begin with `packvcs-ci-`; its parent must exist. Only run them
against a location the owner has approved.

```bash
PACKVCS_TEST_GDRIVE_REMOTE=<remote>:<path>/packvcs-ci-<unique> cargo test --test rclone_live -- --ignored
```

## Rules that keep data safe

- Remote files are write-once. Never modify one in place.
- `init` creates every repository directory (`ALL_DIRS`). Drive can create a
  folder twice when concurrent first uploads make it.
- Data is uploaded and confirmed before the op or manifest that refers to it.
- Nothing is deleted that is in the live set of the manifest just written, or
  referenced by a live op. Deletion takes two passes separated by a grace period.
- Never hold the `rclone` configuration lock while waiting for another process
  that takes it.
- Time comes from `Env::clock` and random bytes from `Env::random`; never use the
  system's directly. This is what makes a fuzzer seed replay exactly.
- Never trust a listing to be complete or current.
- Anything read from the remote is hostile input: verify hashes, bound lengths and
  allocations, and return an integrity error instead of panicking.
- A change to an on-disk format needs a new version or feature flag and a path for
  existing repositories.

## Testing

- Every bug fix gets a regression test that fails without it.
- Fault scenarios live in `src/testing/scenarios` and run twice: in process, and
  through real `git` (`tests/e2e`). Check results with `assert_healthy`
  (fresh-clone oracle plus raw-storage invariants), not just exit codes.
- Use the virtual clock. A test that sleeps is wrong.
