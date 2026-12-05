//! Serving a [`FakeDrive`] and any mounts of it to other processes.

use std::collections::BTreeMap;
use std::io::BufReader;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use serde_json::{Value, json};

use super::{DIRECT, wire};
use crate::backend::{Backend, DedupeMode, DuplicateAdmin, PutSource, RemoteEntry};
use crate::digest::Digests;
use crate::error::{Context, Error, Result};
use crate::testing::drive::{FakeDrive, FakeDriveBackend};
use crate::testing::fuse::FakeMount;

type Mounts = Arc<Mutex<BTreeMap<String, FakeMount>>>;

pub struct SimServer {
    socket: PathBuf,
    mounts: Mounts,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl SimServer {
    pub fn start(directory: &Path, drive: FakeDrive) -> Result<Self> {
        let socket = directory.join("sim.sock");
        let listener = UnixListener::bind(&socket).context(socket.display())?;
        let mounts = Mounts::default();
        let stop = Arc::new(AtomicBool::new(false));
        let (shared, stopping) = (mounts.clone(), stop.clone());
        let thread = std::thread::spawn(move || {
            std::thread::scope(|scope| {
                for stream in listener.incoming() {
                    if stopping.load(Ordering::SeqCst) {
                        break;
                    }
                    let Ok(stream) = stream else { continue };
                    let (drive, mounts) = (drive.clone(), shared.clone());
                    scope.spawn(move || serve(stream, &drive, &mounts));
                }
            });
        });
        Ok(SimServer {
            socket,
            mounts,
            stop,
            thread: Some(thread),
        })
    }

    /// The git URL of a target: `direct`, or the name of a mount.
    pub fn url(&self, target: &str) -> String {
        format!("packvcs::sim://{}#{target}", self.socket.display())
    }

    pub fn add_mount(&self, name: &str, mount: FakeMount) {
        let mut mounts = self.mounts.lock().unwrap_or_else(|e| e.into_inner());
        mounts.insert(name.to_string(), mount);
    }
}

impl Drop for SimServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // Wakes the accept loop so it can see the flag.
        UnixStream::connect(&self.socket).ok();
        if let Some(thread) = self.thread.take() {
            thread.join().ok();
        }
    }
}

fn serve(stream: UnixStream, drive: &FakeDrive, mounts: &Mounts) {
    let Ok(mut writer) = stream.try_clone() else {
        return;
    };
    let reply = wire::receive(&mut BufReader::new(stream))
        .and_then(|(header, body)| handle(&header, &body, drive, mounts));
    let (header, body) = match reply {
        Ok(reply) => reply,
        Err(error) => (wire::error_to_json(&error), Vec::new()),
    };
    // A client that gave up is not the simulator's problem.
    wire::send(&mut writer, header, &body).ok();
}

fn backend(target: &str, drive: &FakeDrive, mounts: &Mounts) -> Result<Box<dyn Backend>> {
    if target == DIRECT {
        return Ok(Box::new(FakeDriveBackend {
            drive: drive.clone(),
            session: None,
        }));
    }
    let mounts = mounts.lock().unwrap_or_else(|e| e.into_inner());
    match mounts.get(target) {
        Some(mount) => Ok(Box::new(mount.clone())),
        None => Err(Error::Usage(format!("no simulated mount `{target}`"))),
    }
}

fn listed(entries: Vec<RemoteEntry>) -> (Value, Vec<u8>) {
    let entries: Vec<Value> = entries.iter().map(wire::entry_to_json).collect();
    (json!({ "entries": entries }), Vec::new())
}

fn handle(
    header: &Value,
    body: &[u8],
    drive: &FakeDrive,
    mounts: &Mounts,
) -> Result<(Value, Vec<u8>)> {
    let text = |key: &str| header[key].as_str().unwrap_or_default().to_string();
    let (op, path) = (text("op"), text("path"));
    let backend = backend(&text("target"), drive, mounts)?;
    let done = || (json!({}), Vec::new());
    Ok(match op.as_str() {
        "list" => listed(backend.list(&path)?),
        "tree" => listed(backend.list_tree()?),
        "mkdirs" => {
            backend.create_directories()?;
            done()
        }
        "merge" => {
            drive.merge_folders();
            done()
        }
        "stat" => listed(backend.stat(&path, true)?.into_iter().collect()),
        "get" => {
            let range = header["range"].as_array();
            let range = range.and_then(|r| Some((r[0].as_u64()?, r[1].as_u64()?)));
            let mut data = Vec::new();
            backend.get(&path, range, &mut data)?;
            (json!({}), data)
        }
        "copy" => {
            let mut data = Vec::new();
            let found = backend.get_by_id(&path, &text("id"), &mut data)?;
            (json!({ "found": found }), data)
        }
        "put" => {
            backend.put_immutable(&path, PutSource::Bytes(body), &Digests::of(body))?;
            done()
        }
        "delete" => {
            backend.delete(&path)?;
            done()
        }
        "dedupe" => {
            dedupe(drive, header, &path)?;
            done()
        }
        other => return Err(Error::Usage(format!("unknown simulator request `{other}`"))),
    })
}

fn dedupe(drive: &FakeDrive, header: &Value, dir: &str) -> Result<()> {
    let mode = match header["mode"].as_str() {
        Some("skip") => DedupeMode::Skip,
        Some("newest") => DedupeMode::Newest,
        _ => DedupeMode::Largest,
    };
    drive.dedupe(dir, mode, header["only"].as_str())
}
