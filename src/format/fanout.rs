//! Sorted record tables prefixed by a 256-entry cumulative fanout.

use super::wire::Reader;
use crate::error::{Result, corrupt};

const FANOUT_LEN: usize = 256 * 8;

/// Writes the fanout for records already sorted by `first_byte`.
pub fn encode_fanout(first_bytes: impl Iterator<Item = u8>, out: &mut Vec<u8>) {
    let mut counts = [0u64; 256];
    for byte in first_bytes {
        counts[byte as usize] += 1;
    }
    let mut total = 0u64;
    for count in counts {
        total += count;
        out.extend_from_slice(&total.to_le_bytes());
    }
}

/// Reads a fanout table followed by fixed-size records, verifying that the keys
/// are strictly increasing and agree with the fanout.
pub fn decode_table<T>(
    data: &[u8],
    what: &'static str,
    record_len: usize,
    mut record: impl FnMut(&mut Reader<'_>) -> Result<T>,
    key: impl Fn(&T) -> &[u8],
) -> Result<Vec<T>> {
    let mut reader = Reader::new(data, what);
    let mut fanout = [0u64; 256];
    for slot in &mut fanout {
        *slot = reader.u64()?;
    }
    let count = checked_count(&fanout, data.len(), record_len, what)?;
    let mut records: Vec<T> = Vec::with_capacity(count);
    let mut counts = [0u64; 256];
    for _ in 0..count {
        let next = record(&mut reader)?;
        if records
            .last()
            .is_some_and(|previous| key(previous) >= key(&next))
        {
            return corrupt(format!("{what} is not strictly sorted"));
        }
        counts[key(&next)[0] as usize] += 1;
        records.push(next);
    }
    reader.finish()?;
    let mut total = 0;
    for (index, slot) in fanout.iter().enumerate() {
        total += counts[index];
        if *slot != total {
            return corrupt(format!("{what} has an inconsistent fanout"));
        }
    }
    Ok(records)
}

fn checked_count(
    fanout: &[u64; 256],
    data_len: usize,
    record_len: usize,
    what: &str,
) -> Result<usize> {
    if fanout.windows(2).any(|pair| pair[0] > pair[1]) {
        return corrupt(format!("{what} has a decreasing fanout"));
    }
    let body = data_len - FANOUT_LEN;
    let count = fanout[255];
    if count.checked_mul(record_len as u64) != Some(body as u64) {
        return corrupt(format!("{what} length does not match its record count"));
    }
    Ok(count as usize)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(keys: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        encode_fanout(keys.iter().copied(), &mut out);
        out.extend_from_slice(keys);
        out
    }

    fn decode(data: &[u8]) -> Result<Vec<[u8; 1]>> {
        decode_table(data, "test", 1, |r| r.array::<1>(), |k| k.as_slice())
    }

    #[test]
    fn sorted_tables_round_trip() {
        assert_eq!(decode(&table(&[1, 5, 200])).unwrap(), [[1], [5], [200]]);
        assert!(decode(&table(&[])).unwrap().is_empty());
    }

    #[test]
    fn unsorted_duplicate_and_hostile_tables_are_rejected() {
        assert!(decode(&table(&[5, 1])).is_err());
        assert!(decode(&table(&[5, 5])).is_err());
        let mut huge = table(&[]);
        huge[255 * 8..].copy_from_slice(&u64::MAX.to_le_bytes());
        assert!(decode(&huge).is_err());
        assert!(decode(&[0; 10]).is_err());
    }
}
