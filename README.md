# packvcs

packvcs lets you keep git repositories on Google Drive, on any other [`rclone`](https://rclone.org/) remote, or in a plain folder, without running a server. Once a remote is set up, you use `git push`, `git fetch`, and `git clone` like you normally would.

**[Read the docs](https://xinthedark.github.io/packvcs/)**

## Why you might want it

- You already pay for (or get free) cloud storage, and you'd like a private git remote in it without signing up for anything else.
- You have big binary files in your project. packvcs splits them into chunks, so after a compaction, editing one only uploads the parts that changed. There's no LFS server to set up.
- If 2 machines push the same branch at the same moment, neither one overwrites the other. Both commits are kept for you to merge.
- If you delete a branch or force push over something you needed, you can get it back for 30 days.

It is noticeably slower than a real git host, though. On Google Drive a push takes around 12 s.

## Install

On macOS or Linux:

```bash
curl -fsSL https://raw.githubusercontent.com/XInTheDark/packvcs/main/install.sh | sh
```

You'll need git 2.40 or later, plus `rclone` for cloud storage. You can also [download a release](https://github.com/XInTheDark/packvcs/releases) or build from source, which the [installation guide](https://xinthedark.github.io/packvcs/stable/guide/installation.html) covers.

## Try it

With an `rclone` remote called `gdrive`, create a repository:

```bash
packvcs init rclone://gdrive:repos/project
```

Then, inside a git repository you already have:

```bash
packvcs setup-remote origin rclone://gdrive:repos/project
```

```bash
git push -u origin main
```

On another machine, `packvcs clone rclone://gdrive:repos/project` gets it back. The [quick start](https://xinthedark.github.io/packvcs/stable/guide/quick-start.html) explains what's going on, and [how it works](https://xinthedark.github.io/packvcs/stable/internals/overview.html) covers the design.

## Don't rely on it too much

This is a side project and it isn't meant for production use. The tests are fairly thorough, but the format is still at version 1 with no migration history, so please keep another copy of anything you care about.

## Development

See [building and testing](https://xinthedark.github.io/packvcs/stable/contributing/development.html) and [AGENTS.md](AGENTS.md). The docs live in [`docs/`](docs/src).

## License

[MIT](LICENSE)
