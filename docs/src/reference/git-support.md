# Git support

packvcs speaks git's [remote helper protocol](https://git-scm.com/docs/gitremote-helpers), so most of git works as it does against a server.

## What works

- `clone`, `fetch`, `pull`, and `push`, including branches, lightweight and annotated tags, and deletions
- `--force`, `--force-with-lease`, and `--force-if-includes`
- `--atomic` and `--dry-run`
- `--mirror` and `--prune`
- Shallow clones: `--depth`, `--shallow-since`, and `--shallow-exclude`, and `git fetch --deepen` or `--unshallow` afterwards
- [Partial clones](../guide/everyday-git.md#shallow-and-partial-clones): `--filter=blob:none`, `blob:limit=<size>`, `tree:0`, and combinations of them. git fetches what was left out when it first needs it
- SHA-1 and SHA-256 repositories (chosen at `init`; the local repository must match)
- `fetch.fsckObjects` and `transfer.fsckObjects`

## What doesn't

| Feature | What happens |
| :--- | :--- |
| Other partial clone filters, such as `tree:1` or `sparse:oid=<blob>` | Refused. In an existing repository, the error shows how to undo the config git already wrote |
| Signed pushes (`--signed`) | Refused |
| Server-side hooks, permissions, and pull requests | There is no server |
| Pushing to `refs/packvcs/*` | Reserved. The only allowed push is deleting a conflict ref |

Pushing from a shallow clone works only if the repository already holds the history your clone cut off.

## Push options

Pass these with `git push -o <option>`.

| Option | Effect |
| :--- | :--- |
| `allow-conflict-delete` | Allows deleting a [conflict ref](../guide/conflicts.md) without updating the ref it belongs to |
| `allow-short-fuse-grace` | Allows a push through a mounted directory even though grace periods are under 7 days. Data uploaded late could be deleted before it is seen |

## Conflict refs and `--mirror`

`git push --prune` leaves conflict refs alone. `git push --mirror` from a repository that doesn't have them would delete them, so that is refused unless you pass `-o allow-conflict-delete`.
