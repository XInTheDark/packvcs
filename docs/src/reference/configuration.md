# Policy and configuration

A repository carries 2 kinds of settings. The configuration is fixed when the repository is created, and the policy can be changed at any time.

## Configuration

`init` writes `config.toml` at the root of the repository, and it never changes afterwards.

| Field | Set by |
| :--- | :--- |
| `repo_uuid` | Generated |
| `format_version` | Always `1` |
| `object_format` | `--object-format` |
| `history_mode` | Always `full` |
| `cdc.min_blob_size` | `--cdc-min-blob` |
| `cdc.min_chunk_size` | `--cdc-min-chunk` |
| `cdc.avg_chunk_size` | `--cdc-avg-chunk` |
| `cdc.max_chunk_size` | `--cdc-max-chunk` |
| `cdc.normalization` | `--cdc-normalization` |
| `cdc.hard_text_ceiling` | `--cdc-text-ceiling` |

Chunk sizes must be even and satisfy min <= average <= max, within these ranges:

- Minimum: 64 bytes to 1 MiB
- Average: 256 bytes to 4 MiB
- Maximum: 1 KiB to 16 MiB

## Policy

See the current values with `packvcs policy show <repository>`, and change them with [`packvcs policy set`](cli.md#packvcs-policy).

| Field | Default | `policy set` option |
| :--- | :--- | :--- |
| `compaction.designated_compactors` | `["*"]` (any installation with direct access) | `--designated-compactors` |
| `compaction.auto_compact_op_threshold` | `16` | `--auto-compact-threshold` |
| `compaction.lease_ttl_seconds` | `900` | `--lease-ttl` |
| `gc.orphan_grace_seconds` | 72 h, or 14 days for mixed clients | `--orphan-grace` |
| `gc.tombstone_grace_seconds` | Same | `--tombstone-grace` |
| `gc.manifest_grace_seconds` | Same | `--manifest-grace` |
| `gc.op_grace_seconds` | Same | `--op-grace` |
| `retention.dead_data_seconds` | 30 days | `--dead-data` |
| `repack.geometric_factor` | `2` | None |
| `repack.push_delta_window` | `10` | None |
| `repack.push_delta_depth` | `50` | None |
| `repack.compact_delta_window` | `50` | None |
| `repack.compact_delta_depth` | `50` | None |
| `repack.window_memory_bytes` | 256 MiB, shared by all `pack-objects` threads | None |
| `repack.max_pack_size` | 512 MiB | None |
| `repack.max_chunk_pack_size` | 256 MiB | None |
| `repack.dead_ratio_permille` | `300` | None |

The limits packvcs enforces:

- At least 1 compactor
- A lease of at least 30 seconds
- An orphan grace of at least 1 hour, and no other grace period shorter than it
- A geometric factor of at least 2

[Compaction and deletion](../internals/compaction.md) explains what the grace periods and repack settings do.
