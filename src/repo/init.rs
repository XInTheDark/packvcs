//! Creating a repository: `config.toml` and the genesis manifest.

use super::remote::Repository;
use crate::backend::{Backend, DurabilityClass, get_bytes};
use crate::env::Env;
use crate::error::{Error, Result};
use crate::ids::{ContentId, ObjectFormat};
use crate::meta::config::FORMAT_VERSION;
use crate::meta::layout::{CONFIG, MANIFESTS, manifest_path};
use crate::meta::policy::{ANY_COMPACTOR, DIRECT_GRACE_SECONDS, MOUNT_GRACE_SECONDS, Policy};
use crate::meta::refname::is_valid_ref;
use crate::meta::{CdcConfig, Manifest, RepoConfig};

const MAX_CONFIG: u64 = 1 << 20;

#[derive(Clone, Debug)]
pub struct InitOptions {
    pub object_format: ObjectFormat,
    /// Branch name or full ref that `HEAD` will point at.
    pub initial_branch: String,
    /// Installations allowed to compact; empty means `*` (any installation
    /// with direct access).
    pub compactors: Vec<String>,
    /// Whether mounted-directory clients will write too, which needs long grace
    /// periods. Assumed for repositories created through a mount.
    pub mixed_clients: bool,
    /// Overrides every grace period.
    pub grace_seconds: Option<u64>,
    pub cdc: CdcConfig,
    /// Allows grace periods below one hour. For tests.
    pub unsafe_grace: bool,
}

impl Default for InitOptions {
    fn default() -> Self {
        InitOptions {
            object_format: ObjectFormat::Sha1,
            initial_branch: "main".into(),
            compactors: Vec::new(),
            mixed_clients: false,
            grace_seconds: None,
            cdc: CdcConfig::default(),
            unsafe_grace: false,
        }
    }
}

pub struct Initialized {
    pub repository: Repository,
    /// Whether this call created anything.
    pub created: bool,
}

fn head_ref(branch: &str) -> Result<String> {
    let full = if branch.starts_with("refs/") {
        branch.to_string()
    } else {
        format!("refs/heads/{branch}")
    };
    if !is_valid_ref(&full) {
        return Err(Error::Usage(format!(
            "`{branch}` is not a valid branch name"
        )));
    }
    Ok(full)
}

fn policy(backend: &dyn Backend, options: &InitOptions) -> Result<Policy> {
    let mixed =
        options.mixed_clients || backend.durability_class() == DurabilityClass::MountBestEffort;
    let grace = options.grace_seconds.unwrap_or(if mixed {
        MOUNT_GRACE_SECONDS
    } else {
        DIRECT_GRACE_SECONDS
    });
    let compactors = match options.compactors.is_empty() {
        true => vec![ANY_COMPACTOR.to_string()],
        false => options.compactors.clone(),
    };
    let policy = Policy::new(compactors, grace);
    policy.validate(options.unsafe_grace)?;
    Ok(policy)
}

fn read_config(backend: &dyn Backend) -> Result<Option<RepoConfig>> {
    match backend.stat(CONFIG, false)? {
        None => Ok(None),
        Some(entry) => {
            let bytes = get_bytes(backend, CONFIG, MAX_CONFIG.min(entry.size))?;
            RepoConfig::decode(&bytes).map(Some)
        }
    }
}

/// Writes `config.toml` unless one exists, and returns the one that is there.
fn establish_config(
    env: &Env,
    backend: &dyn Backend,
    options: &InitOptions,
) -> Result<(RepoConfig, bool)> {
    if let Some(existing) = read_config(backend)? {
        return Ok((existing, false));
    }
    let config = RepoConfig {
        repo_uuid: env.random_uuid()?,
        format_version: FORMAT_VERSION,
        object_format: options.object_format,
        history_mode: "full".into(),
        cdc: options.cdc,
    };
    let bytes = config.encode()?;
    let digests = crate::digest::Digests::of(&bytes);
    backend.put_immutable(CONFIG, crate::backend::PutSource::Bytes(&bytes), &digests)?;
    // Whoever's file survived a concurrent init decides the identity.
    match read_config(backend)? {
        Some(stored) => {
            let ours = stored.repo_uuid == config.repo_uuid;
            Ok((stored, ours))
        }
        None => Err(Error::Transient(
            "config.toml was written but is not listed yet; run init again".into(),
        )),
    }
}

/// Creates a repository, or completes one whose creation was interrupted.
/// Running it again on a complete repository changes nothing.
pub fn init(env: &Env, backend: Box<dyn Backend>, options: &InitOptions) -> Result<Initialized> {
    options.cdc.validate()?;
    let head = head_ref(&options.initial_branch)?;
    let policy = policy(backend.as_ref(), options)?;
    // Before `config.toml`, which is what lets others write here.
    backend.create_directories()?;
    let (config, new_config) = establish_config(env, backend.as_ref(), options)?;
    if config.object_format != options.object_format {
        return Err(Error::Usage(format!(
            "a {} repository already exists here",
            config.object_format.name()
        )));
    }
    let empty = backend.list(MANIFESTS)?.is_empty();
    let repository = Repository::assemble(env.clone(), backend, config)?;
    if empty {
        let uuid = repository.config.repo_uuid;
        let genesis = Manifest::genesis(uuid, env.client_id.clone(), env.now(), head, policy);
        let bytes = genesis.encode()?;
        let id = ContentId::of(&bytes);
        repository.upload_bytes(&manifest_path(genesis.seq, id), &bytes)?;
        repository.record_written(id)?;
    }
    Ok(Initialized {
        repository,
        created: new_config || empty,
    })
}
