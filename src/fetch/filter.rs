//! Partial-clone filters (`git-rev-list(1)`, `--filter`).

use crate::backend::rclone::http::percent_decode;
use crate::error::{Error, Result};

/// What a partial clone leaves behind, to be fetched when first read.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Filter {
    /// `tree:0`: no trees and no blobs.
    pub no_trees: bool,
    /// Blobs at least this large; zero for `blob:none`.
    pub blob_limit: Option<u64>,
}

fn unsupported(spec: &str) -> Error {
    Error::Usage(format!(
        "unsupported filter `{spec}`; packvcs supports blob:none, blob:limit=<size> and tree:0"
    ))
}

/// `<n>` with an optional `k`, `m` or `g`, as git writes sizes.
fn size(text: &str) -> Option<u64> {
    let (digits, shift) = match text.as_bytes().last()? {
        b'k' | b'K' => (&text[..text.len() - 1], 10),
        b'm' | b'M' => (&text[..text.len() - 1], 20),
        b'g' | b'G' => (&text[..text.len() - 1], 30),
        _ => (text, 0),
    };
    digits.parse::<u64>().ok()?.checked_mul(1 << shift)
}

impl Filter {
    pub fn parse(spec: &str) -> Result<Filter> {
        let mut filter = Filter::default();
        filter.add(spec)?;
        Ok(filter)
    }

    fn add(&mut self, spec: &str) -> Result<()> {
        if let Some(parts) = spec.strip_prefix("combine:") {
            return parts
                .split('+')
                .try_for_each(|part| self.add(&percent_decode(part)?));
        }
        let limit = match spec {
            "blob:none" => 0,
            "tree:0" => {
                self.no_trees = true;
                0
            }
            _ => spec
                .strip_prefix("blob:limit=")
                .and_then(size)
                .ok_or_else(|| unsupported(spec))?,
        };
        self.blob_limit = Some(self.blob_limit.map_or(limit, |held| held.min(limit)));
        Ok(())
    }

    pub fn is_none(&self) -> bool {
        *self == Filter::default()
    }

    /// Whether every blob goes, whatever its size.
    pub fn omits_all_blobs(&self) -> bool {
        self.blob_limit == Some(0)
    }

    pub fn omits_blob(&self, size: u64) -> bool {
        self.blob_limit.is_some_and(|limit| size >= limit)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_supported_filters_parse() {
        let parse = |spec| Filter::parse(spec).unwrap();
        assert!(parse("blob:none").omits_all_blobs());
        let limit = parse("blob:limit=2k");
        assert!(limit.omits_blob(2048) && !limit.omits_blob(2047));
        assert!(!limit.omits_all_blobs() && !limit.no_trees);
        let tree = parse("tree:0");
        assert!(tree.no_trees && tree.omits_all_blobs());
        assert_eq!(parse("combine:blob:limit=1m+tree:0"), tree);
        assert_eq!(
            parse("combine:blob%3alimit%3d5+blob:limit=9").blob_limit,
            Some(5)
        );
    }

    #[test]
    fn other_filters_are_refused() {
        for spec in [
            "tree:1",
            "sparse:oid=main",
            "blob:limit=",
            "blob:limit=x",
            "combine:blob:none+object:type=tag",
        ] {
            assert_eq!(Filter::parse(spec).unwrap_err().exit_code(), 2, "{spec}");
        }
    }
}
