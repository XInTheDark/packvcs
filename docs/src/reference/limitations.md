# Limitations

## Git features

- Partial clones support only the `blob:none`, `blob:limit`, and `tree:0` filters.
- No signed pushes.
- Cloning an empty repository leaves `HEAD` on your own `init.defaultBranch`, because git's helper protocol can't name a branch that doesn't exist yet.

## Google Drive

- Drive allows 2 files or folders with one name. Direct clients refuse a repository with a doubled folder until `packvcs dedupe` merges it. A mounted directory shows only one of them and can't repair either.
- `init` creates the repository's folders, but not safely against itself. Don't run it at the same moment for one new address, or for several repositories under a folder that doesn't exist yet, since Drive can create that folder twice. `rclone dedupe --dedupe-mode skip <remote>:<parent>` merges them.
- Deleted files go to the trash and keep using quota until it is emptied.
- Each operation takes several seconds of API calls.

## Large files

- A fetch downloads every chunk of a changed file, including the chunks your clone already has in an older version of it.

## Security

- packvcs doesn't encrypt. Use [`rclone crypt`](https://rclone.org/crypt/) if the provider shouldn't be able to read your code.
- Anyone who can write to the repository's folder can change or destroy the repository. There are no per-user permissions.

## Everything else

- macOS and Linux only.
- Clients need roughly correct clocks. Compaction stops if the local clock is more than 5 minutes off.
- The on-disk format is version 1 and has no migration history yet.
- It's a side project. Don't make it the only home of anything important.
