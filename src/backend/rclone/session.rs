//! The [`Backend`] implementation over one daemon session.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, Cursor, Read, Write};
use std::sync::{Arc, OnceLock};

use serde_json::{Value, json};

use super::dedupe::copy_by_id;
use super::process::Daemon;
use super::rc::{RcClient, RcError};
use super::time::parse_rfc3339;
use crate::backend::lock::ConfLock;
use crate::backend::{
    Backend, BackendCapabilities, DurabilityClass, PutReceipt, PutSource, RemoteEntry,
    refuse_split_directories,
};
use crate::digest::{Digests, HashType, MultiHasher};
use crate::env::{Env, Reporter};
use crate::error::{Context, Error, Result};
use crate::meta::layout::ALL_DIRS;

pub struct RcloneBackend {
    client: RcClient,
    fs: String,
    capabilities: OnceLock<BackendCapabilities>,
    reporter: Arc<dyn Reporter>,
    // Declared before the lock so the daemon stops while the lock is still held.
    _daemon: Option<Daemon>,
    _lock: ConfLock,
}

impl RcloneBackend {
    pub(super) fn new(
        client: RcClient,
        fs: String,
        daemon: Option<Daemon>,
        lock: ConfLock,
        env: &Env,
    ) -> Self {
        RcloneBackend {
            client,
            fs,
            capabilities: OnceLock::new(),
            reporter: env.reporter.clone(),
            _daemon: daemon,
            _lock: lock,
        }
    }

    fn list_call(&self, remote: &str, recurse: bool) -> Result<Vec<RemoteEntry>> {
        self.list_items(remote, recurse, true)?
            .iter()
            .map(parse_entry)
            .collect()
    }

    fn list_items(&self, remote: &str, recurse: bool, files_only: bool) -> Result<Vec<Value>> {
        let params = json!({
            "fs": self.fs,
            "remote": remote,
            "opt": {
                "filesOnly": files_only, "noModTime": true, "noMimeType": true, "recurse": recurse
            },
        });
        let mut reply = match self.client.call("operations/list", params) {
            Ok(reply) => reply,
            Err(RcError::NotFound(_)) => return Ok(Vec::new()),
            Err(e) => return Err(e.into()),
        };
        match reply.get_mut("list").map(Value::take) {
            Some(Value::Array(items)) => Ok(items),
            _ => Err(Error::Transport("operations/list returned no list".into())),
        }
    }

    fn preferred_hash(&self) -> Result<Option<HashType>> {
        let offered = self.fs_info()?.hashes;
        Ok([HashType::Md5, HashType::Sha1, HashType::Sha256]
            .into_iter()
            .find(|h| offered.contains(h)))
    }

    fn stat_call(&self, path: &str, metadata: bool) -> Result<Option<RemoteEntry>> {
        let hash = self.preferred_hash()?;
        let mut options = json!({ "noModTime": true, "noMimeType": true, "metadata": metadata });
        if let Some(hash) = hash {
            options["showHash"] = json!(true);
            options["hashTypes"] = json!([hash.rclone_name()]);
        }
        let params = json!({ "fs": self.fs, "remote": path, "opt": options });
        let reply = match self.client.call("operations/stat", params) {
            Ok(reply) => reply,
            Err(RcError::NotFound(_)) => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        match reply.get("item") {
            None | Some(Value::Null) => Ok(None),
            Some(item) => parse_entry(item).map(Some),
        }
    }

    fn upload(&self, path: &str, source: PutSource<'_>, length: u64) -> Result<()> {
        let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
        let content: Box<dyn Read + '_> = match source {
            PutSource::Bytes(bytes) => Box::new(Cursor::new(bytes)),
            PutSource::File(file) => Box::new(File::open(file).context(file.display())?),
        };
        Ok(self.client.upload(&self.fs, dir, name, length, content)?)
    }

    /// Confirms an upload by size and remote hash, or by reading it back when the
    /// remote reports no hash.
    fn confirm(&self, path: &str, expected: &Digests) -> Result<PutReceipt> {
        let found = self
            .stat_call(path, false)?
            .ok_or_else(|| Error::Io(format!("{path} is missing right after it was uploaded")))?;
        if found.size != expected.size {
            return Err(Error::Io(format!(
                "{path} has {} bytes on the remote, expected {}",
                found.size, expected.size
            )));
        }
        let hash = self.preferred_hash()?;
        let reported =
            hash.and_then(|h| Some((h, found.hashes.get(&h).filter(|v| !v.is_empty())?)));
        match reported {
            Some((h, value)) if expected.remote.get(&h) == Some(value) => {
                Ok(PutReceipt::RemoteHash)
            }
            Some((h, _)) => Err(Error::Io(format!(
                "{path}: remote {} does not match the uploaded file",
                h.rclone_name()
            ))),
            None => self.read_back(path, expected),
        }
    }

    fn read_back(&self, path: &str, expected: &Digests) -> Result<PutReceipt> {
        self.reporter.warn(
            "this remote reports no file hashes; every upload is downloaded again to verify it",
        );
        let mut sink = HashSink(MultiHasher::new());
        self.get(path, None, &mut sink)?;
        if sink.0.finish().blake3 != expected.blake3 {
            return Err(Error::Io(format!("{path}: read-back verification failed")));
        }
        Ok(PutReceipt::ReadBack)
    }
}

struct HashSink(MultiHasher);

impl Write for HashSink {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.update(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn parse_entry(item: &Value) -> Result<RemoteEntry> {
    let path = item.get("Path").and_then(Value::as_str);
    let size = item.get("Size").and_then(Value::as_i64);
    let (Some(path), Some(size)) = (path, size) else {
        return Err(Error::Transport(
            "rclone listed an entry without path or size".into(),
        ));
    };
    let mut hashes = BTreeMap::new();
    if let Some(map) = item.get("Hashes").and_then(Value::as_object) {
        for (name, value) in map {
            if let (Some(kind), Some(value)) = (HashType::from_rclone(name), value.as_str()) {
                hashes.insert(kind, value.to_ascii_lowercase());
            }
        }
    }
    Ok(RemoteEntry {
        path: path.to_string(),
        size: u64::try_from(size).unwrap_or(0),
        id: item.get("ID").and_then(Value::as_str).map(str::to_string),
        hashes,
        btime: item
            .pointer("/Metadata/btime")
            .and_then(Value::as_str)
            .and_then(parse_rfc3339),
    })
}

impl Backend for RcloneBackend {
    fn fs_info(&self) -> Result<BackendCapabilities> {
        if let Some(known) = self.capabilities.get() {
            return Ok(known.clone());
        }
        let reply = self
            .client
            .call("operations/fsinfo", json!({ "fs": self.fs }))?;
        let hashes = reply
            .get("Hashes")
            .and_then(Value::as_array)
            .map(|names| {
                names
                    .iter()
                    .filter_map(|n| HashType::from_rclone(n.as_str()?))
                    .collect()
            })
            .unwrap_or_default();
        let duplicate_files = reply
            .pointer("/Features/DuplicateFiles")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let found = BackendCapabilities {
            hashes,
            duplicate_files,
        };
        Ok(self.capabilities.get_or_init(|| found).clone())
    }

    fn list(&self, dir: &str) -> Result<Vec<RemoteEntry>> {
        self.list_call(dir, false)
    }

    fn create_directories(&self) -> Result<()> {
        for dir in ALL_DIRS {
            let params = json!({ "fs": self.fs, "remote": dir });
            self.client.call("operations/mkdir", params)?;
        }
        Ok(())
    }

    fn list_tree(&self) -> Result<Vec<RemoteEntry>> {
        // Directories are listed too: one that exists twice must not go unnoticed.
        let (directories, files): (Vec<Value>, Vec<Value>) = self
            .list_items("", true, false)?
            .into_iter()
            .partition(|item| item["IsDir"].as_bool() == Some(true));
        refuse_split_directories(directories.iter().filter_map(|d| d["Path"].as_str()))?;
        let mut entries = files.iter().map(parse_entry).collect::<Result<Vec<_>>>()?;
        entries.retain(|e| {
            e.path
                .split_once('/')
                .is_some_and(|(dir, name)| ALL_DIRS.contains(&dir) && !name.contains('/'))
        });
        Ok(entries)
    }

    fn stat(&self, path: &str, with_metadata: bool) -> Result<Option<RemoteEntry>> {
        self.stat_call(path, with_metadata)
    }

    fn get(&self, path: &str, range: Option<(u64, u64)>, sink: &mut dyn Write) -> Result<()> {
        Ok(self.client.serve(&self.fs, path, range, sink)?)
    }

    fn get_by_id(&self, _path: &str, id: &str, sink: &mut dyn Write) -> Result<bool> {
        if !self.fs_info()?.duplicate_files || !self.fs.contains(':') {
            return Ok(false);
        }
        copy_by_id(&self.fs, id, sink)?;
        Ok(true)
    }

    fn put_immutable(
        &self,
        path: &str,
        source: PutSource<'_>,
        expected: &Digests,
    ) -> Result<PutReceipt> {
        self.upload(path, source, expected.size)
            .context(format!("uploading {path}"))?;
        self.confirm(path, expected)
    }

    fn delete(&self, path: &str) -> Result<()> {
        let params = json!({ "fs": self.fs, "remote": path });
        match self.client.call("operations/deletefile", params) {
            Ok(_) | Err(RcError::NotFound(_)) => Ok(()),
            Err(e) => Err(Error::from(e)),
        }
    }

    fn durability_class(&self) -> DurabilityClass {
        DurabilityClass::DirectConfirmed
    }

    /// Enough to hide round trips without tripping a provider's rate limit.
    fn parallelism(&self) -> usize {
        4
    }
}
