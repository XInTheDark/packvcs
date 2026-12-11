# Performance

## On Google Drive

Time is dominated by Drive's API latency, at 50 to 400 ms a call, more than by data size. With a small repository on a home connection, expect roughly 12 s for a push, 4 s for a fetch, and 25 s for a compaction. So the design mostly tries to make fewer calls: one op file per push, one chunk file per push, and a single recursive listing for the whole repository. Through `rclone`, up to 4 independent files are transferred at once.

## Budgets

`cargo bench` checks these against the simulated Drive, which counts calls and bytes. The call and byte budgets are deterministic, while timing budgets need a quiet machine.

| | Workload | Budget |
| :--- | :--- | :--- |
| B1 | A small push to a repository with 50,000 commits | At most 6 list or stat calls, and 2 uploads (3 with a new binary file) |
| B2 | 10 edits to a 32 MiB binary, compacting between them | At most 8 MiB of chunks per edit, in one file per push |
| B3 | 10 one-line edits to a 10 MiB text file, and packing a 100 MiB one | All 10 versions together at most 1.15 times one compressed copy, and under 512 MiB of memory |
| B4 | 100 pushes of 1 MiB, compacting every 4 | At most 9 active packs, with upload volume bounded |
| B5 | `list` on large repositories | No pack downloads in the common case, and range reads for large packs |
| B6 | An incremental fetch on a large repository | Downloads only the new pack |

CI runs B2, B3, and B4 on every change.

```bash
cargo bench
```

```bash
cargo bench -- B2 B4
```

## Memory

`git pack-objects --window-memory` applies per thread. On a 10-core machine, 240 blobs of 7 MB with a 256 MiB window peaked at 676 MB of memory, against 375 MB on a single thread. packvcs therefore treats `window_memory_bytes` as a total and limits the thread count to match.

## Where it slows down

- Every operation reads each push that hasn't been compacted, so a long run of pushes without compaction gets steadily slower.
- A fetch downloads every chunk of a changed large file, including those the clone already has from an older version.
