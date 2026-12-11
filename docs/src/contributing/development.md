# Building and testing

## Setup

You need Rust 1.95 or later, Git 2.40 or later, and `rclone` for the `rclone` tests.

```bash
git clone https://github.com/XInTheDark/packvcs
```

```bash
cd packvcs
```

```bash
cargo build --release
```

`AGENTS.md` at the root of the repository holds the rules for changing the code, including the ones that keep data safe. Read it before your first change. [Where the code lives](../internals/overview.md#where-the-code-lives) maps the modules.

## Checks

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

Run one suite at a time, with test threads at half your cores or fewer. Some tests are sensitive to timing, and `git` subprocesses suffer under load.

| Suite | Covers |
| :--- | :--- |
| `--lib` | Unit tests, fault scenarios, and a short fuzzer run, all in process |
| `--bins` | The command-line parser, including that every option is documented |
| `--test e2e` | Real `git` against the simulated transport |
| `--test rclone_live` | Real `rclone` against its local backend |
| `cargo bench` | The [performance budgets](../internals/performance.md#budgets) |

## Fuzzing

Seeded random histories print their seed, so a failure can be replayed:

```bash
PACKVCS_FUZZ_SEED=1 PACKVCS_FUZZ_HISTORIES=120 cargo test --release --lib seeded_histories -- --nocapture
```

The parser fuzzers need a nightly toolchain and `cargo-fuzz`. The targets are `envelope`, `tamper`, `sections`, `git_entries`, and `metadata`:

```bash
cargo +nightly fuzz run envelope -- -max_total_time=300
```

`fuzz` is its own workspace, so `cargo clippy` and `cargo test` never compile it. After changing a library API that a target uses, run `cargo +nightly fuzz build`.

## Live Google Drive tests

These create, fill, and purge directories whose names start with the one you give, which has to begin with `packvcs-ci-`. Its parent folder must exist. Only point them at a location you're happy to have written to and purged.

```bash
PACKVCS_TEST_GDRIVE_REMOTE=<remote>:<path>/packvcs-ci-<unique> cargo test --test rclone_live -- --ignored
```

## Continuous integration

Every push to `main` and every pull request runs formatting, lints, and tests on Linux and macOS, the deterministic budgets, and a short run of each parser fuzzer. It also builds release binaries for all 4 platforms, which you can download from the workflow run, and builds these docs.
