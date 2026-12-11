# Chunking large files

Git's delta compression works well on text, but it doesn't help much when a large binary file changes, and every version then costs its full size. packvcs splits such files into content-defined chunks instead, using [FastCDC](https://github.com/nlfiedler/fastcdc-rs). Chunk boundaries depend on the content around them, so inserting or changing bytes usually disturbs only 1 or 2 chunks.

## Routing

The precedence is described for users in [Large files](../guide/large-files.md#which-files-get-chunked). A couple of details matter here:

- Attributes are read with `git check-attr --source=<commit>`, at each commit and path that introduces the blob, including changes made only in a merge commit.
- When no attribute decides, packvcs reads 3 slices of 16 KiB from the start, middle, and end. A slice with no NUL byte that is valid UTF-8 counts as text, allowing for characters cut at the edges.

## Storing

A chunked blob doesn't appear in the git pack. Its `.pvk` holds a **recipe**: the blob's git object id, its size, and the ordered list of chunk ids. The chunks live in `.pvc` files, identified by the BLAKE3 of their raw bytes, and are compressed with zstd level 1 when that saves at least 8%. A push uploads all its new chunks as one file, since each file costs an API call.

On fetch the blob is put back together from its chunks and handed to `git index-pack`, which computes its object id, so a wrong reassembly can't pass as the original.

New chunks are compared against the compacted chunk index and the chunk packs of waiting pushes, so only chunks the repository doesn't hold are uploaded. [Leaning on waiting pushes](push-and-fetch.md#leaning-on-waiting-pushes) explains why that is safe.

## Parameters

| Parameter | Default |
| :--- | :--- |
| Smallest blob considered | 2 MiB |
| Chunk size: minimum, average, maximum | 256 KiB, 1 MiB, 4 MiB |
| FastCDC normalization level | 2 |
| Always chunk above | 128 MiB |

They are fixed per repository in `config.toml`. The `fastcdc` crate only checks its own limits in debug builds, so packvcs validates them before use.

## The 128 MiB ceiling

`git pack-objects` has to hold the blobs it compares in memory. In measurements, one 100 MiB blob packed in 150 MiB of memory, but 2 versions of it needed 530 MiB regardless of the window setting. Chunking everything over 128 MiB, whatever the attributes say, bounds this at roughly 700 MiB.
