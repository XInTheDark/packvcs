//! The references one Git object makes to others.

use gix_object::{CommitRef, TagRef, TreeRef};

use crate::error::{Error, Result};
use crate::format::object::ObjectType;
use crate::ids::{ObjectFormat, Oid};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    pub oid: Oid,
    /// File name for tree entries, used as a delta and attribute hint.
    pub name: Option<Vec<u8>>,
    /// A tree entry that is a file rather than a directory.
    pub file: bool,
}

fn link(id: impl Into<gix_hash::ObjectId>) -> Link {
    Link {
        oid: Oid::from(id.into()),
        name: None,
        file: false,
    }
}

fn bad(what: &str, error: impl std::fmt::Display) -> Error {
    Error::Integrity(format!("malformed {what}: {error}"))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommitInfo {
    pub tree: Oid,
    pub parents: Vec<Oid>,
    pub committer_time: i64,
}

pub fn commit_info(data: &[u8], format: ObjectFormat) -> Result<CommitInfo> {
    let commit = CommitRef::from_bytes(data, format.kind()).map_err(|e| bad("commit", e))?;
    Ok(CommitInfo {
        tree: Oid::from(commit.tree()),
        parents: commit.parents().map(Oid::from).collect(),
        // A commit with an unreadable date is still a commit.
        committer_time: commit.time().map_or(0, |t| t.seconds),
    })
}

pub fn tag_target(data: &[u8], format: ObjectFormat) -> Result<Oid> {
    let tag = TagRef::from_bytes(data, format.kind()).map_err(|e| bad("tag", e))?;
    Ok(Oid::from(tag.target()))
}

/// Everything `data` refers to. Submodule commits belong to other repositories
/// and are not followed.
pub fn links(kind: ObjectType, data: &[u8], format: ObjectFormat) -> Result<Vec<Link>> {
    Ok(match kind {
        ObjectType::Blob => Vec::new(),
        ObjectType::Tag => vec![link(tag_target(data, format)?.gix().to_owned())],
        ObjectType::Commit => {
            let info = commit_info(data, format)?;
            std::iter::once(info.tree)
                .chain(info.parents)
                .map(|oid| Link {
                    oid,
                    name: None,
                    file: false,
                })
                .collect()
        }
        ObjectType::Tree => {
            let tree = TreeRef::from_bytes(data, format.kind()).map_err(|e| bad("tree", e))?;
            tree.entries
                .iter()
                .filter(|entry| !entry.mode.is_commit())
                .map(|entry| Link {
                    oid: Oid::from(entry.oid.to_owned()),
                    name: Some(entry.filename.to_vec()),
                    file: !entry.mode.is_tree(),
                })
                .collect()
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree_entry(mode: &str, name: &str, byte: u8) -> Vec<u8> {
        let mut out = format!("{mode} {name}\0").into_bytes();
        out.extend_from_slice(&[byte; 20]);
        out
    }

    #[test]
    fn tree_links_skip_submodules() {
        let mut data = tree_entry("100644", "a.txt", 1);
        data.extend(tree_entry("160000", "module", 2));
        data.extend(tree_entry("40000", "sub", 3));
        let found = links(ObjectType::Tree, &data, ObjectFormat::Sha1).unwrap();
        let names: Vec<_> = found.iter().map(|l| l.name.clone().unwrap()).collect();
        assert_eq!(names, [b"a.txt".to_vec(), b"sub".to_vec()]);
    }

    #[test]
    fn commits_link_their_tree_and_parents() {
        let hex = |c: char| c.to_string().repeat(40);
        let data = format!(
            "tree {}\nparent {}\nauthor A <a@x> 5 +0000\ncommitter C <c@x> 7 +0100\n\nmsg\n",
            hex('1'),
            hex('2')
        );
        let info = commit_info(data.as_bytes(), ObjectFormat::Sha1).unwrap();
        assert_eq!(info.committer_time, 7);
        assert_eq!(info.parents.len(), 1);
        assert!(commit_info(b"nonsense", ObjectFormat::Sha1).is_err());
    }
}
