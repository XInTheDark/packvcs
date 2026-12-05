//! Names of the files in a remote repository (SPEC §3.1). Every file is write-once.

use crate::format::envelope::ContainerKind;
use crate::ids::ContentId;

pub const CONFIG: &str = "config.toml";
pub const MANIFESTS: &str = "manifests";
pub const OPS: &str = "ops";
pub const PACKS: &str = "packs";
pub const CHUNKS: &str = "chunks";
pub const INDEXES: &str = "indexes";
pub const LEASES: &str = "leases";
/// Directories whose contents GC may sweep.
pub const SWEPT_DIRS: [&str; 5] = [MANIFESTS, OPS, PACKS, CHUNKS, INDEXES];
pub const ALL_DIRS: [&str; 6] = [MANIFESTS, OPS, PACKS, CHUNKS, INDEXES, LEASES];

/// What a path inside the repository is, judged by its name alone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileClass {
    Manifest { seq: u64, id: ContentId },
    Op { id: ContentId },
    Container { kind: ContainerKind, id: ContentId },
}

impl FileClass {
    pub fn id(&self) -> ContentId {
        match self {
            FileClass::Manifest { id, .. }
            | FileClass::Op { id }
            | FileClass::Container { id, .. } => *id,
        }
    }

    /// The canonical path of this file.
    pub fn path(&self) -> String {
        match self {
            FileClass::Manifest { seq, id } => manifest_path(*seq, *id),
            FileClass::Op { id } => op_path(*id),
            FileClass::Container { kind, id } => container_path(*kind, *id),
        }
    }
}

pub fn manifest_path(seq: u64, id: ContentId) -> String {
    format!("{MANIFESTS}/m_{seq:012}_{id}.json")
}

pub fn op_path(id: ContentId) -> String {
    format!("{OPS}/{id}.json")
}

pub fn container_path(kind: ContainerKind, id: ContentId) -> String {
    match kind {
        ContainerKind::Pack => format!("{PACKS}/{id}.pvk"),
        ContainerKind::ChunkPack => format!("{CHUNKS}/{id}.pvc"),
        ContainerKind::ObjectLayer => format!("{INDEXES}/pidx_{id}.pvx"),
        ContainerKind::ChunkLayer => format!("{INDEXES}/cidx_{id}.pvx"),
        ContainerKind::DagLayer => format!("{INDEXES}/hdag_{id}.pvx"),
    }
}

/// Recognizes a canonical repository path. Anything else is not ours.
pub fn classify(path: &str) -> Option<FileClass> {
    let (dir, name) = path.split_once('/')?;
    let class = match dir {
        MANIFESTS => {
            let stem = name.strip_prefix("m_")?.strip_suffix(".json")?;
            let (seq, id) = stem.split_once('_')?;
            FileClass::Manifest {
                seq: seq.parse().ok()?,
                id: id.parse().ok()?,
            }
        }
        OPS => FileClass::Op {
            id: name.strip_suffix(".json")?.parse().ok()?,
        },
        PACKS => container(ContainerKind::Pack, name.strip_suffix(".pvk")?)?,
        CHUNKS => container(ContainerKind::ChunkPack, name.strip_suffix(".pvc")?)?,
        INDEXES => {
            let stem = name.strip_suffix(".pvx")?;
            let (prefix, id) = stem.split_once('_')?;
            let kind = match prefix {
                "pidx" => ContainerKind::ObjectLayer,
                "cidx" => ContainerKind::ChunkLayer,
                "hdag" => ContainerKind::DagLayer,
                _ => return None,
            };
            container(kind, id)?
        }
        _ => return None,
    };
    (class.path() == path).then_some(class)
}

fn container(kind: ContainerKind, id: &str) -> Option<FileClass> {
    Some(FileClass::Container {
        kind,
        id: id.parse().ok()?,
    })
}

/// Name suffix of a partially written file left by an interrupted mount upload.
pub const PARTIAL_SUFFIX: &str = ".pvk-partial";

/// Whether GC may ever delete `path`: a canonical file of a swept directory, or
/// a leftover of ours. Anything else belongs to someone else (issue C13).
pub fn is_sweepable(path: &str) -> bool {
    let partial = path.split_once('/').is_some_and(|(dir, name)| {
        SWEPT_DIRS.contains(&dir) && !name.contains('/') && name.ends_with(PARTIAL_SUFFIX)
    });
    partial || classify(path).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_paths_classify_and_round_trip() {
        let id = ContentId::of(b"x");
        let paths = [
            manifest_path(7, id),
            op_path(id),
            container_path(ContainerKind::Pack, id),
            container_path(ContainerKind::ChunkPack, id),
            container_path(ContainerKind::ObjectLayer, id),
            container_path(ContainerKind::ChunkLayer, id),
            container_path(ContainerKind::DagLayer, id),
        ];
        for path in paths {
            assert_eq!(classify(&path).unwrap().path(), path);
        }
    }

    #[test]
    fn foreign_files_are_not_recognized() {
        let id = ContentId::of(b"x");
        for path in [
            "packs/.DS_Store".to_string(),
            format!("packs/{id}.pvc"),
            format!("manifests/m_7_{id}.json"),
            format!("ops/{id}.json.bak"),
            format!("indexes/zidx_{id}.pvx"),
            format!("packs/{id}.pvk{PARTIAL_SUFFIX}"),
            "notes/readme".to_string(),
        ] {
            assert_eq!(classify(&path), None, "{path}");
        }
    }
}
