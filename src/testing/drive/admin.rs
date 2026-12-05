//! `rclone dedupe` against the simulated Drive.

use std::collections::BTreeMap;
use std::io::Write;

use super::backend::{inside, listed_by_name, send};
use super::{FakeDrive, Object};
use crate::backend::{DedupeMode, DuplicateAdmin, RemoteEntry};
use crate::error::{Error, Result};

/// The copies of one name that `mode` removes.
fn doomed(mode: DedupeMode, copies: &[Object]) -> Vec<String> {
    let keep: Vec<&Object> = match mode {
        DedupeMode::Skip => {
            let mut distinct: Vec<&Object> = Vec::new();
            for copy in copies {
                if !distinct.iter().any(|kept| kept.data == copy.data) {
                    distinct.push(copy);
                }
            }
            distinct
        }
        DedupeMode::Newest => copies.iter().max_by_key(|o| o.btime).into_iter().collect(),
        DedupeMode::Largest => copies
            .iter()
            .max_by_key(|o| o.data.len())
            .into_iter()
            .collect(),
    };
    copies
        .iter()
        .filter(|c| !keep.iter().any(|k| k.id == c.id))
        .map(|c| c.id.clone())
        .collect()
}

impl DuplicateAdmin for FakeDrive {
    fn inspect(&self, dir: &str) -> Result<Vec<RemoteEntry>> {
        Ok(listed_by_name(&self.visible(), dir))
    }

    fn merge_directories(&self) -> Result<()> {
        self.merge_folders();
        Ok(())
    }

    fn fetch_copy(&self, path: &str, id: &str, sink: &mut dyn Write) -> Result<()> {
        let found = self.visible().into_iter().find(|o| o.id == id);
        let object = found.ok_or_else(|| Error::Io(format!("{path}: no such copy")))?;
        send(&object.data, path, None, sink)?;
        Ok(())
    }

    fn dedupe(&self, dir: &str, mode: DedupeMode, only: Option<&str>) -> Result<()> {
        let mut groups: BTreeMap<String, Vec<Object>> = BTreeMap::new();
        for object in inside(&self.visible(), dir) {
            if only.is_none_or(|name| object.path.ends_with(&format!("/{name}"))) {
                groups
                    .entry(object.path.clone())
                    .or_default()
                    .push(object.clone());
            }
        }
        for copies in groups.values().filter(|c| c.len() > 1) {
            for id in doomed(mode, copies) {
                self.remove_object(&id);
            }
        }
        Ok(())
    }
}
