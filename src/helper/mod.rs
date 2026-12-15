//! The `gitremote-helpers(7)` protocol spoken by `git-remote-packvcs`.

pub(crate) mod background;
mod listing;
mod options;
mod quoting;
mod session;

use std::io::{BufRead, Write};
use std::path::Path;

use self::background::{AutoCompact, BACKGROUND_FLAG};
use self::session::Session;
use crate::backend::url::RemoteAddress;
use crate::env::Env;
use crate::error::{Context, Error, Result};
use crate::gitcli::Git;

const CAPABILITIES: &str = "fetch\npush\noption\nobject-format\ncheck-connectivity\n\n";

/// Serves one invocation of the `git-remote-packvcs` binary, including its
/// detached background-compaction mode.
pub fn serve_cli(
    env: Env,
    arguments: &[String],
    input: &mut dyn BufRead,
    output: &mut dyn Write,
) -> Result<()> {
    if let [flag, address, log] = arguments
        && flag == BACKGROUND_FLAG
    {
        return background::run(env, address, Path::new(log));
    }
    let detached = AutoCompact::from_env() == AutoCompact::Background;
    serve_inner(env, arguments, input, output, detached)
}

/// Serves one invocation: `git-remote-packvcs <remote> <address>`.
/// Runs automatic compaction synchronously so in-process callers do not spawn
/// background copies of the hosting binary.
pub fn serve(
    env: Env,
    arguments: &[String],
    input: &mut dyn BufRead,
    output: &mut dyn Write,
) -> Result<()> {
    serve_inner(env, arguments, input, output, false)
}

fn serve_inner(
    env: Env,
    arguments: &[String],
    input: &mut dyn BufRead,
    output: &mut dyn Write,
    background_compact: bool,
) -> Result<()> {
    let (remote, address) = match arguments {
        [remote, address] => (remote.clone(), address.clone()),
        [address] => (address.clone(), address.clone()),
        _ => {
            return Err(Error::Usage(
                "git runs this helper for addresses like packvcs::<address>".into(),
            ));
        }
    };
    let local = std::env::var_os("GIT_DIR").map(Git::at);
    let connector = RemoteAddress::parse(&address)?.connector()?;
    let mut session = Session::new(env, connector, remote, address, local, background_compact);
    converse(&mut session, input, output)?;
    // Only now, with the push session closed, is it safe to dedupe and compact.
    session.finish();
    Ok(())
}

fn next_line(input: &mut dyn BufRead) -> Result<Option<String>> {
    let mut line = String::new();
    if input.read_line(&mut line).context("reading from git")? == 0 {
        return Ok(None);
    }
    if line.ends_with('\n') {
        line.pop();
    }
    Ok(Some(line))
}

/// The remaining lines of a batch, which a blank line ends.
fn batch(first: &str, verb: &str, input: &mut dyn BufRead) -> Result<Vec<String>> {
    let mut lines = vec![first.to_string()];
    while let Some(line) = next_line(input)? {
        if line.is_empty() {
            break;
        }
        match line.strip_prefix(verb) {
            Some(rest) => lines.push(rest.to_string()),
            None => return Err(Error::Usage(format!("unexpected line in a batch: {line}"))),
        }
    }
    Ok(lines)
}

fn converse(session: &mut Session, input: &mut dyn BufRead, output: &mut dyn Write) -> Result<()> {
    while let Some(line) = next_line(input)? {
        let reply = match line.split_once(' ') {
            None if line.is_empty() => break,
            None if line == "capabilities" => CAPABILITIES.to_string(),
            None if line == "list" => session.list(false)?,
            Some(("list", "for-push")) => session.list(true)?,
            Some(("option", rest)) => session.option(rest),
            Some(("fetch", rest)) => session.fetch(&batch(rest, "fetch ", input)?)?,
            Some(("push", rest)) => session.push(&batch(rest, "push ", input)?)?,
            _ => {
                return Err(Error::Usage(format!(
                    "unsupported command from git: {line}"
                )));
            }
        };
        output
            .write_all(reply.as_bytes())
            .context("replying to git")?;
        output.flush().context("replying to git")?;
    }
    Ok(())
}
