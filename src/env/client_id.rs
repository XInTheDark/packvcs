//! Per-installation identity (SPEC §3.5).

use std::fmt;
use std::fs;
use std::io::Write;
use std::path::Path;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::error::{Context, Error, Result};

/// Lease names carry the id in hex, and must stay under 255 bytes even after
/// `rclone crypt` encrypts them (issue C20).
const MAX_HOST_CHARS: usize = 30;

/// `<sanitized-hostname>-<12 hex digits>`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ClientId(String);

impl ClientId {
    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn generate(hostname: &str) -> Self {
        let random = uuid::Uuid::new_v4().simple().to_string();
        ClientId(format!("{}-{}", sanitize(hostname), &random[..12]))
    }
}

impl fmt::Display for ClientId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for ClientId {
    type Err = Error;

    fn from_str(s: &str) -> Result<Self> {
        let valid = !s.is_empty()
            && s.len() <= 80
            && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
        valid
            .then(|| ClientId(s.to_string()))
            .ok_or_else(|| Error::Usage(format!("invalid client id `{s}`")))
    }
}

fn sanitize(hostname: &str) -> String {
    let cleaned: String = hostname
        .to_ascii_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .take(MAX_HOST_CHARS)
        .collect();
    let trimmed = cleaned.trim_matches('-');
    if trimmed.is_empty() {
        "host".to_string()
    } else {
        trimmed.to_string()
    }
}

/// Reads the id, creating it atomically on first use so concurrent first runs agree.
pub fn load_or_create_client_id(config_dir: &Path) -> Result<ClientId> {
    let path = config_dir.join("client_id");
    if let Some(id) = read(&path)? {
        return Ok(id);
    }
    fs::create_dir_all(config_dir).context("creating the configuration directory")?;
    let fresh = ClientId::generate(&gethostname::gethostname().to_string_lossy());
    let mut staged = tempfile::NamedTempFile::new_in(config_dir)?;
    writeln!(staged, "{fresh}")?;
    staged.as_file().sync_all()?;
    match staged.persist_noclobber(&path) {
        Ok(_) => Ok(fresh),
        Err(_) => {
            read(&path)?.ok_or_else(|| Error::Io(format!("cannot create {}", path.display())))
        }
    }
}

fn read(path: &Path) -> Result<Option<ClientId>> {
    match fs::read_to_string(path) {
        Ok(text) => {
            text.trim().parse().map(Some).map_err(|e: Error| {
                e.context(format!("remove {} to regenerate it", path.display()))
            })
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(Error::from(e).context(path.display())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hostnames_are_sanitized() {
        let id = ClientId::generate("Jo's MacBook.local");
        let (host, random) = id.as_str().rsplit_once('-').unwrap();
        assert_eq!(host, "jo-s-macbook-local");
        assert_eq!(random.len(), 12);
        assert!(ClientId::generate("...").as_str().starts_with("host-"));
    }

    #[test]
    fn the_id_is_stable_across_loads() {
        let dir = tempfile::tempdir().unwrap();
        let first = load_or_create_client_id(dir.path()).unwrap();
        assert_eq!(load_or_create_client_id(dir.path()).unwrap(), first);
    }

    #[test]
    fn a_damaged_id_file_is_an_explicit_error() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("client_id"), "bad id!\n").unwrap();
        assert!(load_or_create_client_id(dir.path()).is_err());
    }
}
