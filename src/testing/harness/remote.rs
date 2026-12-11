//! What a client does against the remote, as the helper and CLI would.

use std::collections::BTreeMap;

use super::Client;
use crate::compact::{self, Options, Report, Task};
use crate::error::Result;
use crate::fetch::{FetchOutcome, FetchRequest, fetch};
use crate::ids::Oid;
use crate::push::{PushOptions, PushReport, RefSpec, push};
use crate::repo::{Guard, Repository};
use crate::state::eval::RefState;

/// `[+]<source>:<target>`; an empty source deletes.
pub fn refspec(text: &str) -> RefSpec {
    let (force, rest) = match text.strip_prefix('+') {
        Some(rest) => (true, rest),
        None => (false, text),
    };
    let (source, target) = rest.split_once(':').expect("source:target");
    RefSpec {
        force,
        source: (!source.is_empty()).then(|| source.to_string()),
        target: target.to_string(),
    }
}

/// Where a fetched remote ref lands in the working repository.
fn local_name(remote: &str) -> String {
    match remote.strip_prefix("refs/heads/") {
        Some(branch) => format!("refs/remotes/origin/{branch}"),
        None => remote.to_string(),
    }
}

impl Client {
    pub fn open(&self) -> Result<Repository> {
        let backend = self.connector.connect(&self.env)?;
        Repository::open(self.env.clone(), backend)
    }

    pub fn push(&self, specs: &[&str]) -> Result<PushReport> {
        self.push_with(specs, &PushOptions::default())
    }

    pub fn push_with(&self, specs: &[&str], options: &PushOptions) -> Result<PushReport> {
        #[cfg(unix)]
        if let Some(remote) = &self.remote {
            return remote.push(&self.work, specs, options);
        }
        let specs: Vec<RefSpec> = specs.iter().map(|s| refspec(s)).collect();
        push(&self.open()?, &self.work.repo(), &specs, options)
    }

    /// Pushes and expects every ref to be accepted.
    pub fn publish(&self, specs: &[&str]) -> PushReport {
        let report = self.push(specs).expect("push");
        assert!(report.all_accepted(), "rejected: {:?}", report.results);
        report
    }

    /// The refs and conflicts any reader resolves now.
    pub fn state(&self) -> Result<RefState> {
        Ok(self.open()?.view(Guard::Reader)?.resolution.state)
    }

    pub fn remote_refs(&self) -> BTreeMap<String, Oid> {
        let state = self.state().expect("remote state");
        let mut refs = state.refs;
        refs.extend(state.conflicts.into_iter().map(|(name, c)| (name, c.oid)));
        refs
    }

    /// Fetches every remote ref, then drops the `.keep` file as git does.
    pub fn fetch(&self) -> Result<FetchOutcome> {
        #[cfg(unix)]
        if let Some(remote) = &self.remote {
            return remote.fetch(&self.work).map(|()| FetchOutcome::default());
        }
        let repo = self.open()?;
        let view = repo.view(Guard::Reader)?;
        let state = view.state();
        let mut refs = state.refs.clone();
        refs.extend(state.conflicts.iter().map(|(n, c)| (n.clone(), c.oid)));
        let request = FetchRequest {
            wants: refs.values().copied().collect(),
            check_connectivity: true,
            ..FetchRequest::default()
        };
        if request.wants.is_empty() {
            return Ok(FetchOutcome::default());
        }
        let outcome = fetch(&repo, &view, &self.work.repo(), &request)?;
        // A fetch that succeeds must leave nothing the wanted tips need behind.
        assert!(outcome.connected, "the fetch left history incomplete");
        for (name, oid) in &refs {
            self.work
                .git(&["update-ref", &local_name(name), &oid.to_string()]);
        }
        if let Some(lock) = &outcome.lock {
            std::fs::remove_file(lock)?;
        }
        Ok(outcome)
    }

    pub fn maintain(&self, task: Task, options: &Options) -> Result<Report> {
        compact::maintain(&self.env, self.connector.as_ref(), task, options)
    }

    pub fn compact(&self) -> Result<Report> {
        self.maintain(Task::Compact, &Options::default())
    }

    pub fn gc(&self) -> Result<Report> {
        self.maintain(Task::Gc, &Options::default())
    }
}
