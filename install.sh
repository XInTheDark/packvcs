#!/bin/sh
# Installs packvcs and git-remote-packvcs from a GitHub release.
#
#   PACKVCS_VERSION       release to install, such as v0.1.0 (default: latest)
#   PACKVCS_INSTALL_DIR   where the programs go (default: ~/.local/bin)
#   PACKVCS_DOWNLOAD_URL  where the archives are, for mirrors and testing
set -eu

releases=https://github.com/XInTheDark/packvcs/releases

fail() {
    echo "install.sh: $*" >&2
    exit 1
}

platform() {
    case "$(uname -s)-$(uname -m)" in
        Linux-x86_64) echo x86_64-unknown-linux-musl ;;
        Linux-aarch64 | Linux-arm64) echo aarch64-unknown-linux-musl ;;
        Darwin-arm64) echo aarch64-apple-darwin ;;
        Darwin-x86_64) echo x86_64-apple-darwin ;;
        *) fail "no prebuilt programs for $(uname -s) $(uname -m); build from source instead" ;;
    esac
}

download_url() {
    version=${PACKVCS_VERSION:-latest}
    if [ -n "${PACKVCS_DOWNLOAD_URL:-}" ]; then
        echo "$PACKVCS_DOWNLOAD_URL"
    elif [ "$version" = latest ]; then
        echo "$releases/latest/download"
    else
        echo "$releases/download/$version"
    fi
}

check() {
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum -c "$1" >/dev/null
    else
        shasum -a 256 -c "$1" >/dev/null
    fi
}

# Downloads the archive for this machine into $work, verifies it and unpacks it.
fetch() {
    archive=packvcs-$1.tar.gz
    url=$(download_url)
    for file in "$archive" "$archive.sha256"; do
        curl --fail --silent --show-error --location --output "$work/$file" "$url/$file" ||
            fail "could not download $url/$file"
    done
    (cd "$work" && check "$archive.sha256") || fail "checksum mismatch for $archive"
    tar -xzf "$work/$archive" -C "$work"
}

# Staged beside the target and renamed, so a running copy is never half written.
place() {
    cp "$work/$1" "$dir/.$1.new"
    chmod 755 "$dir/.$1.new"
    mv -f "$dir/.$1.new" "$dir/$1"
}

advise() {
    case ":$PATH:" in
        *":$dir:"*) ;;
        *) echo "Add $dir to your PATH:  export PATH=\"$dir:\$PATH\"" ;;
    esac
    command -v git >/dev/null 2>&1 || echo "Note: packvcs needs git 2.40 or later."
    command -v rclone >/dev/null 2>&1 ||
        echo "Note: rclone:// repositories need rclone (https://rclone.org/install/)."
}

main() {
    command -v curl >/dev/null 2>&1 || fail "curl is required"
    dir=${PACKVCS_INSTALL_DIR:-${HOME:?}/.local/bin}
    target=$(platform)
    work=$(mktemp -d)
    trap 'rm -rf "$work"' EXIT
    fetch "$target"
    mkdir -p "$dir"
    place git-remote-packvcs
    place packvcs
    echo "Installed $("$dir/packvcs" --version) in $dir"
    advise
}

# Called last, so that a script cut off during download does nothing.
main
