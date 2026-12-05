//! Running the real `git` and `git-remote-packvcs` against the simulator.

use std::ffi::OsString;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;

use super::work::Scratch;
use crate::clock::Clock;
use crate::env::Dirs;
use crate::error::{Error, Result};
use crate::push::{PushOptions, PushReport};
use crate::testing::sim::{CLOCK_VARIABLE, SimServer};

pub struct GitDriver {
    pub server: SimServer,
    /// Where the built `git-remote-packvcs` is.
    pub binaries: PathBuf,
}

/// How one client's processes reach the simulator.
#[derive(Clone)]
pub struct GitRemote {
    pub driver: Arc<GitDriver>,
    pub url: String,
    pub dirs: Dirs,
    pub clock: Arc<dyn Clock>,
}

pub const REFSPECS: [&str; 3] = [
    "+refs/heads/*:refs/remotes/origin/*",
    "+refs/tags/*:refs/tags/*",
    "+refs/packvcs/conflicts/*:refs/packvcs/conflicts/*",
];

impl GitRemote {
    /// Gives `command` this client's identity and the simulator's time.
    pub fn equip(&self, command: &mut Command) {
        let mut path = OsString::from(&self.driver.binaries);
        if let Some(rest) = std::env::var_os("PATH") {
            path.push(":");
            path.push(rest);
        }
        command
            .env("PATH", path)
            .env("PACKVCS_STATE_DIR", &self.dirs.state)
            .env("PACKVCS_CONFIG_DIR", &self.dirs.config)
            .env("PACKVCS_CACHE_DIR", &self.dirs.cache)
            .env(CLOCK_VARIABLE, self.clock.now().to_string());
    }

    pub fn command(&self, work: &Scratch) -> Command {
        let mut command = work.command();
        self.equip(&mut command);
        command
    }

    pub fn push(
        &self,
        work: &Scratch,
        specs: &[&str],
        options: &PushOptions,
    ) -> Result<PushReport> {
        let mut command = self.command(work);
        command.args(["push", "--porcelain"]);
        command.args(flags(options)).arg("origin").args(specs);
        let output = command.output()?;
        let results = parse_porcelain(&String::from_utf8_lossy(&output.stdout));
        if results.is_empty() {
            return Err(Error::Io(format!(
                "git push reported nothing: {}",
                String::from_utf8_lossy(&output.stderr)
            )));
        }
        Ok(PushReport {
            results,
            ..PushReport::default()
        })
    }

    pub fn fetch(&self, work: &Scratch) -> Result<()> {
        let output = self
            .command(work)
            .args(["fetch", "--quiet", "--no-tags", "origin"])
            .args(REFSPECS)
            .output()?;
        if !output.status.success() {
            return Err(Error::Io(
                String::from_utf8_lossy(&output.stderr).into_owned(),
            ));
        }
        Ok(())
    }
}

fn flags(options: &PushOptions) -> Vec<String> {
    let mut flags = Vec::new();
    for (set, flag) in [
        (options.atomic, "--atomic"),
        (options.dry_run, "--dry-run"),
        (options.force, "--force"),
    ] {
        if set {
            flags.push(flag.to_string());
        }
    }
    for (name, expected) in &options.leases {
        let value = expected.map(|o| o.to_string()).unwrap_or_default();
        flags.push(format!("--force-with-lease={name}:{value}"));
    }
    flags.extend(
        options
            .push_options
            .iter()
            .map(|o| format!("--push-option={o}")),
    );
    flags
}

/// `<flag>\t<from>:<to>\t<summary> (<reason>)` lines.
fn parse_porcelain(text: &str) -> Vec<(String, Option<String>)> {
    text.lines()
        .filter_map(|line| {
            let mut fields = line.split('\t');
            let (flag, refs, summary) = (fields.next()?, fields.next()?, fields.next()?);
            let target = refs.rsplit_once(':')?.1.to_string();
            let reason = (flag == "!").then(|| {
                let inner = summary
                    .rsplit_once(" (")
                    .and_then(|(_, rest)| rest.strip_suffix(')'));
                // Git words its own refusal slightly differently.
                inner
                    .unwrap_or(summary)
                    .replace("non-fast-forward", "non-fast forward")
            });
            Some((target, reason))
        })
        .collect()
}
