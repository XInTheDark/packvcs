# Quick start

This walks through putting an existing git repository on Google Drive and cloning it on a second machine. You need packvcs [installed](installation.md) and an `rclone` remote, here called `gdrive`. If you don't have one yet, [Setting up storage](storage.md) shows how to make it.

## 1. Create the repository

```bash
packvcs init rclone://gdrive:repos/project
```

```text
created repository 41c39b5c-b5ce-41cc-bc48-d2dc80a865d6 at gdrive:repos/project
this installation is laptop-747a1331b11c
```

The second line is the id of this machine's installation. By default it's the only one allowed to [compact](maintenance.md) the repository.

Don't run `init` twice at the same time for a new address. Google Drive could create the folders twice.

## 2. Connect your local repository and push

Inside the repository you want to upload:

```bash
packvcs setup-remote origin rclone://gdrive:repos/project
```

```bash
git push -u origin main
```

`setup-remote` adds a git remote whose URL is `packvcs::rclone://gdrive:repos/project`. It also tells git to fetch [conflict refs](conflicts.md), which is how packvcs keeps both sides when 2 pushes collide.

## 3. Clone it somewhere else

On the other machine, set up the same `rclone` remote, then:

```bash
packvcs clone rclone://gdrive:repos/project
```

This creates a `project` directory. Plain `git clone packvcs::rclone://gdrive:repos/project` works too, but it doesn't set up conflict refs.

From here on, `git push`, `git fetch`, and `git pull` work as usual. Expect each one to take a few seconds on Drive.

## 4. Compact now and then

On the machine that ran `init`:

```bash
packvcs compact origin
```

```text
wrote manifest 73de8f7f27aa6880
folded 4 pushes
```

Until a push has been compacted, it can still turn into a conflict if someone else pushed the same branch at the same moment. Compacting settles it, and also keeps fetches from slowing down as pushes pile up.

You don't always have to do this yourself: once 16 pushes are waiting, the next push from the compacting machine compacts automatically.

## Trying it without a cloud account

`rclone` can treat a local path as a remote, so you can try everything on one machine:

```bash
packvcs init rclone://:local:/tmp/packvcs-demo
```

```bash
packvcs clone rclone://:local:/tmp/packvcs-demo demo
```
