//! Duplicate names on providers that allow them, handled by the `rclone` CLI
//! outside any session daemon (SPEC §2.8.A.3).

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, Write};

use serde::Deserialize;

use super::join;
use super::process::{rclone_command, run};
use crate::backend::{DedupeMode, DuplicateAdmin, RemoteEntry, split_directory};
use crate::digest::HashType;
use crate::error::{Error, Result};

/// `rclone`'s exit status for a missing directory.
const EXIT_DIRECTORY_NOT_FOUND: i32 = 3;

pub struct CliDedupe {
    pub fs: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Listed {
    path: String,
    size: i64,
    #[serde(rename = "ID", default)]
    id: Option<String>,
    #[serde(default)]
    hashes: BTreeMap<String, String>,
}

fn parse_listing(prefix: &str, json: &[u8]) -> Result<Vec<RemoteEntry>> {
    let listed: Vec<Listed> = serde_json::from_slice(json)
        .map_err(|e| Error::Io(format!("unreadable lsjson output: {e}")))?;
    Ok(listed
        .into_iter()
        .map(|item| RemoteEntry {
            path: format!("{prefix}{}", item.path),
            size: u64::try_from(item.size).unwrap_or(0),
            id: item.id,
            hashes: item
                .hashes
                .into_iter()
                .filter_map(|(name, value)| Some((HashType::from_rclone(&name)?, value)))
                .collect(),
            btime: None,
        })
        .collect())
}

impl CliDedupe {
    /// `rclone lsjson` of one directory, or `None` if it does not exist.
    fn lsjson(&self, target: &str, options: &[&str]) -> Result<Option<Vec<u8>>> {
        let output = rclone_command()
            .arg("lsjson")
            .args(options)
            .arg(target)
            .output()
            .map_err(|e| Error::Transport(format!("cannot run rclone: {e}")))?;
        if output.status.code() == Some(EXIT_DIRECTORY_NOT_FOUND) {
            return Ok(None);
        }
        if !output.status.success() {
            return Err(Error::Io(format!(
                "rclone lsjson failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            )));
        }
        Ok(Some(output.stdout))
    }
}

impl DuplicateAdmin for CliDedupe {
    fn inspect(&self, dir: &str) -> Result<Vec<RemoteEntry>> {
        match self.lsjson(&join(&self.fs, dir), &["--hash", "--files-only"])? {
            Some(json) => parse_listing(&format!("{dir}/"), &json),
            None => Ok(Vec::new()),
        }
    }

    /// One recursive listing instead of a process and round trip per directory.
    fn inspect_all(&self) -> Result<Vec<RemoteEntry>> {
        match self.lsjson(&self.fs, &["--hash", "--files-only", "--recursive"])? {
            Some(json) => parse_listing("", &json),
            None => Ok(Vec::new()),
        }
    }

    fn merge_directories(&self) -> Result<()> {
        let Some(json) = self.lsjson(&self.fs, &["--dirs-only"])? else {
            return Ok(());
        };
        let listed = parse_listing("", &json)?;
        if split_directory(listed.iter().map(|d| d.path.as_str())).is_none() {
            return Ok(());
        }
        // `dedupe` merges same-named directories first. In `skip` mode it removes
        // no file but byte-identical copies.
        run(&["dedupe", "--dedupe-mode", DedupeMode::Skip.name(), &self.fs]).map(drop)
    }

    fn fetch_copy(&self, _path: &str, id: &str, sink: &mut dyn Write) -> Result<()> {
        copy_by_id(&self.fs, id, sink)
    }

    fn dedupe(&self, dir: &str, mode: DedupeMode, only: Option<&str>) -> Result<()> {
        let target = join(&self.fs, dir);
        let mut args = vec!["dedupe", "--dedupe-mode", mode.name()];
        let filter = only.map(|name| format!("/{name}"));
        if let Some(filter) = &filter {
            args.extend(["--include", filter]);
        }
        args.push(&target);
        run(&args).map(drop)
    }
}

/// Downloads one object by provider id (`rclone backend copyid`, Drive).
pub(super) fn copy_by_id(fs: &str, id: &str, sink: &mut dyn Write) -> Result<()> {
    let Some((remote, _)) = fs.split_once(':') else {
        return Err(Error::Io(format!("`{fs}` cannot address objects by id")));
    };
    let dir = tempfile::tempdir()?;
    let target = dir.path().join("copy");
    let target_text = target.to_string_lossy().into_owned();
    run(&["backend", "copyid", &format!("{remote}:"), id, &target_text])?;
    io::copy(&mut File::open(&target)?, sink)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listings_carry_ids_and_hashes() {
        let json = br#"[{"Path":"a.pvk","Size":3,"ID":"x1","Hashes":{"md5":"ab","crc32":"cd"}}]"#;
        let entries = parse_listing("packs/", json).unwrap();
        assert_eq!(entries[0].path, "packs/a.pvk");
        assert_eq!(entries[0].id.as_deref(), Some("x1"));
        assert_eq!(entries[0].hashes.len(), 1);
    }
}
