//! Applying Git delta data to a base object.

use crate::error::{Result, corrupt};

/// Reads one size varint from the head of delta data.
fn varint(data: &[u8], position: &mut usize) -> Result<u64> {
    let mut value = 0u64;
    let mut shift = 0u32;
    loop {
        let Some(&byte) = data.get(*position) else {
            return corrupt("delta size is truncated");
        };
        *position += 1;
        if shift >= 63 {
            return corrupt("delta size overflows");
        }
        value |= u64::from(byte & 0x7f) << shift;
        shift += 7;
        if byte & 0x80 == 0 {
            return Ok(value);
        }
    }
}

/// The base and result sizes a delta declares.
pub fn delta_sizes(data: &[u8]) -> Result<(u64, u64)> {
    let mut position = 0;
    Ok((varint(data, &mut position)?, varint(data, &mut position)?))
}

pub fn apply(base: &[u8], delta: &[u8], limit: u64) -> Result<Vec<u8>> {
    let mut position = 0;
    let base_size = varint(delta, &mut position)?;
    let result_size = varint(delta, &mut position)?;
    if base_size != base.len() as u64 {
        return corrupt("delta does not fit its base");
    }
    if result_size > limit {
        return corrupt("delta result is implausibly large");
    }
    let mut out = Vec::with_capacity(result_size.min(1 << 24) as usize);
    while position < delta.len() {
        let command = delta[position];
        position += 1;
        let piece = if command & 0x80 != 0 {
            copy_source(base, delta, &mut position, command)?
        } else {
            insert_source(delta, &mut position, usize::from(command))?
        };
        if (out.len() + piece.len()) as u64 > result_size {
            return corrupt("delta writes past its declared size");
        }
        out.extend_from_slice(piece);
    }
    if out.len() as u64 != result_size {
        return corrupt("delta produced the wrong size");
    }
    Ok(out)
}

fn copy_source<'a>(
    base: &'a [u8],
    delta: &[u8],
    position: &mut usize,
    command: u8,
) -> Result<&'a [u8]> {
    let mut read = |flag: u8, shift: u32| -> Result<usize> {
        if command & flag == 0 {
            return Ok(0);
        }
        let Some(&byte) = delta.get(*position) else {
            return corrupt("delta copy is truncated");
        };
        *position += 1;
        Ok(usize::from(byte) << shift)
    };
    let offset = read(0x01, 0)? | read(0x02, 8)? | read(0x04, 16)? | read(0x08, 24)?;
    let mut length = read(0x10, 0)? | read(0x20, 8)? | read(0x40, 16)?;
    if length == 0 {
        length = 0x10000;
    }
    match offset
        .checked_add(length)
        .and_then(|end| base.get(offset..end))
    {
        Some(piece) => Ok(piece),
        None => corrupt("delta copies from outside its base"),
    }
}

fn insert_source<'a>(delta: &'a [u8], position: &mut usize, length: usize) -> Result<&'a [u8]> {
    if length == 0 {
        return corrupt("delta uses the reserved instruction");
    }
    let Some(piece) = delta.get(*position..*position + length) else {
        return corrupt("delta insert is truncated");
    };
    *position += length;
    Ok(piece)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copies_and_inserts_rebuild_the_target() {
        // base 6, result 8: copy(offset 2, len 4), insert "WXYZ"
        let delta = [6, 8, 0x91, 2, 4, 4, b'W', b'X', b'Y', b'Z'];
        assert_eq!(apply(b"abcdef", &delta, 100).unwrap(), b"cdefWXYZ");
        assert_eq!(delta_sizes(&delta).unwrap(), (6, 8));
    }

    #[test]
    fn hostile_deltas_are_rejected() {
        let cases: [&[u8]; 6] = [
            &[5, 4],
            &[6, 4, 0x91, 4, 4],
            &[6, 4, 0],
            &[6, 4, 9, 1],
            &[6, 1, 0x90, 4],
            &[0x80],
        ];
        for delta in cases {
            assert!(apply(b"abcdef", delta, 100).is_err(), "{delta:?}");
        }
        assert!(apply(b"abcdef", &[6, 101], 100).is_err(), "over the limit");
    }
}
