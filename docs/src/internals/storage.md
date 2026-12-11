# Storage layout and file formats

## The repository folder

```text
<repository>/
  config.toml                                   written once at init
  manifests/m_<seq>_<id>.json
  ops/<id>.json
  packs/<id>.pvk
  chunks/<id>.pvc
  indexes/pidx_<id>.pvx                         object index over .pvk packs
  indexes/cidx_<id>.pvx                         chunk index over .pvc packs
  indexes/hdag_<id>.pvx                         history of ops and manifests
  leases/compact_<start>_<expiry>_<client>_<nonce>.json
```

Every file is written once and never modified. Apart from `config.toml` and leases, a file's name is the BLAKE3 hash of its contents, so a reader can tell a truncated or altered file from the real one.

`init` creates all the directories before it writes `config.toml`. On Drive, writers that find a folder missing at the same moment each create their own, and reading by name then reaches only one of them.

## An op

This is a real push to `main`:

```json
{
  "format_version": 1,
  "repo_uuid": "042ec443-d619-4f5a-ab05-60b22647d1bd",
  "client_id": "laptop-747a1331b11c",
  "created_at": 1796457176,
  "nonce": "2c90b872-db77-401d-9d1e-08be2e2c2962",
  "base_manifests": ["5e9d686f...63c4"],
  "parent_ops": ["cdf0940f...f9f"],
  "dag_height": 3,
  "atomic_group": false,
  "updates": [
    {
      "ref": "refs/heads/main",
      "old_oid": "1a321556d89be05546879ea353ba01f6f9d5f128",
      "new_oid": "3d52505047a02e13c556773aa93c5835900f8209",
      "kind": "fast_forward",
      "lease_oid": null
    }
  ],
  "conflict_resolutions": [],
  "head_symref_update": null,
  "policy_update": null,
  "packs": [
    {
      "path": "packs/5fb4bef4...9f8.pvk",
      "file_size": 4464,
      "footer_blake3": "a4de1ccb...e31"
    }
  ],
  "chunk_packs": []
}
```

`old_oid` is what the pusher saw, which is what lets a reader decide later whether the update still applies. `parent_ops` records which pushes the pusher had seen. Changing `HEAD`, changing policy, and dropping a conflict are ops too, just without packs.

## A manifest

A manifest holds:

- the refs, `HEAD`, unresolved conflicts, and the policy
- `active_packs` and `active_chunk_packs`
- quarantined packs and ops, with when they were set aside
- the current index layers
- `op_frontier`, which marks how far into the op history it has folded
- tombstones and orphan candidates, which are files waiting to be deleted
- `seq` and `parent_manifests`, which order manifests and show forks

## Containers

`.pvk`, `.pvc`, and `.pvx` files share one envelope. All integers are little-endian.

| Part | Size | Contents |
| :--- | :--- | :--- |
| Header | 64 bytes | Magic, version, object format, flags, section count, and offsets |
| Sections | Variable | The payloads |
| Section table | 56 bytes per section | Id, flags, offset, length, and BLAKE3 of each |
| Footer | 96 bytes | Table location and hash, file size, and a hash of the body |

The manifest records each pack's size and the hash of its footer. For a file over 64 MiB read through `rclone`, that is enough to fetch the end of the file, which holds the footer and the section table, then one section by byte range, and check each against the one before.

| File | Sections |
| :--- | :--- |
| `.pvk` | `GIT_PACK`, `CDC_RECIPES`, `COMMIT_PARENTS`, `PACK_OBJECT_INDEX` |
| `.pvc` | `CHUNK_DATA`, `CHUNK_INDEX` |
| `pidx_*.pvx` | Pack table and object index |
| `cidx_*.pvx` | Pack table and chunk index |
| `hdag_*.pvx` | Op graph and manifest graph |

The git pack inside a `.pvk` is an ordinary version 2 packfile with no thin or `REF_DELTA` entries, so it can be handed to `git index-pack` as it is. Its commits and trees come before its blobs, so that history can be read without them.

Packs made by a push carry 16 random bytes in the header's reserved field. Without them, retrying a push could produce a file with the same name as an expired one that a compactor is about to delete.

The byte-level layout of every section is in [§3 of the specification](spec.md).

## Local files

Each machine keeps, per repository, a **watermark** recording the newest manifest it has written and seen. It lives in the [state directory](../reference/environment.md#local-directories), separate from the cache, because losing it removes a safety check. The cache holds downloaded remote files under their hashes, evicting the least recently used once it passes its size limit.
