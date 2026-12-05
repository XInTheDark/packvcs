//! Manifests, ops, configuration and file names from untrusted storage.

#![no_main]

use libfuzzer_sys::fuzz_target;
use packvcs::meta::layout::{classify, is_sweepable};
use packvcs::meta::lease::Lease;
use packvcs::meta::{Manifest, Op, RepoConfig};

fuzz_target!(|data: &[u8]| {
    if let Err(e) = Manifest::decode(data) {
        assert_eq!(e.exit_code(), 3, "{e}");
    }
    if let Err(e) = Op::decode(data) {
        assert_eq!(e.exit_code(), 3, "{e}");
    }
    if let Err(e) = RepoConfig::decode(data) {
        assert!(matches!(e.exit_code(), 2 | 3), "{e}");
    }
    if let Ok(name) = std::str::from_utf8(data) {
        if let Some(found) = classify(name) {
            assert_eq!(found.path(), name);
            assert!(is_sweepable(name));
        }
        if let Some(lease) = Lease::parse(name) {
            assert_eq!(lease.path(), name);
        }
    }
});
