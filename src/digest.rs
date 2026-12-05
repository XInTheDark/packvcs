//! The digests a file is verified by: its BLAKE3 name and the remote's hashes.

use std::collections::BTreeMap;
use std::io::{self, Read};

use md5::Digest as _;

use crate::ids::ContentId;

/// Hash algorithms a remote may report.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum HashType {
    Md5,
    Sha1,
    Sha256,
}

impl HashType {
    pub fn from_rclone(name: &str) -> Option<Self> {
        match name {
            "md5" => Some(HashType::Md5),
            "sha1" => Some(HashType::Sha1),
            "sha256" => Some(HashType::Sha256),
            _ => None,
        }
    }

    pub fn rclone_name(self) -> &'static str {
        match self {
            HashType::Md5 => "md5",
            HashType::Sha1 => "sha1",
            HashType::Sha256 => "sha256",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Digests {
    pub size: u64,
    pub blake3: ContentId,
    /// Lower-case hex, keyed by algorithm.
    pub remote: BTreeMap<HashType, String>,
}

impl Digests {
    pub fn of(bytes: &[u8]) -> Self {
        let mut hasher = MultiHasher::new();
        hasher.update(bytes);
        hasher.finish()
    }

    pub fn of_reader(reader: &mut dyn Read) -> io::Result<Self> {
        let mut hasher = MultiHasher::new();
        let mut buffer = vec![0u8; 1 << 20];
        loop {
            let read = reader.read(&mut buffer)?;
            if read == 0 {
                return Ok(hasher.finish());
            }
            hasher.update(&buffer[..read]);
        }
    }
}

pub struct MultiHasher {
    size: u64,
    blake3: blake3::Hasher,
    md5: md5::Md5,
    sha1: sha1::Sha1,
    sha256: sha2::Sha256,
}

impl MultiHasher {
    pub fn new() -> Self {
        MultiHasher {
            size: 0,
            blake3: blake3::Hasher::new(),
            md5: md5::Md5::new(),
            sha1: sha1::Sha1::new(),
            sha256: sha2::Sha256::new(),
        }
    }

    pub fn update(&mut self, bytes: &[u8]) {
        self.size += bytes.len() as u64;
        self.blake3.update(bytes);
        self.md5.update(bytes);
        self.sha1.update(bytes);
        self.sha256.update(bytes);
    }

    pub fn blake3_so_far(&self) -> ContentId {
        self.blake3.finalize().into()
    }

    pub fn finish(self) -> Digests {
        let remote = BTreeMap::from([
            (HashType::Md5, hex(&self.md5.finalize())),
            (HashType::Sha1, hex(&self.sha1.finalize())),
            (HashType::Sha256, hex(&self.sha256.finalize())),
        ]);
        Digests {
            size: self.size,
            blake3: self.blake3.finalize().into(),
            remote,
        }
    }
}

impl Default for MultiHasher {
    fn default() -> Self {
        Self::new()
    }
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn digests_match_known_vectors() {
        let digests = Digests::of(b"abc");
        assert_eq!(digests.size, 3);
        assert_eq!(
            digests.remote[&HashType::Md5],
            "900150983cd24fb0d6963f7d28e17f72"
        );
        assert_eq!(
            digests.remote[&HashType::Sha1],
            "a9993e364706816aba3e25717850c26c9cd0d89d"
        );
        assert_eq!(digests.blake3, ContentId::of(b"abc"));
    }
}
