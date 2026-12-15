//! State carried between the commands of one helper invocation.

use std::fmt::Write as _;

use uuid::Uuid;

use super::background;
use super::listing;
use super::options::{Options, Reply};
use crate::backend::Connector;
use crate::compact::{self, Task};
use crate::env::Env;
use crate::error::{Error, Result};
use crate::fetch::{FetchRequest, fetch};
use crate::gitcli::Git;
use crate::push::{PushReport, RefSpec, push};
use crate::repo::{Guard, RepoView, Repository};

pub(super) struct Session {
    env: Env,
    connector: Box<dyn Connector>,
    remote: String,
    address: String,
    local: Option<Git>,
    options: Options,
    repo: Option<Repository>,
    repo_uuid: Option<Uuid>,
    /// What `list` showed, so that `fetch` reads the same state.
    view: Option<RepoView>,
    compaction_due: bool,
    background_compact: bool,
}

fn parse_refspec(text: &str) -> Result<RefSpec> {
    let (force, rest) = match text.strip_prefix('+') {
        Some(rest) => (true, rest),
        None => (false, text),
    };
    let (source, target) = rest
        .split_once(':')
        .ok_or_else(|| Error::Usage(format!("malformed push request `{text}`")))?;
    Ok(RefSpec {
        force,
        source: (!source.is_empty()).then(|| source.to_string()),
        target: target.to_string(),
    })
}

fn push_reply(results: impl IntoIterator<Item = (String, Option<String>)>) -> String {
    let mut reply = String::new();
    for (target, error) in results {
        match error {
            None => writeln!(reply, "ok {target}"),
            Some(why) => writeln!(reply, "error {target} {}", why.replace('\n', " ")),
        }
        .ok();
    }
    reply.push('\n');
    reply
}

impl Session {
    pub fn new(
        env: Env,
        connector: Box<dyn Connector>,
        remote: String,
        address: String,
        local: Option<Git>,
        background_compact: bool,
    ) -> Self {
        Session {
            env,
            connector,
            remote,
            address,
            local,
            options: Options::default(),
            repo: None,
            repo_uuid: None,
            view: None,
            compaction_due: false,
            background_compact,
        }
    }

    pub fn option(&mut self, rest: &str) -> String {
        let (name, value) = rest.split_once(' ').unwrap_or((rest, ""));
        let reply = self.options.set(name, value);
        self.env
            .reporter
            .show_progress(self.options.show_progress());
        match reply {
            Ok(Reply::Ok) => "ok\n".to_string(),
            Ok(Reply::Unsupported) => "unsupported\n".to_string(),
            Err(e) => format!("error {}\n", e.to_string().replace('\n', " ")),
        }
    }

    fn repository(&mut self) -> Result<&Repository> {
        if self.repo.is_none() {
            let backend = self.connector.connect(&self.env)?;
            let repo = Repository::open(self.env.clone(), backend)?;
            let uuid = repo.config.repo_uuid;
            self.repo_uuid = Some(uuid);
            background::report_prior_failure(&self.env, uuid);
            self.repo = Some(repo);
        }
        self.repo
            .as_ref()
            .ok_or_else(|| Error::Io("no repository session".into()))
    }

    pub fn list(&mut self, for_push: bool) -> Result<String> {
        self.repository()?;
        let Some(repo) = &self.repo else {
            return Err(Error::Io("no repository session".into()));
        };
        let view = repo.view(Guard::Reader)?;
        let show_format = self.options.object_format;
        let reply = listing::render(repo, &view, self.local.as_ref(), for_push, show_format)?;
        self.view = Some(view);
        Ok(reply)
    }

    fn local(&self) -> Result<Git> {
        self.local
            .clone()
            .ok_or_else(|| Error::Usage("this command needs a local git repository".into()))
    }

    pub fn fetch(&mut self, lines: &[String]) -> Result<String> {
        if let Some(refusal) = self.options.fetch_refusal(&self.remote) {
            return Err(Error::Usage(refusal));
        }
        let wants = lines
            .iter()
            .map(|line| line.split(' ').next().unwrap_or_default().parse())
            .collect::<Result<Vec<_>>>()?;
        let local = self.local()?;
        if self.view.is_none() {
            self.list(false)?;
        }
        let (Some(repo), Some(view)) = (&self.repo, &self.view) else {
            return Err(Error::Io("no repository session".into()));
        };
        let request = FetchRequest {
            wants,
            check_connectivity: self.options.check_connectivity,
            strict: false,
            deepen: self.options.deepen.clone(),
            filter: self.options.filter,
            promisor: self.options.promisor,
        };
        let outcome = fetch(repo, view, &local, &request)?;
        let mut reply = String::new();
        if let Some(lock) = &outcome.lock {
            writeln!(reply, "lock {}", lock.display()).ok();
        }
        if outcome.connected {
            reply.push_str("connectivity-ok\n");
        }
        reply.push('\n');
        Ok(reply)
    }

    fn try_push(&mut self, specs: &[RefSpec]) -> Result<PushReport> {
        let local = self.local()?;
        let options = self.options.push.clone();
        push(self.repository()?, &local, specs, &options)
    }

    /// Failures become per-ref errors, which git reports properly.
    pub fn push(&mut self, lines: &[String]) -> Result<String> {
        let specs = lines
            .iter()
            .map(|l| parse_refspec(l))
            .collect::<Result<Vec<_>>>()?;
        self.view = None;
        Ok(match self.try_push(&specs) {
            Ok(report) => {
                self.compaction_due |= report.compaction_due;
                push_reply(report.results)
            }
            Err(error) => {
                self.env.warn(format!("push failed: {error}"));
                push_reply(
                    specs
                        .iter()
                        .map(|s| (s.target.clone(), Some(error.to_string()))),
                )
            }
        })
    }

    /// Closes the session, then compacts if the last push made it due. The push
    /// already succeeded, so failure here is only worth a warning.
    pub fn finish(mut self) {
        self.view = None;
        self.repo = None;
        if !self.compaction_due {
            return;
        }
        if self.background_compact
            && let Some(uuid) = self.repo_uuid
        {
            match background::spawn(&self.env, &self.address, uuid) {
                Ok(()) => {
                    self.env
                        .reporter
                        .status("compacting the repository in the background", true);
                    return;
                }
                Err(error) => {
                    self.env.warn(format!(
                        "could not start background compaction, running in foreground: {error}"
                    ));
                }
            }
        }
        self.env.reporter.status(
            "compacting the repository; your push has already succeeded",
            true,
        );
        let outcome = compact::maintain(
            &self.env,
            self.connector.as_ref(),
            Task::Compact,
            &compact::Options::default(),
        );
        match outcome {
            Ok(_) => {
                if let Some(uuid) = self.repo_uuid {
                    background::clear_failure_log(&self.env.dirs.state, uuid);
                }
            }
            Err(error) => {
                self.env.warn(format!(
                    "the push succeeded, but automatic compaction did not: {error}"
                ));
            }
        }
    }
}
