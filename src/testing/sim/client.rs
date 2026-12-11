//! The transport a helper process uses to reach the simulator.

use std::io::{BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::Arc;

use serde_json::{Value, json};

use super::{DIRECT, wire};
use crate::backend::lock::{self, ConfLock};
use crate::backend::{
    Backend, BackendCapabilities, Connector, DedupeMode, DuplicateAdmin, DurabilityClass,
    PutReceipt, PutSource, RemoteEntry,
};
use crate::digest::{Digests, HashType};
use crate::env::Env;
use crate::error::{Context, Error, Result};

#[derive(Clone, Debug)]
pub struct SimConnector {
    socket: PathBuf,
    target: String,
    /// Set in sessions, which hold the configuration lock like `rclone` ones.
    session: Option<Arc<ConfLock>>,
}

impl SimConnector {
    /// `<socket path>#<target>`.
    pub fn parse(rest: &str) -> Result<Self> {
        let (socket, target) = rest.split_once('#').unwrap_or((rest, DIRECT));
        if socket.is_empty() || target.is_empty() {
            return Err(Error::Usage(format!("bad simulator address `{rest}`")));
        }
        Ok(SimConnector {
            socket: PathBuf::from(socket),
            target: target.to_string(),
            session: None,
        })
    }

    fn call(&self, mut header: Value, body: &[u8]) -> Result<(Value, Vec<u8>)> {
        header["target"] = json!(self.target);
        let mut stream = UnixStream::connect(&self.socket)
            .map_err(|e| Error::Transport(format!("simulator unreachable: {e}")))?;
        wire::send(&mut stream, header, body)?;
        let (reply, data) = wire::receive(&mut BufReader::new(stream))?;
        wire::check(&reply)?;
        Ok((reply, data))
    }

    fn entries(&self, header: Value) -> Result<Vec<RemoteEntry>> {
        let (reply, _) = self.call(header, &[])?;
        let list = reply["entries"].as_array().cloned().unwrap_or_default();
        Ok(list.iter().map(wire::entry_from_json).collect())
    }

    fn direct(&self) -> bool {
        self.target == DIRECT
    }
}

impl Connector for SimConnector {
    fn connect(&self, env: &Env) -> Result<Box<dyn Backend>> {
        let mut session = self.clone();
        if self.direct() {
            session.session = Some(Arc::new(lock::shared(&env.dirs.state)?));
        }
        Ok(Box::new(session))
    }

    fn duplicate_admin(&self) -> Result<Option<Box<dyn DuplicateAdmin>>> {
        Ok(self
            .direct()
            .then(|| Box::new(self.clone()) as Box<dyn DuplicateAdmin>))
    }

    fn describe(&self) -> String {
        format!("simulator ({})", self.target)
    }
}

impl Backend for SimConnector {
    fn fs_info(&self) -> Result<BackendCapabilities> {
        Ok(BackendCapabilities {
            hashes: vec![HashType::Md5],
            duplicate_files: self.direct(),
        })
    }

    fn list(&self, dir: &str) -> Result<Vec<RemoteEntry>> {
        self.entries(json!({ "op": "list", "path": dir }))
    }

    fn create_directories(&self) -> Result<()> {
        self.call(json!({ "op": "mkdirs" }), &[])?;
        Ok(())
    }

    fn list_tree(&self) -> Result<Vec<RemoteEntry>> {
        self.entries(json!({ "op": "tree" }))
    }

    fn stat(&self, path: &str, _with_metadata: bool) -> Result<Option<RemoteEntry>> {
        Ok(self.entries(json!({ "op": "stat", "path": path }))?.pop())
    }

    fn get(&self, path: &str, range: Option<(u64, u64)>, sink: &mut dyn Write) -> Result<()> {
        let header = json!({ "op": "get", "path": path, "range": range });
        let (_, data) = self.call(header, &[])?;
        sink.write_all(&data).context("writing a download")
    }

    fn get_by_id(&self, path: &str, id: &str, sink: &mut dyn Write) -> Result<bool> {
        let (reply, data) = self.call(json!({ "op": "copy", "path": path, "id": id }), &[])?;
        sink.write_all(&data).context("writing a download")?;
        Ok(reply["found"].as_bool().unwrap_or(false))
    }

    fn put_immutable(
        &self,
        path: &str,
        source: PutSource<'_>,
        _expected: &Digests,
    ) -> Result<PutReceipt> {
        let body = match source {
            PutSource::Bytes(bytes) => bytes.to_vec(),
            PutSource::File(file) => std::fs::read(file)?,
        };
        self.call(json!({ "op": "put", "path": path }), &body)?;
        Ok(if self.direct() {
            PutReceipt::RemoteHash
        } else {
            PutReceipt::LocalOnly
        })
    }

    fn delete(&self, path: &str) -> Result<()> {
        self.call(json!({ "op": "delete", "path": path }), &[])?;
        Ok(())
    }

    fn parallelism(&self) -> usize {
        4
    }

    fn durability_class(&self) -> DurabilityClass {
        if self.direct() {
            DurabilityClass::DirectConfirmed
        } else {
            DurabilityClass::MountBestEffort
        }
    }
}

impl DuplicateAdmin for SimConnector {
    fn inspect(&self, dir: &str) -> Result<Vec<RemoteEntry>> {
        self.list(dir)
    }

    fn merge_directories(&self) -> Result<()> {
        self.call(json!({ "op": "merge" }), &[])?;
        Ok(())
    }

    fn fetch_copy(&self, path: &str, id: &str, sink: &mut dyn Write) -> Result<()> {
        self.get_by_id(path, id, sink).map(drop)
    }

    fn dedupe(&self, dir: &str, mode: DedupeMode, only: Option<&str>) -> Result<()> {
        let header = json!({ "op": "dedupe", "path": dir, "mode": mode.name(), "only": only });
        self.call(header, &[])?;
        Ok(())
    }
}
