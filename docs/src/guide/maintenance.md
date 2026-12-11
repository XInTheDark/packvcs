# Maintenance

## Compaction

Compaction folds the waiting pushes into a new snapshot of the repository. It makes ref values final, repacks the data so reads stay fast, and deletes files whose grace period has ended.

```bash
packvcs compact origin
```

```text
wrote manifest 73de8f7f27aa6880
folded 4 pushes
```

It needs an `rclone://` or `rclone-rc://` address. A folder in an `rclone mount` works too, once [git knows the remote behind it](storage.md#an-rclone-mount). `--full` rewrites every pack instead of only the ones that need it.

A push from the compacting machine over `rclone` also compacts on its own once 16 pushes are waiting. You can change that number, or set it to 0 to turn it off:

```bash
packvcs policy set origin --auto-compact-threshold 4
```

Every push that is still waiting is read by every operation, so they slow things down as they pile up. Once twice that many are waiting, a push that can't compact, from another machine or through a directory, warns you and says what to run.

If the compacting machine rarely pushes, schedule it. With cron, use the repository's address, since a remote name only works inside a clone:

```text
0 3 * * * packvcs compact rclone://gdrive:repos/project
```

Cron runs with a short `PATH`, so make sure it can find `packvcs`, `git`, and `rclone`.

## Who may compact

By default only the installation that ran `init` may compact. Having a single compactor is what makes ref values final: once it has settled a branch, no later compaction moves it back.

Each installation has an id:

```bash
packvcs client-id
```

### Handing the role to another machine

1. Run `packvcs client-id` on the new machine.
2. From any machine, name it:

```bash
packvcs policy set origin --designated-compactors <id>
```

3. Run `packvcs compact origin` on the old compactor. This records the handover.

The new machine can now compact.

### If the old machine is gone

Run step 2 naming the new machine, then take over from it:

```bash
packvcs compact origin --takeover
```

This is refused while the old compactor still holds an unexpired lease, which lasts up to 15 minutes. `--force` skips the permission check altogether. If the old compactor is in fact still running, the 2 histories fork and have to be merged, so keep it for emergencies.

### Several compactors

You can list more than one id, or `*` to let any installation compact:

```bash
packvcs policy set origin --designated-compactors <id>,<other id>
```

Nothing is lost if 2 of them overlap, because their results get merged. You do give up final ref values for that time: a branch can step back and show conflict refs.

## gc

```bash
packvcs gc origin
```

`gc` deletes expired files without repacking. It follows the same rules about who may run it.

## Duplicate files on Google Drive

Drive allows 2 files or folders with the same name. packvcs refuses to read a repository with a doubled folder until it has been merged:

```bash
packvcs dedupe origin
```

`compact` and `gc` run this first. It is skipped while other packvcs sessions on this machine are active, so run it again when they're done.

## How deletion works

Data that nothing refers to any more, such as a deleted branch or the old side of a force push, isn't removed right away.

- The next compaction moves it into quarantine, where it stays for 30 days. You can [restore it](recovery.md) during that time.
- Any file that is due to be deleted waits through a grace period first: 72 hours, or 14 days for repositories that mounted clients push to.

Both periods are part of the [repository policy](../reference/configuration.md#policy). For example, to keep deleted history for 90 days:

```bash
packvcs policy set origin --dead-data 90d
```

On Google Drive, `rclone` moves deleted files to the trash, so your quota isn't freed until the trash is emptied. To delete permanently, set `use_trash = false` for the remote in your `rclone` configuration. You then lose the trash as a second safety net.
