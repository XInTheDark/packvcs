# Introduction

packvcs stores git repositories on Google Drive, on any other `rclone` remote, or in a plain directory, with no server running anywhere. After a short setup you use ordinary `git push`, `git fetch`, and `git clone`.

It comes as 2 programs:

- `git-remote-packvcs` is the helper that lets git talk to a `packvcs::` remote. Git runs it for you.
- `packvcs` creates repositories and looks after them.

## When it makes sense

packvcs is useful if you want a private git remote in storage you already have, and you push from a few machines or with a few people. It also handles large binary files without a separate LFS server, since it splits them into chunks and reuses the ones that didn't change.

It doesn't replace a git host. There is no web page, no pull requests, and no permissions beyond whatever your storage provides. Pushes to Google Drive also take several seconds each, so a busy team would find it slow.

> **This is a side project and isn't meant for production use.** The format is at version 1 with no migration history. Keep another copy of anything you can't afford to lose.

## Where to go next

| If you want to | Read |
| :--- | :--- |
| Install it | [Installation](guide/installation.md) |
| Push your first repository | [Quick start](guide/quick-start.md) |
| Look up a command or setting | [Command line](reference/cli.md) |
| Understand the design | [How it works](internals/overview.md) |
| Change the code | [Building and testing](contributing/development.md) |
