//! Section payloads decoded directly, past the hashes that would stop random
//! input: hostile counts, offsets and fanout tables must not panic or exhaust
//! memory, and a bounded zstd stream stays bounded.

#![no_main]

use libfuzzer_sys::fuzz_target;
use packvcs::format::hdag::decode_edges;
use packvcs::format::layer::{
    PackKind, decode_chunk_layer, decode_object_layer, decode_pack_table,
};
use packvcs::format::pvc::decode_chunk_index;
use packvcs::format::pvk::{decode_commit_parents, decode_object_index, decode_recipes};
use packvcs::format::reader::inflate_zstd;
use packvcs::ids::ObjectFormat;

const ZSTD_LIMIT: u64 = 1 << 16;

fn corrupt<T>(outcome: packvcs::Result<T>) {
    if let Err(e) = outcome {
        assert_eq!(e.exit_code(), 3, "{e}");
    }
}

fuzz_target!(|data: &[u8]| {
    let [selector, payload @ ..] = data else {
        return;
    };
    let format = match selector & 0x80 {
        0 => ObjectFormat::Sha1,
        _ => ObjectFormat::Sha256,
    };
    match selector % 9 {
        0 => corrupt(decode_object_index(payload, format)),
        1 => corrupt(decode_recipes(payload, format)),
        2 => corrupt(decode_commit_parents(payload, format)),
        3 => corrupt(decode_chunk_index(payload)),
        4 => corrupt(decode_pack_table(payload, PackKind::Objects)),
        5 => corrupt(decode_object_layer(payload, format, 4)),
        6 => corrupt(decode_chunk_layer(payload, 4)),
        7 => corrupt(decode_edges(payload)),
        _ => match inflate_zstd(payload, ZSTD_LIMIT) {
            Ok(out) => assert!(out.len() as u64 <= ZSTD_LIMIT),
            Err(e) => assert_eq!(e.exit_code(), 3, "{e}"),
        },
    }
});
