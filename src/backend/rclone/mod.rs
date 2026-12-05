//! Direct access to a remote through `rclone rcd` (SPEC §1.2).

mod dedupe;
pub mod http;
mod process;
pub mod rc;
mod session;
pub mod time;
pub mod vfs;

pub use dedupe::CliDedupe;
pub use process::rclone_command;
pub use session::RcloneBackend;

use serde_json::{Value, json};

use self::http::{Endpoint, HttpClient};
use self::rc::RcClient;
use super::lock;
use super::{Backend, Connector, DuplicateAdmin};
use crate::env::Env;
use crate::error::{Error, Result};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RcloneTarget {
    /// A daemon started for the session.
    Spawned { fs: String },
    /// A daemon the user already runs.
    External { endpoint: Endpoint, fs: String },
}

pub struct RcloneConnector {
    pub target: RcloneTarget,
}

impl Connector for RcloneConnector {
    fn connect(&self, env: &Env) -> Result<Box<dyn Backend>> {
        let lock = lock::shared(&env.dirs.state)?;
        let (daemon, client, fs) = match &self.target {
            RcloneTarget::Spawned { fs } => {
                let (daemon, client) = process::Daemon::start()?;
                (Some(daemon), client, fs.clone())
            }
            RcloneTarget::External { endpoint, fs } => {
                let client = RcClient {
                    http: HttpClient {
                        endpoint: endpoint.clone(),
                        credentials: vfs::credentials_from_env(),
                    },
                };
                refuse_metadata_daemon(&client)?;
                (None, client, fs.clone())
            }
        };
        Ok(Box::new(RcloneBackend::new(client, fs, daemon, lock, env)))
    }

    fn duplicate_admin(&self) -> Result<Option<Box<dyn DuplicateAdmin>>> {
        // An external daemon may use another configuration than the local CLI.
        Ok(match &self.target {
            RcloneTarget::Spawned { fs } => Some(Box::new(CliDedupe { fs: fs.clone() })),
            RcloneTarget::External { .. } => None,
        })
    }

    fn describe(&self) -> String {
        match &self.target {
            RcloneTarget::Spawned { fs } | RcloneTarget::External { fs, .. } => fs.clone(),
        }
    }
}

/// `--metadata` makes uploads set creation times, which breaks the clock check.
fn refuse_metadata_daemon(client: &RcClient) -> Result<()> {
    let options = client.call("options/get", json!({}))?;
    let enabled = options
        .pointer("/main/Metadata")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if enabled {
        return Err(Error::Usage(
            "the rclone daemon runs with --metadata/-M; restart it without that flag".into(),
        ));
    }
    Ok(())
}

/// Appends a path to an `rclone` file system string.
pub fn join(fs: &str, path: &str) -> String {
    if fs.ends_with(':') || fs.ends_with('/') {
        format!("{fs}{path}")
    } else {
        format!("{fs}/{path}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn joining_respects_remote_roots() {
        assert_eq!(join("drive:", "packs"), "drive:packs");
        assert_eq!(join("drive:repo", "packs"), "drive:repo/packs");
        assert_eq!(join("/tmp/x/", "packs"), "/tmp/x/packs");
    }
}
