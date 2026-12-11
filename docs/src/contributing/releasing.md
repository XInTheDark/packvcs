# Releasing

1. Set the new version in `Cargo.toml`, then run `cargo build` so `Cargo.lock` picks it up. In `CHANGELOG.md`, move the Unreleased entries under a heading for that version.
2. Commit and push to `main`, and wait for CI to pass.
3. Tag that commit with the same version and push the tag:

```bash
git tag v0.2.0
```

```bash
git push origin v0.2.0
```

The release workflow then:

- checks that the tag matches the version in `Cargo.toml`
- runs the whole of CI again on the tagged commit
- builds `packvcs` and `git-remote-packvcs` for Linux and macOS, on x86-64 and ARM64
- publishes a GitHub release with the archives and their checksums
- rebuilds the docs site, which adds the new version and moves `stable` to it

A tag with a suffix, such as `v0.2.0-rc.1`, becomes a pre-release. It doesn't get its own docs, and the install script doesn't pick it up unless asked for with `PACKVCS_VERSION`.

If a release run fails part way, fix the cause and re-run the failed jobs. Publishing again replaces the files on the existing release.

## Format changes

A change to anything stored in a repository needs a new version or feature flag, and a way forward for existing repositories. Say so at the top of the release notes.
