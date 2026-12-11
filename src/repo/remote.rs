//! One open session on a repository: transport, configuration and caches.

use std::collections::{BTreeSet, HashMap};
use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use tempfile::NamedTempFile;

use super::cache::Cache;
use crate::backend::{Backend, PutSource, get_bytes, parallel};
use crate::digest::Digests;
use crate::env::{Env, Meter, mebibytes};
use crate::error::{Context, Error, Result, corrupt};
use crate::format::bytes::SharedBytes;
use crate::format::envelope::ContainerKind;
use crate::format::reader::Container;
use crate::format::writer::BuiltContainer;
use crate::ids::{ContentId, ObjectFormat};
use crate::meta::layout::CONFIG;
use crate::meta::{FileRef, RepoConfig};
use crate::state::snapshot::Listing;

const MAX_CONFIG: u64 = 1 << 20;
/// Containers larger than this are read part by part when possible (SPEC §3.2).
/// A ranged request takes about as long as downloading half this much (measured
/// on Google Drive), which also decides when a reader gives up on ranges.
pub const DEFAULT_RANGE_THRESHOLD: u64 = 64 << 20;

pub struct Repository {
    pub env: Env,
    pub config: RepoConfig,
    pub cache: Cache,
    pub range_threshold: u64,
    backend: Box<dyn Backend>,
    containers: Mutex<HashMap<ContentId, Arc<Container>>>,
    pub(super) decoded: super::index::DecodedCache,
}

impl Repository {
    /// Opens an existing repository.
    pub fn open(env: Env, backend: Box<dyn Backend>) -> Result<Self> {
        let Some(found) = backend.stat(CONFIG, false)? else {
            return Err(Error::Usage(
                "no packvcs repository here; create one with `packvcs init`".into(),
            ));
        };
        let bytes = get_bytes(backend.as_ref(), CONFIG, MAX_CONFIG.min(found.size))?;
        let config = RepoConfig::decode(&bytes)?;
        Self::assemble(env, backend, config)
    }

    pub(crate) fn assemble(
        env: Env,
        backend: Box<dyn Backend>,
        config: RepoConfig,
    ) -> Result<Self> {
        let cache = Cache::new(&env.dirs.cache, Cache::capacity_from_env())?;
        Ok(Repository {
            env,
            config,
            cache,
            range_threshold: DEFAULT_RANGE_THRESHOLD,
            backend,
            containers: Mutex::default(),
            decoded: Default::default(),
        })
    }

    pub fn backend(&self) -> &dyn Backend {
        self.backend.as_ref()
    }

    pub fn format(&self) -> ObjectFormat {
        self.config.object_format
    }

    /// A verified local copy of the remote file whose content hashes to `id`.
    pub fn fetch_file(
        &self,
        path: &str,
        id: ContentId,
        size: Option<u64>,
        listing: Option<&Listing>,
    ) -> Result<PathBuf> {
        if let Some(cached) = self.cache.lookup(id, size) {
            return Ok(cached);
        }
        let meter = size.and_then(|size| self.env.meter("downloading", size));
        let path = self.download(path, id, size, listing, meter.as_ref())?;
        if let Some(meter) = &meter {
            meter.finish();
        }
        Ok(path)
    }

    fn download(
        &self,
        path: &str,
        id: ContentId,
        size: Option<u64>,
        listing: Option<&Listing>,
        meter: Option<&Meter<'_>>,
    ) -> Result<PathBuf> {
        let staged = NamedTempFile::new_in(self.cache.staging())?;
        let mut sink = Verifying::new(staged, size, meter)?;
        let sent = self.backend.get(path, None, &mut sink);
        // A copy that is too long is damaged, not a failed transfer.
        if !sink.overflowed {
            sent.context(format!("downloading {path}"))?;
        }
        if sink.matches(id, size) {
            return self.cache.adopt(sink.file, id);
        }
        // Providers with duplicate names may serve a damaged copy; try the others.
        for copy in listing.map_or(&[][..], |l| l.copies(path)) {
            let Some(object) = &copy.id else {
                continue;
            };
            let staged = NamedTempFile::new_in(self.cache.staging())?;
            let mut retry = Verifying::new(staged, size, None)?;
            if self.backend.get_by_id(path, object, &mut retry)? && retry.matches(id, size) {
                return self.cache.adopt(retry.file, id);
            }
        }
        corrupt(format!("{path} does not match its content hash"))
    }

    /// Downloads whichever of `files` are not cached yet, several at once, so
    /// that reading them afterwards need not wait for each in turn.
    pub fn download_all<'f>(
        &self,
        files: impl IntoIterator<Item = &'f FileRef>,
        listing: Option<&Listing>,
    ) -> Result<()> {
        let files: BTreeSet<&FileRef> = files.into_iter().collect();
        let mut wanted = Vec::new();
        for file in files {
            if self
                .cache
                .lookup(file.id()?, Some(file.file_size))
                .is_none()
            {
                wanted.push(file);
            }
        }
        let total = wanted.iter().map(|f| f.file_size).sum();
        let meter = self.env.meter("downloading", total);
        parallel::each(self.backend.parallelism(), &wanted, |file| {
            let size = Some(file.file_size);
            self.download(&file.path, file.id()?, size, listing, meter.as_ref())
                .map(drop)
        })?;
        if let Some(meter) = &meter {
            meter.finish();
        }
        Ok(())
    }

    /// [`Self::download_all`] for the files not worth reading in ranges.
    pub fn download_small<'f>(
        &self,
        files: impl IntoIterator<Item = &'f FileRef>,
        listing: Option<&Listing>,
    ) -> Result<()> {
        let mut small = Vec::new();
        for file in files {
            if !self.reads_in_ranges(file, listing)? {
                small.push(file);
            }
        }
        self.download_all(small, listing)
    }

    /// The whole container named by `file`, verified against its declaration.
    pub fn container(&self, file: &FileRef, listing: Option<&Listing>) -> Result<Arc<Container>> {
        let id = file.id()?;
        if let Some(open) = self.open_containers().get(&id) {
            return Ok(open.clone());
        }
        let path = self.fetch_file(&file.path, id, Some(file.file_size), listing)?;
        let kind = file.kind().unwrap_or(ContainerKind::Pack);
        let container = Container::parse(SharedBytes::map(&path)?, kind).context(&file.path)?;
        if container.footer_hash() != file.footer_blake3 {
            return corrupt(format!("{} does not match its declared footer", file.path));
        }
        if container.object_format() != self.format() {
            return corrupt(format!("{} uses another object format", file.path));
        }
        let container = Arc::new(container);
        self.open_containers().insert(id, container.clone());
        Ok(container)
    }

    fn open_containers(&self) -> std::sync::MutexGuard<'_, HashMap<ContentId, Arc<Container>>> {
        self.containers.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Uploads a staged container and keeps it in the cache.
    pub fn upload_container(&self, kind: ContainerKind, built: BuiltContainer) -> Result<FileRef> {
        self.announcing_upload(built.size(), || self.put_container(kind, built))
    }

    /// [`Self::upload_container`] without the progress line, for callers that
    /// send several at once and announce them together.
    pub fn put_container(&self, kind: ContainerKind, built: BuiltContainer) -> Result<FileRef> {
        let file = FileRef::new(kind, built.id(), built.size(), built.footer_hash);
        self.backend
            .put_immutable(&file.path, PutSource::File(built.path()), &built.digests)?;
        self.cache.adopt(built.file, file.id()?)?;
        Ok(file)
    }

    /// Runs `send`, which uploads `bytes`, between a line saying so and one
    /// saying it is done. The transport streams files itself, so there is no
    /// percentage.
    pub fn announcing_upload<T>(&self, bytes: u64, send: impl FnOnce() -> Result<T>) -> Result<T> {
        let size = (bytes >= 1 << 20).then(|| mebibytes(bytes));
        if let Some(size) = &size {
            self.env
                .reporter
                .status(&format!("uploading {size}"), false);
        }
        let sent = send()?;
        if let Some(size) = &size {
            self.env.reporter.status(&format!("uploaded {size}"), true);
        }
        Ok(sent)
    }

    /// Uploads a small file held in memory.
    pub fn upload_bytes(&self, path: &str, bytes: &[u8]) -> Result<()> {
        let digests = Digests::of(bytes);
        self.backend
            .put_immutable(path, PutSource::Bytes(bytes), &digests)?;
        Ok(())
    }

    /// A scratch directory on the same file system as the cache.
    pub fn scratch(&self) -> Result<tempfile::TempDir> {
        tempfile::Builder::new()
            .prefix("scratch-")
            .tempdir_in(self.cache.staging())
            .context("creating a scratch directory")
    }
}

/// Hashes a download as it arrives, and cuts off one larger than declared.
struct Verifying<'m> {
    file: NamedTempFile,
    hasher: blake3::Hasher,
    size: u64,
    limit: u64,
    overflowed: bool,
    meter: Option<&'m Meter<'m>>,
}

impl<'m> Verifying<'m> {
    fn new(file: NamedTempFile, limit: Option<u64>, meter: Option<&'m Meter<'m>>) -> Result<Self> {
        Ok(Verifying {
            file,
            hasher: blake3::Hasher::new(),
            size: 0,
            limit: limit.unwrap_or(u64::MAX),
            overflowed: false,
            meter,
        })
    }

    fn matches(&self, id: ContentId, size: Option<u64>) -> bool {
        !self.overflowed
            && ContentId::from(self.hasher.finalize()) == id
            && size.is_none_or(|s| s == self.size)
    }
}

impl Write for Verifying<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.size.saturating_add(buf.len() as u64) > self.limit {
            self.overflowed = true;
            return Err(io::Error::other("remote file is larger than declared"));
        }
        let written = self.file.write(buf)?;
        self.hasher.update(&buf[..written]);
        self.size += written as u64;
        if let Some(meter) = self.meter {
            meter.add(written as u64);
        }
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}
