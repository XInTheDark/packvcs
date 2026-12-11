//! Turning a `<REPOSITORY>` argument into a transport.

use std::path::Path;

use packvcs::backend::Connector;
use packvcs::backend::url::RemoteAddress;
use packvcs::env::Env;
use packvcs::gitcli::plain_command;
use packvcs::repo::Repository;
use packvcs::{Error, Result};

/// The URL of the remote `name` in the current git repository, if there is one.
pub fn remote_url(directory: &Path, name: &str) -> Result<Option<String>> {
    let output = plain_command()
        .current_dir(directory)
        .args(["remote", "get-url", "--", name])
        .output()
        .map_err(|e| Error::Io(format!("cannot run git: {e}")))?;
    Ok(output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_string()))
}

pub fn current_directory() -> Result<std::path::PathBuf> {
    std::env::current_dir().map_err(|e| Error::Io(format!("no current directory: {e}")))
}

/// What git would use in place of `url`.
fn rewritten(directory: &Path, url: &str) -> Result<String> {
    let output = plain_command()
        .current_dir(directory)
        .args(["ls-remote", "--get-url", "--", url])
        .output()
        .map_err(|e| Error::Io(format!("cannot run git: {e}")))?;
    if !output.status.success() {
        let why = String::from_utf8_lossy(&output.stderr);
        return Err(Error::Io(format!("git ls-remote failed: {}", why.trim())));
    }
    let found = String::from_utf8_lossy(&output.stdout);
    Ok(found.trim_end_matches(['\r', '\n']).to_string())
}

/// Reads an address typed on the command line. A directory is subject to git's
/// `url.<base>.insteadOf` settings, as it is when git uses it, so that a folder
/// inside an `rclone mount` can stand for the remote behind it.
pub fn address(directory: &Path, typed: &str) -> Result<RemoteAddress> {
    let parsed = RemoteAddress::parse(typed)?;
    if !matches!(parsed, RemoteAddress::Mount(_)) {
        return Ok(parsed);
    }
    let written = format!("packvcs::{}", RemoteAddress::absolutize(typed, directory)?);
    match rewritten(directory, &written)? {
        url if url == written => Ok(parsed),
        url => RemoteAddress::parse(&url),
    }
}

/// A remote name takes precedence over reading the argument as an address.
pub fn connector(repository: &str) -> Result<Box<dyn Connector>> {
    let here = current_directory()?;
    let found = match remote_url(&here, repository)? {
        Some(url) if url.starts_with("packvcs::") => RemoteAddress::parse(&url)?,
        Some(url) => {
            return Err(Error::Usage(format!(
                "remote `{repository}` is not a packvcs remote ({url})"
            )));
        }
        None => address(&here, repository)?,
    };
    found.connector()
}

pub fn open(env: &Env, repository: &str) -> Result<Repository> {
    let backend = connector(repository)?.connect(env)?;
    Repository::open(env.clone(), backend)
}
