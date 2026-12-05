//! Simulated machines sharing one simulated Drive.

#[cfg(unix)]
mod git;
mod remote;
mod work;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

#[cfg(unix)]
pub use git::{GitDriver, GitRemote, REFSPECS};
pub use remote::refspec;
pub use work::Scratch;

use super::clock::{SkewedClock, VirtualClock};
use super::drive::{FakeConnector, FakeDrive};
use super::entropy::SeededEntropy;
use super::fuse::FakeMount;
#[cfg(unix)]
use super::sim::{DIRECT, SimServer};
use crate::backend::Connector;
use crate::env::{Dirs, Entropy, Env, MemoryReporter, load_or_create_client_id};
use crate::ids::{ObjectFormat, Oid};
use crate::repo::{InitOptions, Repository, init};

/// SHA-256 of every file ever committed, by blob id: the ground truth clones are
/// compared with.
pub type Truth = Arc<Mutex<BTreeMap<Oid, [u8; 32]>>>;

pub struct World {
    pub clock: Arc<VirtualClock>,
    /// Shared by every client. [`World::reseed`] varies what they draw.
    pub entropy: Arc<SeededEntropy>,
    pub drive: FakeDrive,
    pub truth: Truth,
    pub format: ObjectFormat,
    /// Set when clients push and fetch with real `git`.
    #[cfg(unix)]
    pub git: Option<Arc<GitDriver>>,
    root: tempfile::TempDir,
}

/// One machine: its directories, its transport and a working repository.
pub struct Client {
    pub env: Env,
    pub warnings: Arc<MemoryReporter>,
    pub connector: Box<dyn Connector>,
    pub work: Scratch,
    #[cfg(unix)]
    pub remote: Option<GitRemote>,
}

impl World {
    pub fn new() -> World {
        World::with_format(ObjectFormat::Sha1)
    }

    pub fn with_format(format: ObjectFormat) -> World {
        let clock = Arc::new(VirtualClock::default());
        World {
            drive: FakeDrive::new(clock.clone()),
            clock,
            entropy: Arc::default(),
            truth: Truth::default(),
            format,
            #[cfg(unix)]
            git: None,
            root: tempfile::tempdir().expect("temporary directory"),
        }
    }

    /// A world whose clients use the `git-remote-packvcs` found in `binaries`.
    #[cfg(unix)]
    pub fn over_git(binaries: &Path, format: ObjectFormat) -> World {
        let mut world = World::with_format(format);
        let server = SimServer::start(world.root.path(), world.drive.clone()).expect("simulator");
        world.git = Some(Arc::new(GitDriver {
            server,
            binaries: binaries.to_path_buf(),
        }));
        world
    }

    /// Draws nonces and ids from `seed` in clients made from now on.
    pub fn reseed(&mut self, seed: u64) {
        self.entropy = Arc::new(SeededEntropy::new(seed));
    }

    pub fn path(&self) -> &Path {
        self.root.path()
    }

    pub fn directory(&self, name: &str) -> PathBuf {
        self.root.path().join(name)
    }

    /// A direct client whose clock is `offset` seconds wrong.
    pub fn skewed(&self, name: &str, offset: i64) -> Client {
        let mut client = self.direct(name);
        client.env.clock = Arc::new(SkewedClock {
            base: self.clock.clone(),
            offset,
        });
        client
    }

    pub fn env(&self, name: &str) -> (Env, Arc<MemoryReporter>) {
        let warnings = Arc::new(MemoryReporter::default());
        let dirs = Dirs::under(&self.directory(name));
        std::fs::create_dir_all(&dirs.config).expect("configuration directory");
        let file = dirs.config.join("client_id");
        if !file.exists() {
            let mut suffix = [0u8; 6];
            self.entropy.fill(&mut suffix).expect("entropy");
            let id = format!("{name}-{}", crate::digest::hex(&suffix));
            std::fs::write(file, id).expect("client id");
        }
        let env = Env {
            clock: self.clock.clone(),
            entropy: self.entropy.clone(),
            reporter: warnings.clone(),
            client_id: load_or_create_client_id(&dirs.config).expect("client id"),
            dirs,
        };
        (env, warnings)
    }

    fn client(&self, name: &str, connector: Box<dyn Connector>, _target: &str) -> Client {
        let (env, warnings) = self.env(name);
        let work = Scratch::new(
            &self.directory(name).join("work"),
            self.format,
            self.clock.clone(),
        );
        let work = work.recording(self.truth.clone());
        #[cfg(unix)]
        let remote = self.git.as_ref().map(|driver| {
            let remote = GitRemote {
                driver: driver.clone(),
                url: driver.server.url(_target),
                dirs: env.dirs.clone(),
                clock: self.clock.clone(),
            };
            work.git(&["remote", "add", "origin", &remote.url]);
            remote
        });
        Client {
            env,
            warnings,
            connector,
            work,
            #[cfg(unix)]
            remote,
        }
    }

    /// A machine talking to Drive through `rclone`.
    pub fn direct(&self, name: &str) -> Client {
        let connector = FakeConnector {
            drive: self.drive.clone(),
        };
        #[cfg(unix)]
        let target = DIRECT;
        #[cfg(not(unix))]
        let target = "";
        self.client(name, Box::new(connector), target)
    }

    /// A machine that mounts the Drive.
    pub fn mounted(&self, name: &str, dir_cache_time: u64) -> (Client, FakeMount) {
        let mount = FakeMount::new(self.drive.clone(), self.clock.clone(), dir_cache_time);
        #[cfg(unix)]
        if let Some(driver) = &self.git {
            driver.server.add_mount(name, mount.clone());
        }
        (self.client(name, Box::new(mount.clone()), name), mount)
    }

    /// Creates the repository with `client` as its first machine. Any machine
    /// may compact unless `options` say otherwise.
    pub fn init(&self, client: &Client, mut options: InitOptions) -> Repository {
        options.object_format = self.format;
        if options.compactors.is_empty() {
            options.compactors = vec!["*".to_string()];
        }
        let backend = client.connector.connect(&client.env).expect("connect");
        init(&client.env, backend, &options)
            .expect("initialize the repository")
            .repository
    }
}

impl Default for World {
    fn default() -> Self {
        World::new()
    }
}
