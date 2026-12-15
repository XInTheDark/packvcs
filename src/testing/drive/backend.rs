//! The direct (`rclone`) transport over the simulated Drive.

use std::io::Write;

use super::folders::{folder_of, named};
use super::{Call, FakeDrive, Object};
use crate::backend::lock::{self, ConfLock};
use crate::backend::{
    Backend, BackendCapabilities, Connector, DuplicateAdmin, DurabilityClass, PutReceipt,
    PutSource, RemoteEntry, refuse_split_directories,
};
use crate::digest::{Digests, HashType};
use crate::env::Env;
use crate::error::{Context, Error, Result, corrupt};
use crate::meta::layout::ALL_DIRS;

pub struct FakeDriveBackend {
    pub drive: FakeDrive,
    /// Held like an `rclone` session holds the configuration lock.
    pub session: Option<ConfLock>,
}

pub(super) fn entry(object: &Object) -> RemoteEntry {
    RemoteEntry {
        path: object.path.clone(),
        size: object.data.len() as u64,
        id: Some(object.id.clone()),
        hashes: [(HashType::Md5, object.md5.clone())].into(),
        btime: Some(object.btime),
    }
}

pub(super) fn inside<'a>(objects: &'a [Object], dir: &str) -> impl Iterator<Item = &'a Object> {
    let prefix = format!("{dir}/");
    objects.iter().filter(move |o| {
        o.path
            .strip_prefix(&prefix)
            .is_some_and(|name| !name.contains('/'))
    })
}

/// What listing one directory by name shows.
pub(super) fn listed_by_name(objects: &[Object], dir: &str) -> Vec<RemoteEntry> {
    inside(objects, dir)
        .filter(|o| o.folder_copy == 0)
        .map(entry)
        .collect()
}

pub(super) fn read_source(source: PutSource<'_>) -> Result<Vec<u8>> {
    match source {
        PutSource::Bytes(bytes) => Ok(bytes.to_vec()),
        PutSource::File(path) => std::fs::read(path).context(path.display()),
    }
}

pub(super) fn send(
    data: &[u8],
    path: &str,
    range: Option<(u64, u64)>,
    sink: &mut dyn Write,
) -> Result<u64> {
    let part = match range {
        None => data,
        Some((offset, length)) => {
            let end = offset
                .checked_add(length)
                .filter(|end| *end <= data.len() as u64);
            match end {
                Some(end) => &data[offset as usize..end as usize],
                None => return corrupt(format!("{path} ends before the requested range")),
            }
        }
    };
    sink.write_all(part).context("writing a download")?;
    Ok(part.len() as u64)
}

fn missing(path: &str) -> Error {
    Error::Io(format!("{path}: object not found"))
}

impl FakeDriveBackend {
    fn enter(&self, call: Call, path: &str) -> Result<()> {
        self.drive.enter(call, path).map_err(|(e, _)| e)
    }
}

impl Backend for FakeDriveBackend {
    fn fs_info(&self) -> Result<BackendCapabilities> {
        Ok(BackendCapabilities {
            hashes: vec![HashType::Md5],
            duplicate_files: true,
        })
    }

    fn list(&self, dir: &str) -> Result<Vec<RemoteEntry>> {
        self.enter(Call::List, dir)?;
        Ok(listed_by_name(&self.drive.visible(), dir))
    }

    fn create_directories(&self) -> Result<()> {
        for dir in ALL_DIRS {
            self.drive.make_folder(dir);
        }
        Ok(())
    }

    fn list_tree(&self) -> Result<Vec<RemoteEntry>> {
        self.enter(Call::List, "")?;
        refuse_split_directories(self.drive.folder_names().iter().map(String::as_str))?;
        let objects = self.drive.visible();
        Ok(ALL_DIRS
            .iter()
            .flat_map(|dir| inside(&objects, dir).map(entry).collect::<Vec<_>>())
            .collect())
    }

    fn stat(&self, path: &str, _with_metadata: bool) -> Result<Option<RemoteEntry>> {
        self.enter(Call::Stat, path)?;
        // Addressing a file by name is consistent even while listings lag.
        let state = self.drive.lock();
        Ok(state
            .objects
            .iter()
            .rev()
            .find(|o| named(o, path))
            .map(entry))
    }

    fn get(&self, path: &str, range: Option<(u64, u64)>, sink: &mut dyn Write) -> Result<()> {
        self.enter(Call::Get, path)?;
        let data = self.drive.read(path).ok_or_else(|| missing(path))?;
        let sent = send(&data, path, range, sink)?;
        self.drive.record_download(path, sent);
        Ok(())
    }

    fn get_by_id(&self, path: &str, id: &str, sink: &mut dyn Write) -> Result<bool> {
        self.enter(Call::Get, path)?;
        let found = self
            .drive
            .lock()
            .objects
            .iter()
            .find(|o| o.id == id)
            .cloned();
        let object = found.ok_or_else(|| missing(path))?;
        let sent = send(&object.data, path, None, sink)?;
        self.drive.record_download(path, sent);
        Ok(true)
    }

    fn put_immutable(
        &self,
        path: &str,
        source: PutSource<'_>,
        expected: &Digests,
    ) -> Result<PutReceipt> {
        let data = read_source(source)?;
        if Digests::of(&data) != *expected {
            return corrupt(format!("{path}: upload differs from its declared digests"));
        }
        let now = self.drive.clock.now();
        // A writer looks for the folder when its upload starts; hooks run later,
        // so whatever they create is something this writer has not seen.
        let folder = folder_of(path);
        let unseen = !folder.is_empty() && self.drive.folder_copies(folder) == 0;
        if let Err((error, keep)) = self.drive.enter(Call::Put, path) {
            if let Some(length) = keep {
                self.drive
                    .write(path, data[..length.min(data.len())].to_vec(), now);
            }
            return Err(error);
        }
        self.drive.record_upload(data.len() as u64);
        let raced = unseen && self.drive.folder_copies(folder) > 0;
        self.drive.write(path, data, now);
        if raced {
            self.drive.split_off(path);
        }
        self.drive.run_after(Call::Put, path);
        Ok(PutReceipt::RemoteHash)
    }

    fn delete(&self, path: &str) -> Result<()> {
        self.enter(Call::Delete, path)?;
        let newest = self
            .drive
            .lock()
            .objects
            .iter()
            .rev()
            .find(|o| named(o, path))
            .map(|o| o.id.clone());
        if let Some(id) = newest {
            self.drive.remove_object(&id);
        }
        self.drive.run_after(Call::Delete, path);
        Ok(())
    }

    fn durability_class(&self) -> DurabilityClass {
        DurabilityClass::DirectConfirmed
    }
}

pub struct FakeConnector {
    pub drive: FakeDrive,
}

impl Connector for FakeConnector {
    fn connect(&self, env: &Env) -> Result<Box<dyn Backend>> {
        Ok(Box::new(FakeDriveBackend {
            drive: self.drive.clone(),
            session: Some(lock::shared(&env.dirs.state)?),
        }))
    }

    fn duplicate_admin(&self) -> Result<Option<Box<dyn DuplicateAdmin>>> {
        Ok(Some(Box::new(self.drive.clone())))
    }

    fn describe(&self) -> String {
        "simulated Drive".to_string()
    }
}
