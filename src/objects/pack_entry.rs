//! Reading single entries of a Git pack (the `GIT_PACK` section).

use std::io::Read;

use flate2::read::ZlibDecoder;
use gix_pack::data::entry::Header;

use crate::error::{Error, Result, corrupt};
use crate::format::object::ObjectType;
use crate::ids::ObjectFormat;

/// No single object in a Git pack may inflate beyond this.
pub const MAX_OBJECT: u64 = 4 << 30;

pub enum EntryKind {
    Whole(ObjectType),
    /// A delta against the entry this many bytes earlier in the same pack.
    Delta {
        base_offset: u64,
    },
}

pub struct ParsedEntry {
    pub kind: EntryKind,
    pub header_len: u64,
    /// Inflated size of the entry's own data: the object, or the delta.
    pub data_size: u64,
}

pub fn parse(pack: &[u8], offset: u64, format: ObjectFormat) -> Result<ParsedEntry> {
    let Some(rest) = usize::try_from(offset).ok().and_then(|o| pack.get(o..)) else {
        return corrupt("pack entry offset is outside the pack");
    };
    let entry = gix_pack::data::Entry::from_bytes(rest, offset, format.kind())
        .map_err(|e| Error::Integrity(format!("bad pack entry at {offset}: {e}")))?;
    let kind = match entry.header {
        Header::Commit => EntryKind::Whole(ObjectType::Commit),
        Header::Tree => EntryKind::Whole(ObjectType::Tree),
        Header::Blob => EntryKind::Whole(ObjectType::Blob),
        Header::Tag => EntryKind::Whole(ObjectType::Tag),
        Header::OfsDelta { base_distance } => {
            match Header::verified_base_pack_offset(offset, base_distance) {
                Some(base_offset) => EntryKind::Delta { base_offset },
                None => return corrupt("delta base lies outside the pack"),
            }
        }
        Header::RefDelta { .. } => return corrupt("packs here may not contain REF_DELTA entries"),
    };
    Ok(ParsedEntry {
        kind,
        header_len: entry.data_offset - offset,
        data_size: entry.decompressed_size,
    })
}

/// Inflates the data of the entry at `offset`.
pub fn inflate(pack: &[u8], offset: u64, entry: &ParsedEntry) -> Result<Vec<u8>> {
    if entry.data_size > MAX_OBJECT {
        return corrupt("pack entry is implausibly large");
    }
    let start = usize::try_from(offset + entry.header_len).unwrap_or(usize::MAX);
    let Some(compressed) = pack.get(start..) else {
        return corrupt("pack entry data is outside the pack");
    };
    let mut data = Vec::with_capacity(entry.data_size.min(1 << 24) as usize);
    ZlibDecoder::new(compressed)
        .take(entry.data_size + 1)
        .read_to_end(&mut data)
        .map_err(|e| Error::Integrity(format!("bad zlib data at {offset}: {e}")))?;
    if data.len() as u64 != entry.data_size {
        return corrupt("pack entry inflated to the wrong size");
    }
    Ok(data)
}

/// Pack entry type number of a delta that names its base by distance.
pub const OFS_DELTA: u8 = 6;

/// The variable-length type and size that starts every entry.
pub fn encode_header(type_code: u8, mut size: u64) -> Vec<u8> {
    let mut byte = (type_code << 4) | (size & 0x0f) as u8;
    size >>= 4;
    let mut out = Vec::with_capacity(10);
    while size > 0 {
        out.push(byte | 0x80);
        byte = (size & 0x7f) as u8;
        size >>= 7;
    }
    out.push(byte);
    out
}

/// The backwards distance that follows an `OFS_DELTA` header.
pub fn encode_distance(mut distance: u64) -> Vec<u8> {
    let mut reversed = vec![(distance & 0x7f) as u8];
    distance >>= 7;
    while distance > 0 {
        distance -= 1;
        reversed.push(0x80 | (distance & 0x7f) as u8);
        distance >>= 7;
    }
    reversed.reverse();
    reversed
}

/// Resolves the object at `offset`, following its delta chain.
pub fn resolve(pack: &[u8], offset: u64, format: ObjectFormat) -> Result<(ObjectType, Vec<u8>)> {
    let mut deltas = Vec::new();
    let mut at = offset;
    // Base offsets strictly decrease, so this ends.
    let (kind, mut data) = loop {
        let entry = parse(pack, at, format)?;
        match entry.kind {
            EntryKind::Whole(kind) => break (kind, inflate(pack, at, &entry)?),
            EntryKind::Delta { base_offset } => {
                deltas.push(inflate(pack, at, &entry)?);
                at = base_offset;
            }
        }
    };
    for delta in deltas.iter().rev() {
        data = super::delta::apply(&data, delta, MAX_OBJECT)?;
    }
    Ok((kind, data))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encoded_entry_headers_parse_back() {
        for size in [0, 15, 16, 127, 2_000, 1 << 33] {
            let mut bytes = encode_header(3, size);
            bytes.extend_from_slice(&[0; 4]);
            let parsed = parse(&bytes, 0, ObjectFormat::Sha1).unwrap();
            assert!(matches!(parsed.kind, EntryKind::Whole(ObjectType::Blob)));
            assert_eq!(parsed.data_size, size);
        }
    }

    #[test]
    fn encoded_distances_parse_back_across_byte_boundaries() {
        for distance in [1u64, 127, 128, 255, 16_511, 16_512, 1 << 40] {
            let offset = distance + 12;
            let mut entry = encode_header(OFS_DELTA, 5);
            entry.extend(encode_distance(distance));
            entry.extend_from_slice(&[0; 4]);
            let parsed =
                gix_pack::data::Entry::from_bytes(&entry, offset, gix_hash::Kind::Sha1).unwrap();
            match parsed.header {
                Header::OfsDelta { base_distance } => assert_eq!(base_distance, distance),
                other => panic!("unexpected {other:?}"),
            }
        }
    }
}
