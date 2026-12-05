#!/usr/bin/env bash
# Builds the published docs site from git:
#   dev/       the working tree
#   vX.Y.Z/    every release tag, as its docs were then
#   stable/    the newest release
#
# Usage: docs/build-site.sh <output directory>
# MDBOOK picks the mdbook to run; SITE_BASE is the path the site is served under.
set -euo pipefail

mdbook=${MDBOOK:-mdbook}
base=${SITE_BASE:-/packvcs/}
root=$(git -C "$(dirname "$0")" rev-parse --show-toplevel)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

# Only an empty directory or an earlier build of this site is written to.
prepare() {
    mkdir -p "$1"
    if [ -n "$(ls -A "$1")" ] && [ ! -f "$1/versions.json" ]; then
        echo "build-site.sh: $1 is not empty and not an earlier build" >&2
        exit 2
    fi
    rm -rf "$1"/dev "$1"/stable "$1"/v[0-9]*
}

# build <directory holding docs/> <version name>
build() {
    MDBOOK_OUTPUT__HTML__SITE_URL="$base$2/" "$mdbook" build "$1/docs" --dest-dir "$out/$2"
}

# Release tags that have docs, newest first.
releases() {
    git -C "$root" tag --list --sort=-v:refname |
        grep -E '^v[0-9]+\.[0-9]+\.[0-9]+$' |
        while read -r tag; do
            if git -C "$root" cat-file -e "$tag:docs/book.toml" 2>/dev/null; then
                echo "$tag"
            fi
        done || true
}

# Extracts a tag's docs, with today's version menu so that it knows the list format.
checkout() {
    mkdir -p "$work/$1"
    git -C "$root" archive "$1" docs | tar -x -C "$work/$1"
    cp "$root"/docs/theme/versions.* "$work/$1/docs/theme/"
}

# index <stable tag or empty> <quoted, comma-separated tags>
index() {
    local stable=null landing=dev
    if [ -n "$1" ]; then
        stable="\"$1\"" landing=stable
    fi
    printf '{"stable": %s, "versions": [%s]}\n' "$stable" "$2" >"$out/versions.json"
    cat >"$out/index.html" <<EOF
<!doctype html>
<meta charset="utf-8">
<title>packvcs documentation</title>
<meta http-equiv="refresh" content="0; url=$landing/">
<a href="$landing/">packvcs documentation</a>
EOF
    cp "$out/$landing/404.html" "$out/404.html"
}

main() {
    local stable="" listed="" tag
    prepare "$1"
    out=$(cd "$1" && pwd)
    build "$root" dev
    for tag in $(releases); do
        checkout "$tag"
        build "$work/$tag" "$tag"
        if [ -z "$stable" ]; then
            stable=$tag
            build "$work/$tag" stable
        fi
        listed="$listed${listed:+, }\"$tag\""
    done
    index "$stable" "$listed"
    echo "built $out (stable: ${stable:-none yet})"
}

main "${1:?usage: docs/build-site.sh <output directory>}"
