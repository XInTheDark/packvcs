//! The `option` command (SPEC §4.1).

use super::quoting::unquote;
use crate::error::{Error, Result};
use crate::fetch::{Deepen, Filter};
use crate::ids::Oid;
use crate::push::PushOptions;

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Reply {
    Ok,
    Unsupported,
}

#[derive(Debug, Default)]
pub(super) struct Options {
    /// Git asks for progress when its own output is a terminal.
    progress: bool,
    /// `-q`.
    quiet: bool,
    pub check_connectivity: bool,
    pub object_format: bool,
    pub push: PushOptions,
    pub deepen: Deepen,
    pub filter: Filter,
    /// Git is filling a partial clone.
    pub promisor: bool,
    /// What could not be honoured. Git ignores our refusal of it, so any fetch
    /// must abort instead.
    refused: Vec<(String, String, String)>,
}

fn flag(value: &str) -> bool {
    value == "true"
}

/// `<ref>:<expected>`, where an empty or all-zero value means "absent".
fn lease(value: &str) -> Result<(String, Option<Oid>)> {
    let (name, expected) = value
        .rsplit_once(':')
        .ok_or_else(|| Error::Usage(format!("malformed lease `{value}`")))?;
    let absent = expected.bytes().all(|b| b == b'0');
    let expected = if absent {
        None
    } else {
        Some(expected.parse()?)
    };
    Ok((name.to_string(), expected))
}

impl Options {
    pub fn set(&mut self, name: &str, value: &str) -> Result<Reply> {
        match name {
            "verbosity" => self.quiet = value == "0",
            "progress" => self.progress = flag(value),
            "cloning" | "followtags" | "force-if-includes" => {}
            "object-format" => self.object_format = true,
            "check-connectivity" => self.check_connectivity = flag(value),
            "atomic" => self.push.atomic = flag(value),
            "force" => self.push.force = flag(value),
            "dry-run" => self.push.dry_run = flag(value),
            "cas" => {
                let (name, expected) = lease(&unquote(value)?)?;
                self.push.leases.insert(name, expected);
            }
            "push-option" => self.push.push_options.push(unquote(value)?),
            // Git sends zero and false to follow tags after a deeper fetch.
            "depth" => match value.parse::<u32>() {
                Ok(depth) => self.deepen.depth = (depth > 0).then_some(depth),
                Err(_) => return Ok(self.refuse(name, value, "not a number of commits")),
            },
            "deepen-relative" => self.deepen.relative = flag(value),
            "deepen-since" => self.deepen.since = Some(value.to_string()),
            "deepen-not" => self.deepen.exclude.push(value.to_string()),
            // Only matters when the remote is itself shallow, which ours never
            // is.
            "update-shallow" | "no-dependents" => {}
            "filter" => match Filter::parse(value) {
                Ok(filter) => self.filter = filter,
                Err(e) => return Ok(self.refuse(name, value, &e.to_string())),
            },
            "from-promisor" => self.promisor = value != "false",
            _ => return Ok(Reply::Unsupported),
        }
        Ok(Reply::Ok)
    }

    pub fn show_progress(&self) -> bool {
        self.progress && !self.quiet
    }

    /// Git repeats some options within one session.
    fn refuse(&mut self, name: &str, value: &str, why: &str) -> Reply {
        let request = (name.to_string(), value.to_string(), why.to_string());
        if !self.refused.contains(&request) {
            self.refused.push(request);
        }
        Reply::Unsupported
    }

    /// Why a fetch must not proceed, with how to undo what git already wrote.
    pub fn fetch_refusal(&self, remote: &str) -> Option<String> {
        if self.refused.is_empty() {
            return None;
        }
        let why: Vec<String> = self
            .refused
            .iter()
            .map(|(name, value, why)| format!("{name}={value}: {why}"))
            .collect();
        let mut message = why.join("\n");
        if self.refused.iter().any(|(name, _, _)| name == "filter") {
            message.push_str(&format!(
                "\nIn an existing repository git has already recorded the filter; remove it with:\n  \
                 git config --unset remote.{remote}.promisor\n  \
                 git config --unset remote.{remote}.partialclonefilter"
            ));
        }
        Some(message)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(options: &mut Options, name: &str, value: &str) -> Reply {
        options.set(name, value).unwrap()
    }

    #[test]
    fn depth_zero_and_relative_false_reset_deepening() {
        let mut options = Options::default();
        assert_eq!(set(&mut options, "depth", "3"), Reply::Ok);
        assert_eq!(set(&mut options, "deepen-relative", "true"), Reply::Ok);
        assert_eq!(options.deepen.depth, Some(3));
        assert!(options.deepen.relative);
        assert_eq!(set(&mut options, "depth", "0"), Reply::Ok);
        assert_eq!(set(&mut options, "deepen-relative", "false"), Reply::Ok);
        assert!(options.deepen.is_none() && !options.deepen.relative);
        assert!(options.fetch_refusal("origin").is_none());
    }

    #[test]
    fn partial_clone_options_are_accepted() {
        let mut options = Options::default();
        assert_eq!(set(&mut options, "filter", "blob:none"), Reply::Ok);
        assert_eq!(set(&mut options, "from-promisor", "1"), Reply::Ok);
        assert!(options.promisor && options.filter.omits_all_blobs());
        assert_eq!(set(&mut options, "deepen-since", "2 weeks ago"), Reply::Ok);
        assert_eq!(set(&mut options, "deepen-not", "v1"), Reply::Ok);
        assert_eq!(options.deepen.exclude, ["v1"]);
    }

    #[test]
    fn a_refused_filter_comes_with_cleanup_instructions() {
        let mut options = Options::default();
        assert_eq!(set(&mut options, "filter", "tree:2"), Reply::Unsupported);
        set(&mut options, "filter", "tree:2");
        let message = options.fetch_refusal("up").unwrap();
        assert_eq!(message.matches("filter=tree:2").count(), 1);
        assert!(message.contains("git config --unset remote.up.promisor"));
        assert!(message.contains("git config --unset remote.up.partialclonefilter"));
    }

    #[test]
    fn leases_are_unquoted_and_zero_means_absent() {
        let mut options = Options::default();
        let zero = "0".repeat(40);
        set(
            &mut options,
            "cas",
            &format!("\"refs/heads/caf\\303\\251:{zero}\""),
        );
        let one = "1".repeat(40);
        set(&mut options, "cas", &format!("refs/heads/main:{one}"));
        assert_eq!(options.push.leases["refs/heads/café"], None);
        assert_eq!(
            options.push.leases["refs/heads/main"],
            Some(one.parse().unwrap())
        );
    }

    #[test]
    fn signing_and_unknown_options_are_unsupported() {
        let mut options = Options::default();
        for name in ["pushcert", "signed", "mystery"] {
            assert_eq!(
                set(&mut options, name, "true"),
                Reply::Unsupported,
                "{name}"
            );
        }
        assert!(options.fetch_refusal("origin").is_none());
    }
}
