//! Object type and storage codes used by pack and layer indexes.

use crate::error::{Result, corrupt};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObjectType {
    Commit,
    Tree,
    Blob,
    Tag,
}

impl ObjectType {
    /// The code stored in indexes; also Git's pack entry type number.
    pub fn code(self) -> u8 {
        match self {
            ObjectType::Commit => 1,
            ObjectType::Tree => 2,
            ObjectType::Blob => 3,
            ObjectType::Tag => 4,
        }
    }

    pub fn from_code(code: u8) -> Result<Self> {
        match code {
            1 => Ok(ObjectType::Commit),
            2 => Ok(ObjectType::Tree),
            3 => Ok(ObjectType::Blob),
            4 => Ok(ObjectType::Tag),
            other => corrupt(format!("unknown object type {other}")),
        }
    }

    /// Where this kind goes in a pack. History is walked far more often than
    /// file contents are read, so commits and trees are kept together at the
    /// front, where ranged reads can fetch them without the blobs.
    pub fn pack_rank(self) -> u8 {
        match self {
            ObjectType::Commit => 0,
            ObjectType::Tag => 1,
            ObjectType::Tree => 2,
            ObjectType::Blob => 3,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            ObjectType::Commit => "commit",
            ObjectType::Tree => "tree",
            ObjectType::Blob => "blob",
            ObjectType::Tag => "tag",
        }
    }

    pub fn from_name(name: &str) -> Result<Self> {
        match name {
            "commit" => Ok(ObjectType::Commit),
            "tree" => Ok(ObjectType::Tree),
            "blob" => Ok(ObjectType::Blob),
            "tag" => Ok(ObjectType::Tag),
            other => corrupt(format!("unknown object type `{other}`")),
        }
    }
}

/// How an object's content is held inside a `.pvk`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Storage {
    GitFull,
    GitOfsDelta,
    CdcRecipe,
}

impl Storage {
    pub fn code(self) -> u8 {
        match self {
            Storage::GitFull => 0,
            Storage::GitOfsDelta => 1,
            Storage::CdcRecipe => 2,
        }
    }

    pub fn from_code(code: u8) -> Result<Self> {
        match code {
            0 => Ok(Storage::GitFull),
            1 => Ok(Storage::GitOfsDelta),
            2 => Ok(Storage::CdcRecipe),
            other => corrupt(format!("unknown storage kind {other}")),
        }
    }
}
