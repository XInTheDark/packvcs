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

/// A remote name takes precedence over reading the argument as an address.
pub fn connector(repository: &str) -> Result<Box<dyn Connector>> {
    let url = match remote_url(&current_directory()?, repository)? {
        Some(url) if url.starts_with("packvcs::") => url,
        Some(url) => {
            return Err(Error::Usage(format!(
                "remote `{repository}` is not a packvcs remote ({url})"
            )));
        }
        None => repository.to_string(),
    };
    RemoteAddress::parse(&url)?.connector()
}

pub fn open(env: &Env, repository: &str) -> Result<Repository> {
    let backend = connector(repository)?.connect(env)?;
    Repository::open(env.clone(), backend)
}
