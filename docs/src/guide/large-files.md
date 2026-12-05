# Large files

Large binary files are split into content-defined chunks, so editing part of a file only uploads the chunks that changed. Text files stay in ordinary git packs, where delta compression works better. There is nothing to install or set up, and your commits hold the real files with no pointer files.

## Which files get chunked

packvcs decides for each file version, in this order:

1. Files smaller than 2 MiB stay in git packs.
2. Files larger than 128 MiB are always chunked, whatever their attributes say. Packing something that big with git takes too much memory.
3. If `.gitattributes` sets `packvcs-chunk=false`, `text`, or `delta` for the file, it stays in git packs.
4. If it sets `packvcs-chunk`, `binary`, or `-delta`, the file is chunked.
5. Otherwise packvcs samples the content. Files that look like text stay in git packs, and the rest are chunked.

`text=auto` doesn't count as a choice either way. If the same content appears at several paths and any of them asks for git packs, git packs win.

## Overriding the choice

Add rules to `.gitattributes` and commit them:

```text
*.bin    packvcs-chunk
*.sql    packvcs-chunk=false
```

## Compact after pushing big files

A new version of a chunked file is only compared against compacted data. Until you compact, every push uploads all the large-file changes made since the last compaction again.

For example, after pushing an 8 MiB random file and compacting, changing 1 byte of it and pushing uploaded about 1 MiB. Without the compaction in between, the push would have uploaded the whole file once more.

```bash
packvcs compact origin
```

## Chunk sizes

By default a chunk averages 1 MiB, with a minimum of 256 KiB and a maximum of 4 MiB. These are fixed when the repository is created and can't be changed afterwards. The `--cdc-*` options of [`packvcs init`](../reference/cli.md#packvcs-init) set them if you need something else.

## History is kept in full

packvcs has no shallow clones yet, so every clone downloads every version of every large file in the history it fetches.
