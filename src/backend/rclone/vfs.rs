//! Asking a user-run `rclone mount` to drop its stale directory cache through
//! `PACKVCS_VFS_RC_URL` (SPEC §1.2).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::json;

use super::http::{Credentials, Endpoint, HttpClient, percent_decode};
use super::rc::RcClient;
use crate::env::{Env, Reporter};
use crate::error::{Error, Result};

pub const ENV_URL: &str = "PACKVCS_VFS_RC_URL";

pub struct VfsRefresh {
    client: RcClient,
    reporter: Arc<dyn Reporter>,
}

impl VfsRefresh {
    pub fn from_process_env(env: &Env) -> Result<Option<Self>> {
        let Ok(url) = std::env::var(ENV_URL) else {
            return Ok(None);
        };
        Ok(Some(VfsRefresh {
            client: RcClient {
                http: parse_url(&url)?,
            },
            reporter: env.reporter.clone(),
        }))
    }

    /// Best effort: a failed refresh leaves the listing as stale as before.
    pub fn refresh(&self, directory: &Path) {
        let mut params = json!({ "recursive": "true" });
        if let Some(relative) = path_within_mount(directory) {
            params["dir"] = json!(relative);
        }
        if let Err(e) = self.client.call("vfs/refresh", params) {
            let e = Error::from(e);
            self.reporter.warn(&format!(
                "could not refresh the mount's directory cache: {e}"
            ));
        }
    }
}

fn parse_url(url: &str) -> Result<HttpClient> {
    if let Some(path) = url.strip_prefix("unix://") {
        return Ok(HttpClient {
            endpoint: Endpoint::Unix(PathBuf::from(path)),
            credentials: credentials_from_env(),
        });
    }
    let rest = url
        .strip_prefix("http://")
        .ok_or_else(|| Error::Usage(format!("{ENV_URL} must start with http:// or unix://")))?;
    let authority = rest.split('/').next().unwrap_or_default();
    let (user_info, address) = match authority.rsplit_once('@') {
        Some((info, address)) => (Some(info), address),
        None => (None, authority),
    };
    let credentials = match user_info.and_then(|info| info.split_once(':')) {
        Some((user, pass)) => Some(Credentials {
            user: percent_decode(user)?,
            pass: percent_decode(pass)?,
        }),
        None => credentials_from_env(),
    };
    Ok(HttpClient {
        endpoint: Endpoint::Tcp(address.to_string()),
        credentials,
    })
}

pub fn credentials_from_env() -> Option<Credentials> {
    Some(Credentials {
        user: std::env::var("RCLONE_RC_USER").ok()?,
        pass: std::env::var("RCLONE_RC_PASS").ok()?,
    })
}

/// The directory relative to the root of the file system it is mounted on.
fn path_within_mount(directory: &Path) -> Option<String> {
    let directory = directory.canonicalize().ok()?;
    let device = device_of(&directory)?;
    let mut root = directory.as_path();
    while let Some(parent) = root.parent() {
        if device_of(parent) != Some(device) {
            break;
        }
        root = parent;
    }
    let relative = directory.strip_prefix(root).ok()?.to_str()?;
    (!relative.is_empty()).then(|| relative.to_string())
}

#[cfg(unix)]
fn device_of(path: &Path) -> Option<u64> {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(path).ok().map(|m| m.dev())
}

#[cfg(not(unix))]
fn device_of(_path: &Path) -> Option<u64> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_with_credentials_are_understood() {
        let client = parse_url("http://me:p%40ss@127.0.0.1:5572/").unwrap();
        assert_eq!(client.endpoint, Endpoint::Tcp("127.0.0.1:5572".into()));
        assert_eq!(client.credentials.unwrap().pass, "p@ss");
        assert!(parse_url("ftp://x").is_err());
    }
}
