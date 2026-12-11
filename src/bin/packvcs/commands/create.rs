//! `init`, `clone` and `setup-remote`.

use std::path::{Path, PathBuf};

use packvcs::backend::url::RemoteAddress;
use packvcs::env::Env;
use packvcs::gitcli::plain_command;
use packvcs::meta::CdcConfig;
use packvcs::repo::{InitOptions, init as create_repository};
use packvcs::{Error, Result};

use crate::cli::{Chunking, Init};
use crate::target::{address, current_directory, remote_url};

const CONFLICT_REFSPEC: &str = "+refs/packvcs/conflicts/*:refs/packvcs/conflicts/*";

fn chunking(arguments: &Chunking) -> Result<CdcConfig> {
    let mut cdc = CdcConfig::default();
    let chunk = |value: Option<u64>, default: u32| match value {
        None => Ok(default),
        Some(v) => u32::try_from(v).map_err(|_| Error::Usage("chunk size is too large".into())),
    };
    cdc.min_blob_size = arguments.cdc_min_blob.unwrap_or(cdc.min_blob_size);
    cdc.min_chunk_size = chunk(arguments.cdc_min_chunk, cdc.min_chunk_size)?;
    cdc.avg_chunk_size = chunk(arguments.cdc_avg_chunk, cdc.avg_chunk_size)?;
    cdc.max_chunk_size = chunk(arguments.cdc_max_chunk, cdc.max_chunk_size)?;
    cdc.normalization = arguments.cdc_normalization.unwrap_or(cdc.normalization);
    cdc.hard_text_ceiling = arguments.cdc_text_ceiling.unwrap_or(cdc.hard_text_ceiling);
    Ok(cdc)
}

pub fn init(env: &Env, arguments: &Init) -> Result<()> {
    // Others may write to a folder through a mount, even if git's settings send
    // this machine to the remote behind it.
    let folder = matches!(
        RemoteAddress::parse(&arguments.repository)?,
        RemoteAddress::Mount(_)
    );
    let options = InitOptions {
        object_format: arguments.object_format.parse()?,
        initial_branch: arguments.initial_branch.clone(),
        compactors: arguments.designated_compactors.clone(),
        mixed_clients: arguments.mixed_clients || folder,
        grace_seconds: arguments.grace,
        cdc: chunking(&arguments.chunking)?,
        unsafe_grace: arguments.force_unsafe_grace,
    };
    let connector = address(&current_directory()?, &arguments.repository)?.connector()?;
    let done = create_repository(env, connector.connect(env)?, &options)?;
    let uuid = done.repository.config.repo_uuid;
    if done.created {
        println!("created repository {uuid} at {}", connector.describe());
        println!("this installation is {}", env.client_id);
    } else {
        println!(
            "repository {uuid} already exists at {}; nothing changed",
            connector.describe()
        );
    }
    Ok(())
}

/// Runs git for the user: with their language, and free to fetch what a
/// partial clone left behind.
fn git(directory: &Path, args: &[&str]) -> Result<()> {
    let mut command = plain_command();
    for variable in ["LC_ALL", "GIT_NO_LAZY_FETCH", "GIT_NO_REPLACE_OBJECTS"] {
        command.env_remove(variable);
    }
    let status = command
        .current_dir(directory)
        .args(args)
        .status()
        .map_err(|e| Error::Io(format!("cannot run git: {e}")))?;
    if !status.success() {
        return Err(Error::Io(format!(
            "git {} failed",
            args.first().unwrap_or(&"")
        )));
    }
    Ok(())
}

/// The git URL for an address, with directories made absolute.
fn git_url(repository: &str, base: &Path) -> Result<String> {
    Ok(format!(
        "packvcs::{}",
        RemoteAddress::absolutize(repository, base)?
    ))
}

fn add_conflict_refspec(directory: &Path, remote: &str) -> Result<()> {
    let key = format!("remote.{remote}.fetch");
    let output = plain_command()
        .current_dir(directory)
        .args(["config", "--get-all", &key])
        .output()
        .map_err(|e| Error::Io(format!("cannot run git: {e}")))?;
    let present = String::from_utf8_lossy(&output.stdout)
        .lines()
        .any(|line| line == CONFLICT_REFSPEC);
    if present {
        return Ok(());
    }
    git(directory, &["config", "--add", &key, CONFLICT_REFSPEC])
}

pub fn setup_remote(name: &str, repository: &str) -> Result<()> {
    let here = current_directory()?;
    let url = git_url(repository, &here)?;
    match remote_url(&here, name)? {
        Some(_) => git(&here, &["remote", "set-url", "--", name, &url])?,
        None => git(&here, &["remote", "add", "--", name, &url])?,
    }
    add_conflict_refspec(&here, name)?;
    println!("remote `{name}` now points at {url}");
    Ok(())
}

/// The last component of the address, as `git clone` would name the directory.
fn directory_name(repository: &str) -> Result<String> {
    let trimmed = repository.trim_end_matches(['/', ':']);
    let last = trimmed.rsplit(['/', ':', '#']).next().unwrap_or("");
    let name = last.strip_suffix(".git").unwrap_or(last);
    if name.is_empty() || name == "." || name == ".." {
        return Err(Error::Usage("name the directory to clone into".into()));
    }
    Ok(name.to_string())
}

/// The options among `git clone`'s that also bound a later fetch.
fn shallow_options(options: &[String]) -> Vec<&str> {
    let bounds = ["--depth", "--shallow-since", "--shallow-exclude"];
    let mut kept = Vec::new();
    let mut rest = options.iter();
    while let Some(option) = rest.next() {
        let name = option.split('=').next().unwrap_or_default();
        if bounds.contains(&name) {
            kept.push(option.as_str());
            if name == option {
                kept.extend(rest.next().map(String::as_str));
            }
        }
    }
    kept
}

pub fn clone(repository: &str, directory: Option<PathBuf>, options: &[String]) -> Result<()> {
    let here = current_directory()?;
    let url = git_url(repository, &here)?;
    let directory = match directory {
        Some(directory) => directory,
        None => PathBuf::from(directory_name(repository)?),
    };
    let Some(target) = directory.to_str() else {
        return Err(Error::Usage("the directory name is not valid UTF-8".into()));
    };
    let mut arguments = vec!["clone"];
    arguments.extend(options.iter().map(String::as_str));
    arguments.extend(["--", &url, target]);
    git(&here, &arguments)?;
    let cloned = here.join(&directory);
    add_conflict_refspec(&cloned, "origin")?;
    let mut arguments = vec!["fetch", "--quiet"];
    arguments.extend(shallow_options(options));
    arguments.push("origin");
    git(&cloned, &arguments)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shallow_clone_keeps_its_later_fetch_shallow() {
        let options = ["--depth", "1", "-b", "dev", "--shallow-exclude=v1"].map(String::from);
        assert_eq!(
            shallow_options(&options),
            ["--depth", "1", "--shallow-exclude=v1"]
        );
    }
}
