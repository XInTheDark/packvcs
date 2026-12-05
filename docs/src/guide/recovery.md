# Recovery and checks

## Getting deleted history back

When you delete a branch or force push over it, the next compaction moves the commits that nothing reaches any more into quarantine. List what can still be recovered:

```bash
packvcs restore origin
```

```text
44c4689f1f5358d294d97b5359d5b216cb37f3cc experiment worth keeping (about 30 days left)
```

Then give one of those commits a new ref, using the full ref name:

```bash
packvcs restore origin 44c4689f1f5358d294d97b5359d5b216cb37f3cc refs/heads/recovered
```

```bash
git fetch origin
```

The list only shows quarantined history. If you deleted something moments ago and it isn't there, run `packvcs compact` first. After the retention period, 30 days by default, the data is deleted for good.

## Checking a repository

| Command | What it does |
| :--- | :--- |
| `packvcs status origin` | Summarizes refs, conflicts, waiting pushes, and sizes |
| `packvcs verify origin` | Downloads and checks everything the repository depends on |
| `packvcs doctor origin` | Checks `git`, `rclone`, the transport, and that the repository can be read |

`verify` reads the whole repository, so it takes a while on a large one over Drive.

```text
checked 8 containers, 20 objects, 13 chunks
no problems found
```

## Rolled-back repositories

Each machine remembers the newest state of a repository it has seen, and refuses anything older. This protects you from a listing that lags behind, or a folder that quietly lost files.

If you rolled the repository back on purpose, for example by restoring it from a backup, tell each machine to forget what it saw:

```bash
packvcs doctor origin --reset-watermarks
```

## Keep a second copy

packvcs is a side project, so don't let it hold the only copy of anything important. A normal clone already holds the full history of every branch and tag it fetched. To save that to a single file somewhere else:

```bash
git bundle create project.bundle --all
```
