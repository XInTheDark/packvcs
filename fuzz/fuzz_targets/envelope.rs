//! Arbitrary bytes offered as every kind of container: parsing may only succeed
//! or report corruption.

#![no_main]

use libfuzzer_sys::fuzz_target;
use packvcs::format::bytes::SharedBytes;
use packvcs::format::envelope::ContainerKind;
use packvcs::format::reader::Container;

const KINDS: [ContainerKind; 5] = [
    ContainerKind::Pack,
    ContainerKind::ChunkPack,
    ContainerKind::ObjectLayer,
    ContainerKind::ChunkLayer,
    ContainerKind::DagLayer,
];

fuzz_target!(|data: &[u8]| {
    for kind in KINDS {
        match Container::parse(SharedBytes::from(data.to_vec()), kind) {
            Ok(container) => {
                let sections: Vec<u32> = container.sections().iter().map(|s| s.id).collect();
                for id in sections {
                    if let Err(e) = container.section(id) {
                        assert_eq!(e.exit_code(), 3, "{e}");
                    }
                }
                if let Err(e) = container.verify_all() {
                    assert_eq!(e.exit_code(), 3, "{e}");
                }
            }
            Err(e) => assert_eq!(e.exit_code(), 3, "{e}"),
        }
    }
});
