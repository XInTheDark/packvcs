# Rust library

Both programs are thin wrappers around the `packvcs` library crate. The library isn't published to crates.io and makes no promise of a stable API, so treat it as internal.

- [API documentation for `main`](https://xinthedark.github.io/packvcs/api/packvcs/)
- Or build it from your checkout:

```bash
cargo doc --no-deps --lib --open
```

## Entry points

| Item | What it does |
| :--- | :--- |
| `backend::url::RemoteAddress` | Parses a [repository address](../reference/addresses.md) into a connector |
| `env::Env` | The clock, randomness, local directories, and warnings every operation uses |
| `repo::init`, `repo::Repository` | Creates and opens repositories |
| `push::push` | Validates, uploads, and publishes a push |
| `fetch::fetch` | Installs the objects git asked for |
| `compact::maintain` | Dedupes, takes a lease, and compacts or collects |
| `admin` | `status`, `restore`, policy, `HEAD`, and conflict removal |
| `verify::verify` | The independent full check |
| `helper::serve` | The remote helper protocol |
| `error::Error` | Every failure, with its [exit code](../reference/cli.md#exit-codes) |

The `test-sim` feature adds the simulated transport and the test doubles in `testing`.
