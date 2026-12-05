//! The `option` command (SPEC §4.1).

use super::quoting::unquote;
use crate::error::{Error, Result};
use crate::ids::Oid;
use crate::push::PushOptions;

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Reply {
    Ok,
    Unsupported,
}

#[derive(Debug, Default)]
pub(super) struct Options {
    pub check_connectivity: bool,
    pub object_format: bool,
    pub push: PushOptions,
    /// Shallow or partial features git asked for. Git ignores our refusal, so
    /// any fetch must abort instead.
    pub refused: Vec<(String, String)>,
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
            "verbosity" | "progress" | "cloning" | "followtags" | "force-if-includes" => {}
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
            // Git sends both to follow tags during an ordinary fetch.
            "depth" if value == "0" => {}
            "deepen-relative" | "update-shallow" if value == "false" => {}
            "depth" | "deepen-since" | "deepen-not" | "deepen-relative" | "update-shallow"
            | "filter" => {
                self.refuse(name, value);
                return Ok(Reply::Unsupported);
            }
            _ => return Ok(Reply::Unsupported),
        }
        Ok(Reply::Ok)
    }

    /// Git repeats some options within one session.
    fn refuse(&mut self, name: &str, value: &str) {
        let request = (name.to_string(), value.to_string());
        if !self.refused.contains(&request) {
            self.refused.push(request);
        }
    }

    /// Why a fetch must not proceed, with how to undo what git already wrote.
    pub fn fetch_refusal(&self, remote: &str) -> Option<String> {
        if self.refused.is_empty() {
            return None;
        }
        let asked: Vec<String> = self
            .refused
            .iter()
            .map(|(name, value)| format!("{name}={value}"))
            .collect();
        let mut message = format!(
            "packvcs does not support shallow or partial fetches (requested {})",
            asked.join(", ")
        );
        if self.refused.iter().any(|(name, _)| name == "filter") {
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
    fn depth_zero_is_accepted_without_clearing_an_earlier_refusal() {
        let mut options = Options::default();
        assert_eq!(set(&mut options, "depth", "0"), Reply::Ok);
        assert_eq!(set(&mut options, "deepen-relative", "false"), Reply::Ok);
        assert!(options.fetch_refusal("origin").is_none());
        assert_eq!(set(&mut options, "depth", "1"), Reply::Unsupported);
        assert_eq!(set(&mut options, "depth", "0"), Reply::Ok);
        assert!(options.fetch_refusal("origin").unwrap().contains("depth=1"));
    }

    #[test]
    fn a_refused_filter_comes_with_cleanup_instructions() {
        let mut options = Options::default();
        assert_eq!(set(&mut options, "filter", "blob:none"), Reply::Unsupported);
        let message = options.fetch_refusal("up").unwrap();
        assert!(message.contains("git config --unset remote.up.promisor"));
        assert!(message.contains("git config --unset remote.up.partialclonefilter"));
    }

    #[test]
    fn a_repeated_refusal_is_reported_once() {
        let mut options = Options::default();
        set(&mut options, "filter", "blob:none");
        set(&mut options, "filter", "blob:none");
        let message = options.fetch_refusal("up").unwrap();
        assert_eq!(message.matches("filter=blob:none").count(), 1);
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
    fn signing_promisor_and_unknown_options_are_unsupported() {
        let mut options = Options::default();
        for name in [
            "pushcert",
            "signed",
            "from-promisor",
            "no-dependents",
            "mystery",
        ] {
            assert_eq!(
                set(&mut options, name, "true"),
                Reply::Unsupported,
                "{name}"
            );
        }
        assert!(options.fetch_refusal("origin").is_none());
    }
}
