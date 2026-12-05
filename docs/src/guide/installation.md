# Installation

## Requirements

- macOS or Linux. Windows isn't supported.
- Git 2.40 or later. packvcs is developed and tested with 2.54.
- [`rclone`](https://rclone.org/install/), if your repositories live on an `rclone` remote such as Google Drive. It is developed and tested with 1.75, and older releases are untested. Distribution packages are often far behind, so install it from rclone.org.

## Install script

```bash
curl -fsSL https://raw.githubusercontent.com/XInTheDark/packvcs/main/install.sh | sh
```

The script downloads the latest release for your machine, checks its SHA-256, and puts `packvcs` and `git-remote-packvcs` in `~/.local/bin`. You can change both choices with variables:

| Variable | Default | What it changes |
| :--- | :--- | :--- |
| `PACKVCS_VERSION` | `latest` | The release to install, such as `v0.1.0` |
| `PACKVCS_INSTALL_DIR` | `~/.local/bin` | Where the 2 programs go |

For example:

```bash
curl -fsSL https://raw.githubusercontent.com/XInTheDark/packvcs/main/install.sh | PACKVCS_VERSION=v0.1.0 sh
```

If the script says the directory isn't on your `PATH`, add this to your shell's startup file:

```bash
export PATH="$HOME/.local/bin:$PATH"
```

## Download by hand

Each [release](https://github.com/XInTheDark/packvcs/releases) has one archive per platform, and a `.sha256` file next to it.

| Platform | Archive |
| :--- | :--- |
| Linux, x86-64 | `packvcs-x86_64-unknown-linux-musl.tar.gz` |
| Linux, ARM64 | `packvcs-aarch64-unknown-linux-musl.tar.gz` |
| macOS, Apple silicon | `packvcs-aarch64-apple-darwin.tar.gz` |
| macOS, Intel | `packvcs-x86_64-apple-darwin.tar.gz` |

The Linux builds are statically linked, so they don't depend on your distribution's C library.

Check the download, unpack it, and copy both programs into a directory on your `PATH`. On Linux x86-64 that looks like this:

```bash
sha256sum -c packvcs-x86_64-unknown-linux-musl.tar.gz.sha256
```

```bash
tar -xzf packvcs-x86_64-unknown-linux-musl.tar.gz
```

```bash
install -m 755 packvcs git-remote-packvcs ~/.local/bin/
```

The macOS binaries aren't notarized. If you downloaded the archive with a browser, macOS may refuse to run them until you remove the quarantine flag:

```bash
xattr -d com.apple.quarantine ~/.local/bin/packvcs ~/.local/bin/git-remote-packvcs
```

## Build from source

You need Rust 1.95 or later.

```bash
cargo install --git https://github.com/XInTheDark/packvcs --locked
```

Add `--tag v0.1.0` to build a particular release. From a clone of the repository, use `cargo install --path . --locked`.

## Check the install

```bash
packvcs --version
```

Git finds the helper by its name, so `git-remote-packvcs` must be on `PATH` as well. If `git push` says `'remote-packvcs' is not a git command`, it isn't.

## Updating and removing

Run the install script (or `cargo install`) again to update. Every machine that uses a repository should run packvcs, and it is simplest to keep them on the same version.

To remove packvcs, delete the 2 programs. It also keeps a few [local directories](../reference/environment.md#local-directories). The cache is safe to delete, but the state directory is what protects you against a repository being silently rolled back, so keep it while you still use packvcs.
