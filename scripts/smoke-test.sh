#!/usr/bin/env bash
# Unpacks a release archive, then pushes and clones a repository with it.
#
# Usage: scripts/smoke-test.sh <archive.tar.gz>
set -euo pipefail

archive=${1:?usage: scripts/smoke-test.sh <archive.tar.gz>}
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
tar -xzf "$archive" -C "$work"

export PATH="$work:$PATH"
export PACKVCS_CONFIG_DIR="$work/config" PACKVCS_STATE_DIR="$work/state"
export PACKVCS_CACHE_DIR="$work/cache"
export GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null
export GIT_AUTHOR_NAME=smoke GIT_AUTHOR_EMAIL=smoke@example.invalid
export GIT_COMMITTER_NAME=smoke GIT_COMMITTER_EMAIL=smoke@example.invalid

packvcs --version
packvcs init "$work/remote"
git init --quiet --initial-branch=main "$work/source"
cd "$work/source"
echo smoke >file
git add file
git commit --quiet --message smoke
packvcs setup-remote origin "$work/remote"
git push --quiet origin main

packvcs clone "$work/remote" "$work/copy"
cmp "$work/source/file" "$work/copy/file"
packvcs verify "$work/remote"
echo "smoke test passed"
