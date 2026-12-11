# Working on packvcs

People trust this library with their history. Prefer losing performance to
losing data.

## Sources of truth

1. `docs/SPEC.md` is the design.
2. `docs/SPEC_ISSUES.md` records every deliberate departure and the rules chosen
   where the spec was silent. Add an entry when you add a departure.
3. `docs/src` is what users read. It describes the code as it is now; see
   [Documentation](#documentation).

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
| `docs` | The docs site (mdBook), its build script and link check |
| `install.sh`, `scripts` | The installer, release packaging and smoke test |
| `.github/workflows` | CI, release binaries and the docs site |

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
cargo test --bins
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

`fuzz` is its own workspace, so `cargo clippy` and `cargo test` never compile it. After changing a library API that a target uses, run `cargo +nightly fuzz build`.

Live Drive tests create, fill and purge directories whose names start with the one
given, which must begin with `packvcs-ci-`; its parent must exist. Only run them
against a location the owner has approved.

```bash
PACKVCS_TEST_GDRIVE_REMOTE=<remote>:<path>/packvcs-ci-<unique> cargo test --test rclone_live -- --ignored
```

## Documentation

Update the docs in the same commit as the change they describe. Each release tag
publishes the docs as they were at that tag, so docs that lag behind stay wrong
for that version.

| When you change | Update |
| :--- | :--- |
| A command or option | `docs/src/reference/cli.md` (a test in `cargo test --bins` checks that every one is listed) |
| An address form | `docs/src/reference/addresses.md` |
| Policy fields, `config.toml`, a default | `docs/src/reference/configuration.md` |
| An environment variable or local directory | `docs/src/reference/environment.md` |
| What git features or push options work | `docs/src/reference/git-support.md` |
| A limitation, added or lifted | `docs/src/reference/limitations.md` |
| An error or warning users see, or an exit code | `docs/src/guide/troubleshooting.md`, `docs/src/reference/cli.md` |
| User-visible behavior | The page in `docs/src/guide` for that task |
| Anything users will notice in the next release | `CHANGELOG.md`, under Unreleased |
| Formats, ref evaluation, push, fetch, compaction, chunking | The page in `docs/src/internals`, and `docs/SPEC_ISSUES.md` if it departs from the spec |
| Test suites, build steps, releasing | `docs/src/contributing`, and this file |
| Requirements, installing, release platforms | `docs/src/guide/installation.md`, `install.sh`, `.github/workflows/build.yml`, `README.md` |

- A new page goes in `docs/src/SUMMARY.md`.
- Keep the split: `guide` and `reference` are about using packvcs, `internals`
  about how it works. The guide shouldn't need the reader to know internal terms
  such as ops.
- `README.md` stays short: what it is, why, how to install it, links. Detail
  goes in the docs.
- Write plainly, as you would explain it to someone. No slogans or taglines. Make
  commands copy-pasteable and check claims against the code or a real run.
- Check before committing (needs mdBook 0.5.4):

```bash
docs/build-site.sh target/site && python3 docs/check-links.py target/site
```

Releasing is described in `docs/src/contributing/releasing.md`.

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
