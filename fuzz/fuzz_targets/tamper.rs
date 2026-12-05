//! Valid containers with bytes flipped or the end cut off: any change at all must
//! be reported as corruption (exit 3).

#![no_main]

use std::sync::OnceLock;

use libfuzzer_sys::fuzz_target;
use packvcs::format::bytes::SharedBytes;
use packvcs::format::envelope::ContainerKind;
use packvcs::format::hdag::{Edge, HistoryEdges};
use packvcs::format::pvk::{CdcRecipe, ChunkRef};
use packvcs::format::reader::Container;
use packvcs::format::writer::BuiltContainer;
use packvcs::ids::{ContentId, ObjectFormat};
use packvcs::pack::chunks::ChunkPackBuilder;
use packvcs::pack::layers::history_layer;
use packvcs::pack::objects::build_pack;

fn contents(built: BuiltContainer) -> Vec<u8> {
    std::fs::read(built.path()).expect("read a built container")
}

fn samples() -> &'static [(ContainerKind, Vec<u8>)] {
    static SAMPLES: OnceLock<Vec<(ContainerKind, Vec<u8>)>> = OnceLock::new();
    SAMPLES.get_or_init(|| {
        let staging = tempfile::tempdir().expect("staging");
        let format = ObjectFormat::Sha1;
        let chunk = ContentId::of(b"chunk");
        let recipe = CdcRecipe {
            blob_oid: "ab".repeat(20).parse().expect("oid"),
            resolved_size: 5,
            flags: 0,
            chunks: vec![ChunkRef {
                id: chunk,
                raw_len: 5,
            }],
        };
        let pack = build_pack(staging.path(), format, [1; 16], None, vec![recipe]).expect("pack");
        let mut chunks = ChunkPackBuilder::new(staging.path(), format, [2; 16]).expect("builder");
        chunks.add(chunk, b"chunk").expect("chunk");
        let (chunks, _) = chunks.finish().expect("finish").expect("not empty");
        let edges = HistoryEdges {
            ops: vec![Edge {
                id: chunk,
                rank: 0,
                parents: Vec::new(),
            }],
            manifests: Vec::new(),
        };
        let history = history_layer(staging.path(), format, &edges).expect("layer");
        vec![
            (ContainerKind::Pack, contents(pack.container)),
            (ContainerKind::ChunkPack, contents(chunks)),
            (ContainerKind::DagLayer, contents(history)),
        ]
    })
}

fuzz_target!(|data: &[u8]| {
    let [which, cut, edits @ ..] = data else {
        return;
    };
    let samples = samples();
    let (kind, original) = &samples[usize::from(*which) % samples.len()];
    let mut bytes = original.clone();
    for edit in edits.chunks_exact(3) {
        let at = usize::from(u16::from_le_bytes([edit[0], edit[1]])) % bytes.len();
        bytes[at] ^= edit[2];
    }
    if cut % 4 == 0 {
        bytes.truncate(bytes.len().saturating_sub(usize::from(*cut)));
    }
    if &bytes == original {
        return;
    }
    let outcome = Container::parse(SharedBytes::from(bytes), *kind).and_then(|c| c.verify_all());
    let error = outcome.expect_err("tampering went unnoticed");
    assert_eq!(error.exit_code(), 3, "{error}");
});
