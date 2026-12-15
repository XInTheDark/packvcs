# Overview

A git server does 2 jobs that plain storage can't: it updates a branch only if nobody else has moved it, and it tells every client the same story about what is there. Google Drive offers neither. It has no compare-and-swap, its listings can lag behind uploads, and it lets 2 files share one name.

packvcs works around this by never changing a file. Every push and every compaction adds new files, and each client works out the current refs from whatever files it can see, using rules that give every client the same answer.

## The moving parts

| Name | What it is |
| :--- | :--- |
| Pack (`.pvk`) | A self-contained git packfile, plus indexes and the recipes for chunked files |
| Chunk pack (`.pvc`) | The chunks of large files |
| Op | One push, as a small JSON file: which refs it changes, from what to what, and which packs it needs |
| Manifest | The compacted state of the repository: refs, policy, and the list of live packs |
| Index layer (`.pvx`) | An index over several packs, or the history of earlier ops and manifests |
| Lease | A short-lived file saying a compaction is under way |

## A push, then a compaction

```text
git push
  │
  ├─ 1. upload new packs and chunk packs ──► packs/*.pvk, chunks/*.pvc
  ├─ 2. confirm size and hash of each
  └─ 3. upload one op that refers to them ──► ops/<id>.json

anyone reading
  └─ newest manifest + ops it doesn't include yet ──► refs and conflicts

packvcs compact  (direct rclone access only)
  ├─ 1. repack, build new index layers
  ├─ 2. upload and confirm a new manifest ──► manifests/m_<seq>_<id>.json
  └─ 3. only then delete files whose grace period has ended
```

Because the data goes up before the op that mentions it, a push that dies half way leaves some unreferenced files and changes nothing. Those files are swept later.

## Direct and mounted access

Through `rclone`, packvcs starts a private `rclone rcd` for each session and talks to it over a Unix socket. It can confirm each upload, so it is allowed to delete things.

Through a mounted directory, writes land in a local cache and reach the cloud later, in any order. A mounted client may push and fetch, and the rules for reading are written to cope with files that haven't arrived. It may not compact, because a delete could overtake the upload of the manifest that justifies it.

## Where the code lives

| Path | Contents |
| :--- | :--- |
| `src/format` | The binary containers: `.pvk`, `.pvc`, `.pvx` |
| `src/meta` | Manifests, ops, policy, leases, repository configuration |
| `src/backend` | The transport trait, the mounted directory, and `rclone` |
| `src/state` | Pure state transitions: manifest merge, op graph, ref evaluation |
| `src/repo` | Opening a repository, snapshots, caching, watermarks, uploads |
| `src/push`, `src/fetch` | Client operations |
| `src/compact` | Compaction, quarantine rescue, deletion, leases, dedupe |
| `src/verify` | An independent full check of a repository |
| `src/helper` | The `git-remote-packvcs` protocol |
| `src/admin`, `src/bin` | CLI behavior and entry points |
| `src/cdc`, `src/pack`, `src/objects`, `src/gitcli` | Chunking, pack writing and reading, `git` subprocesses |
| `src/testing` | The simulator, test harness, scenarios, and fuzzer |

packvcs runs your `git` to build and ingest packs, and reads remote packs itself with [gitoxide](https://github.com/GitoxideLabs/gitoxide) crates.
