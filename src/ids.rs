//! Git object ids and BLAKE3 content ids.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::error::{Error, Result};

/// Git hash algorithm of a repository.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ObjectFormat {
    Sha1,
    Sha256,
}

impl ObjectFormat {
    pub fn oid_len(self) -> usize {
        match self {
            ObjectFormat::Sha1 => 20,
            ObjectFormat::Sha256 => 32,
        }
    }

    pub fn kind(self) -> gix_hash::Kind {
        match self {
            ObjectFormat::Sha1 => gix_hash::Kind::Sha1,
            ObjectFormat::Sha256 => gix_hash::Kind::Sha256,
        }
    }

    /// Byte stored in the container header.
    pub fn code(self) -> u8 {
        match self {
            ObjectFormat::Sha1 => 1,
            ObjectFormat::Sha256 => 2,
        }
    }

    pub fn from_code(code: u8) -> Result<Self> {
        match code {
            1 => Ok(ObjectFormat::Sha1),
            2 => Ok(ObjectFormat::Sha256),
            other => Err(Error::Integrity(format!("unknown object format {other}"))),
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            ObjectFormat::Sha1 => "sha1",
            ObjectFormat::Sha256 => "sha256",
        }
    }
}

impl FromStr for ObjectFormat {
    type Err = Error;

    fn from_str(s: &str) -> Result<Self> {
        match s {
            "sha1" => Ok(ObjectFormat::Sha1),
            "sha256" => Ok(ObjectFormat::Sha256),
            other => Err(Error::Usage(format!("unknown object format `{other}`"))),
        }
    }
}

/// A Git object id of either hash length.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Oid(gix_hash::ObjectId);

impl Oid {
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        gix_hash::ObjectId::try_from(bytes)
            .map(Oid)
            .map_err(|_| Error::Integrity(format!("object id has {} bytes", bytes.len())))
    }

    pub fn as_bytes(&self) -> &[u8] {
        self.0.as_slice()
    }

    pub fn gix(&self) -> &gix_hash::oid {
        &self.0
    }

    pub fn format(&self) -> ObjectFormat {
        match self.as_bytes().len() {
            20 => ObjectFormat::Sha1,
            _ => ObjectFormat::Sha256,
        }
    }

    pub fn is_zero(&self) -> bool {
        self.as_bytes().iter().all(|b| *b == 0)
    }

    pub fn to_hex(self) -> String {
        self.0.to_string()
    }
}

impl From<gix_hash::ObjectId> for Oid {
    fn from(id: gix_hash::ObjectId) -> Self {
        Oid(id)
    }
}

impl FromStr for Oid {
    type Err = Error;

    fn from_str(s: &str) -> Result<Self> {
        gix_hash::ObjectId::from_hex(s.as_bytes())
            .map(Oid)
            .map_err(|_| Error::Integrity(format!("invalid object id `{s}`")))
    }
}

impl fmt::Display for Oid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.0, f)
    }
}

impl fmt::Debug for Oid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

/// BLAKE3 hash naming an immutable remote file, op or manifest.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ContentId(pub [u8; 32]);

impl ContentId {
    pub fn of(bytes: &[u8]) -> Self {
        ContentId(*blake3::hash(bytes).as_bytes())
    }

    pub fn to_hex(self) -> String {
        blake3::Hash::from_bytes(self.0).to_hex().to_string()
    }

    /// First 16 hex digits, for messages only.
    pub fn short(self) -> String {
        self.to_hex()[..16].to_string()
    }
}

impl From<blake3::Hash> for ContentId {
    fn from(hash: blake3::Hash) -> Self {
        ContentId(*hash.as_bytes())
    }
}

impl FromStr for ContentId {
    type Err = Error;

    fn from_str(s: &str) -> Result<Self> {
        let lower = s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
        let hash = lower.then(|| blake3::Hash::from_hex(s).ok()).flatten();
        hash.map(ContentId::from)
            .ok_or_else(|| Error::Integrity(format!("invalid content id `{s}`")))
    }
}

impl fmt::Display for ContentId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_hex())
    }
}

impl fmt::Debug for ContentId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.short())
    }
}

macro_rules! serde_as_hex {
    ($type:ty) => {
        impl Serialize for $type {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.collect_str(self)
            }
        }

        impl<'de> Deserialize<'de> for $type {
            fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                let text = String::deserialize(deserializer)?;
                text.parse().map_err(serde::de::Error::custom)
            }
        }
    };
}

serde_as_hex!(Oid);
serde_as_hex!(ContentId);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oids_round_trip_in_both_formats() {
        for hex in ["a".repeat(40), "b".repeat(64)] {
            let oid: Oid = hex.parse().unwrap();
            assert_eq!(oid.to_string(), hex);
            assert_eq!(Oid::from_bytes(oid.as_bytes()).unwrap(), oid);
        }
    }

    #[test]
    fn malformed_ids_are_rejected() {
        assert!("abc".parse::<Oid>().is_err());
        assert!("A".repeat(64).parse::<ContentId>().is_err());
        assert!("0".repeat(63).parse::<ContentId>().is_err());
    }

    #[test]
    fn content_id_is_blake3_of_the_bytes() {
        let id = ContentId::of(b"hello");
        assert_eq!(id.to_hex(), blake3::hash(b"hello").to_hex().to_string());
        assert_eq!(id.to_hex().parse::<ContentId>().unwrap(), id);
    }
}
