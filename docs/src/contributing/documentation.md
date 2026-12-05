# Editing these docs

The docs are an [mdBook](https://rust-lang.github.io/mdBook/) in `docs/`. Pages live in `docs/src`, and `docs/src/SUMMARY.md` sets the order of the sidebar.

| Folder | For |
| :--- | :--- |
| `src/guide` | People using packvcs: tasks, in the order they come up |
| `src/reference` | Exact commands, options, formats, and limits |
| `src/internals` | How it works and why |
| `src/contributing` | People changing packvcs |

Keep that split. The guide shouldn't need the reader to know what an op is, and the internals pages shouldn't repeat how to run a command. The specification and its list of departures are included from `docs/SPEC.md` and `docs/SPEC_ISSUES.md`, so edit those files directly.

## Preview

Install the mdBook version CI uses:

```bash
cargo install mdbook --version 0.5.4 --locked
```

Then serve the docs with live reload:

```bash
mdbook serve docs --open
```

The version menu only appears on the published site.

## Check

Before pushing, build the whole versioned site and check its links:

```bash
docs/build-site.sh target/site
```

```bash
python3 docs/check-links.py target/site
```

## Writing

Write the way you'd explain it to someone: plainly, in order, with the reason when there is one. Make commands copy-pasteable, mark example values as examples, and put limitations next to the thing they limit. Check claims against the code or a real run before writing them down.

## Versions

Nobody maintains old copies of the docs by hand. The published site is rebuilt from git every time:

| Path on the site | Built from |
| :--- | :--- |
| `/stable/` | The newest release tag |
| `/v0.1.0/` and so on | Each release tag, as the docs were at that tag |
| `/dev/` | `main` |

So change the docs in the same commit as the code they describe, and they are versioned along with it. To fix a mistake in a released version, release a new one.
