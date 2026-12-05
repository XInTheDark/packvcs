//! Deciding whether bytes look like text, from three slices (SPEC §3.4 rule 5).

use std::io::Read;

use crate::error::{Context, Result};

pub const SLICE: usize = 16 << 10;

/// Reads a blob of `size` bytes once and judges its head, middle and tail.
pub fn is_text(content: &mut dyn Read, size: u64) -> Result<bool> {
    let slice = SLICE as u64;
    let starts = [
        0,
        size.saturating_sub(slice) / 2,
        size.saturating_sub(slice),
    ];
    let mut slices: [Vec<u8>; 3] = Default::default();
    let mut buffer = vec![0u8; 64 << 10];
    let mut position = 0u64;
    loop {
        let read = content.read(&mut buffer).context("sampling a blob")?;
        if read == 0 {
            break;
        }
        let end = position + read as u64;
        for (start, kept) in starts.iter().zip(slices.iter_mut()) {
            let from = (*start).max(position);
            let to = (start + slice).min(end);
            if from < to {
                kept.extend_from_slice(
                    &buffer[(from - position) as usize..(to - position) as usize],
                );
            }
        }
        position = end;
    }
    Ok(slices
        .iter()
        .zip(starts)
        .all(|(kept, start)| slice_is_text(kept, start > 0)))
}

/// A slice is text if it holds no NUL and is UTF-8 apart from characters cut at
/// its edges.
fn slice_is_text(slice: &[u8], cut_at_start: bool) -> bool {
    if slice.contains(&0) {
        return false;
    }
    let continuation = |b: &&u8| (**b & 0xC0) == 0x80;
    let skip = if cut_at_start {
        slice.iter().take(3).take_while(continuation).count()
    } else {
        0
    };
    match std::str::from_utf8(&slice[skip..]) {
        Ok(_) => true,
        // `None` means the input merely ended inside a character.
        Err(error) => error.error_len().is_none(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn judge(data: &[u8]) -> bool {
        is_text(&mut &data[..], data.len() as u64).unwrap()
    }

    #[test]
    fn multibyte_text_survives_every_slice_boundary() {
        // Three-byte characters at every phase relative to the 16 KiB slices.
        for pad in 0..3 {
            let mut text = "x".repeat(pad);
            text.push_str(&"漢".repeat(40_000));
            assert!(judge(text.as_bytes()), "padding {pad}");
        }
    }

    #[test]
    fn nul_bytes_or_invalid_sequences_in_any_slice_mean_binary() {
        let base = vec![b'a'; 200_000];
        for at in [10, 100_000, 199_990] {
            let mut nul = base.clone();
            nul[at] = 0;
            assert!(!judge(&nul), "NUL at {at}");
            let mut invalid = base.clone();
            invalid[at] = 0xff;
            assert!(!judge(&invalid), "0xff at {at}");
        }
    }

    #[test]
    fn only_the_three_slices_are_examined() {
        let mut data = vec![b'a'; 200_000];
        data[50_000] = 0;
        assert!(judge(&data));
        assert!(judge(b""));
        assert!(judge(b"short"));
    }
}
