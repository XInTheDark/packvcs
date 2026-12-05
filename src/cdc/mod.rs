//! Content-defined chunking of large blobs.

pub mod route;
pub mod sample;

use std::io::Read;

use fastcdc::v2020::{Normalization, StreamCDC};

use crate::error::{Error, Result};
use crate::ids::ContentId;
use crate::meta::CdcConfig;

/// Splits a stream, handing each chunk and its id to `consume`.
pub fn for_each_chunk(
    source: &mut dyn Read,
    config: &CdcConfig,
    mut consume: impl FnMut(ContentId, &[u8]) -> Result<()>,
) -> Result<()> {
    // The library only debug-asserts its limits and would index out of bounds.
    config.validate()?;
    let level = match config.normalization {
        1 => Normalization::Level1,
        3 => Normalization::Level3,
        _ => Normalization::Level2,
    };
    let chunker = StreamCDC::with_level(
        source,
        config.min_chunk_size as usize,
        config.avg_chunk_size as usize,
        config.max_chunk_size as usize,
        level,
    );
    for chunk in chunker {
        let chunk = chunk.map_err(|e| Error::Io(format!("chunking failed: {e}")))?;
        consume(ContentId::of(&chunk.data), &chunk.data)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn noise(seed: u64, length: usize) -> Vec<u8> {
        let mut out = vec![0u8; length];
        blake3::Hasher::new()
            .update(&seed.to_le_bytes())
            .finalize_xof()
            .fill(&mut out);
        out
    }

    fn chunks(data: &[u8]) -> Vec<(ContentId, usize)> {
        let mut found = Vec::new();
        for_each_chunk(&mut &data[..], &CdcConfig::default(), |id, bytes| {
            found.push((id, bytes.len()));
            Ok(())
        })
        .unwrap();
        found
    }

    #[test]
    fn chunks_cover_the_input_within_the_size_bounds() {
        let data = noise(1, 24 << 20);
        let found = chunks(&data);
        assert_eq!(found.iter().map(|c| c.1).sum::<usize>(), data.len());
        let config = CdcConfig::default();
        for (_, length) in &found[..found.len() - 1] {
            assert!(*length >= config.min_chunk_size as usize);
            assert!(*length <= config.max_chunk_size as usize);
        }
    }

    #[test]
    fn t8a_a_one_byte_insertion_changes_little() {
        let original = noise(2, 32 << 20);
        let mut edited = original.clone();
        edited.insert(11 << 20, 7);
        let known: BTreeSet<ContentId> = chunks(&original).into_iter().map(|c| c.0).collect();
        let fresh: usize = chunks(&edited)
            .iter()
            .filter(|c| !known.contains(&c.0))
            .map(|c| c.1)
            .sum();
        assert!(fresh <= 8 << 20, "{fresh} bytes changed");
    }

    #[test]
    fn invalid_sizes_are_refused_before_reaching_the_library() {
        let bad = CdcConfig {
            avg_chunk_size: 16 << 20,
            ..CdcConfig::default()
        };
        let result = for_each_chunk(&mut &b"x"[..], &bad, |_, _| Ok(()));
        assert_eq!(result.unwrap_err().exit_code(), 2);
    }
}
