#!/usr/bin/env bash
# Packs the built programs into <out>/<name>.tar.gz, with a checksum beside it.
#
# Usage: scripts/package.sh <directory with the programs> <name> <out>
set -euo pipefail

if [ $# -ne 3 ]; then
    echo "usage: scripts/package.sh <directory with the programs> <name> <out>" >&2
    exit 2
fi
programs=$1 name=$2 out=$3
root=$(cd "$(dirname "$0")/.." && pwd)
stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT

cp "$programs/packvcs" "$programs/git-remote-packvcs" "$root/LICENSE" "$root/README.md" "$stage/"
mkdir -p "$out"
# Keeps macOS from adding its metadata files to the archive.
COPYFILE_DISABLE=1 tar -czf "$out/$name.tar.gz" -C "$stage" \
    packvcs git-remote-packvcs LICENSE README.md

cd "$out"
if command -v sha256sum >/dev/null; then
    sha256sum "$name.tar.gz" >"$name.tar.gz.sha256"
else
    shasum -a 256 "$name.tar.gz" >"$name.tar.gz.sha256"
fi
