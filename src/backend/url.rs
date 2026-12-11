//! Repository addresses.
//!
//! | Form | Transport |
//! | :--- | :--- |
//! | `rclone://<remote>:<path>` | session `rclone rcd` |
//! | `rclone-rc://<host:port>/<remote>:<path>` | an `rcd` you already run |
//! | `rclone-rc://%2Fpath%2Fto.sock/<remote>:<path>` | the same over a Unix socket |
//! | `file:///path` or a bare path | mounted directory |
//!
//! Git users write them after `packvcs::`.

use std::path::{Component, Path, PathBuf};

use super::Connector;
use super::mount::MountConnector;
use super::rclone::http::{Endpoint, percent_decode};
use super::rclone::{RcloneConnector, RcloneTarget};
use crate::error::{Error, Result};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RemoteAddress {
    Mount(PathBuf),
    Rclone(RcloneTarget),
    #[cfg(all(unix, feature = "test-sim"))]
    Sim(String),
}

impl RemoteAddress {
    pub fn parse(url: &str) -> Result<Self> {
        let url = url.strip_prefix("packvcs::").unwrap_or(url);
        if url.is_empty() {
            return Err(Error::Usage("the repository address is empty".into()));
        }
        if let Some(fs) = url.strip_prefix("rclone://") {
            return non_empty(fs, url)
                .map(|fs| RemoteAddress::Rclone(RcloneTarget::Spawned { fs }));
        }
        if let Some(rest) = url.strip_prefix("rclone-rc://") {
            return external(rest, url);
        }
        if let Some(path) = url.strip_prefix("file://") {
            return non_empty(&percent_decode(path)?, url)
                .map(|p| RemoteAddress::Mount(PathBuf::from(p)));
        }
        #[cfg(all(unix, feature = "test-sim"))]
        if let Some(rest) = url.strip_prefix("sim://") {
            return non_empty(rest, url).map(RemoteAddress::Sim);
        }
        if url.contains("://") {
            return Err(Error::Usage(format!(
                "unsupported address `{url}`; use packvcs::rclone://<remote>:<path> or a directory"
            )));
        }
        Ok(RemoteAddress::Mount(PathBuf::from(url)))
    }

    /// Spells a directory address as one absolute path, so a stored remote URL
    /// keeps working from any directory and matches git's
    /// `url.<base>.insteadOf` settings. Other addresses are unchanged.
    pub fn absolutize(url: &str, base: &Path) -> Result<String> {
        match RemoteAddress::parse(url)? {
            RemoteAddress::Mount(path) => Ok(plain_path(&base.join(path)).display().to_string()),
            _ => Ok(url.strip_prefix("packvcs::").unwrap_or(url).to_string()),
        }
    }

    pub fn connector(&self) -> Result<Box<dyn Connector>> {
        Ok(match self {
            RemoteAddress::Mount(path) => Box::new(MountConnector { root: path.clone() }),
            RemoteAddress::Rclone(target) => Box::new(RcloneConnector {
                target: target.clone(),
            }),
            #[cfg(all(unix, feature = "test-sim"))]
            RemoteAddress::Sim(rest) => Box::new(crate::testing::sim::SimConnector::parse(rest)?),
        })
    }
}

/// `path` without the `.` and `..` that settings and remote paths would take
/// literally. A `..` after a symlink stays, since it leads somewhere else.
fn plain_path(path: &Path) -> PathBuf {
    let mut plain = PathBuf::new();
    for part in path.components() {
        let in_directory = matches!(plain.components().next_back(), Some(Component::Normal(_)));
        match part {
            Component::CurDir => {}
            Component::ParentDir if in_directory && !plain.is_symlink() => {
                plain.pop();
            }
            part => plain.push(part),
        }
    }
    plain
}

fn non_empty(value: &str, url: &str) -> Result<String> {
    if value.is_empty() {
        return Err(Error::Usage(format!("`{url}` names no repository")));
    }
    Ok(value.to_string())
}

fn external(rest: &str, url: &str) -> Result<RemoteAddress> {
    let (authority, fs) = rest
        .split_once('/')
        .ok_or_else(|| Error::Usage(format!("`{url}` needs <endpoint>/<remote>:<path>")))?;
    let authority = percent_decode(authority)?;
    let endpoint = if authority.starts_with('/') {
        Endpoint::Unix(PathBuf::from(authority))
    } else {
        Endpoint::Tcp(non_empty(&authority, url)?)
    };
    Ok(RemoteAddress::Rclone(RcloneTarget::External {
        endpoint,
        fs: non_empty(fs, url)?,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_documented_form_parses() {
        let parse = |u| RemoteAddress::parse(u).unwrap();
        assert_eq!(
            parse("packvcs::rclone://drive:a/b"),
            RemoteAddress::Rclone(RcloneTarget::Spawned {
                fs: "drive:a/b".into()
            })
        );
        assert_eq!(
            parse("rclone-rc://127.0.0.1:5572/drive:a"),
            RemoteAddress::Rclone(RcloneTarget::External {
                endpoint: Endpoint::Tcp("127.0.0.1:5572".into()),
                fs: "drive:a".into()
            })
        );
        assert_eq!(
            parse("rclone-rc://%2Ftmp%2Frc.sock/drive:"),
            RemoteAddress::Rclone(RcloneTarget::External {
                endpoint: Endpoint::Unix("/tmp/rc.sock".into()),
                fs: "drive:".into()
            })
        );
        assert_eq!(parse("file:///a%20b"), RemoteAddress::Mount("/a b".into()));
        assert_eq!(
            parse("/mnt/drive/repo"),
            RemoteAddress::Mount("/mnt/drive/repo".into())
        );
    }

    #[test]
    fn bad_addresses_are_usage_errors() {
        for url in [
            "",
            "rclone://",
            "https://x",
            "rclone-rc://host",
            "packvcs://x",
        ] {
            assert_eq!(
                RemoteAddress::parse(url).unwrap_err().exit_code(),
                2,
                "{url}"
            );
        }
    }

    #[test]
    fn relative_directories_are_made_absolute() {
        let base = Path::new("/work");
        let spelled = |url| RemoteAddress::absolutize(url, base).unwrap();
        assert_eq!(spelled("repo"), "/work/repo");
        assert_eq!(spelled("./a/../repo/"), "/work/repo");
        assert_eq!(spelled("packvcs::/mnt/./drive"), "/mnt/drive");
        assert_eq!(spelled("packvcs::rclone://d:x/./y"), "rclone://d:x/./y");
    }

    #[cfg(unix)]
    #[test]
    fn a_parent_of_a_symlink_is_left_to_the_file_system() {
        let dir = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink("/", dir.path().join("link")).unwrap();
        let spelled = RemoteAddress::absolutize("link/../repo", dir.path()).unwrap();
        assert!(spelled.ends_with("link/../repo"), "{spelled}");
    }
}
