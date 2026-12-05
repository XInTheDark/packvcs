//! Container round trips and tamper detection.

use proptest::prelude::*;

use super::bytes::SharedBytes;
use super::envelope::{ContainerKind, section};
use super::reader::Container;
use super::writer::{BuiltContainer, ContainerWriter};
use crate::ids::{ContentId, ObjectFormat};

fn build(nonce: [u8; 16], payload: &[u8]) -> BuiltContainer {
    let staging = std::env::temp_dir();
    let mut writer =
        ContainerWriter::new(&staging, ContainerKind::Pack, ObjectFormat::Sha1, nonce).unwrap();
    writer.section(section::GIT_PACK, payload).unwrap();
    writer.section(section::CDC_RECIPES, &[0; 8]).unwrap();
    writer.finish().unwrap()
}

fn parse(bytes: Vec<u8>) -> crate::Result<Container> {
    Container::parse(SharedBytes::from(bytes), ContainerKind::Pack)
}

#[test]
fn a_container_round_trips_and_is_named_by_its_bytes() {
    let built = build([0; 16], b"payload");
    let bytes = built.read_all().unwrap();
    assert_eq!(built.id(), ContentId::of(&bytes));
    assert_eq!(built.size(), bytes.len() as u64);
    let container = parse(bytes).unwrap();
    container.verify_all().unwrap();
    assert_eq!(container.slice(section::GIT_PACK).unwrap(), b"payload");
    assert_eq!(container.footer_hash(), built.footer_hash);
}

#[test]
fn the_nonce_gives_identical_content_distinct_names() {
    assert_eq!(build([1; 16], b"x").id(), build([1; 16], b"x").id());
    assert_ne!(build([1; 16], b"x").id(), build([2; 16], b"x").id());
}

#[test]
fn a_container_of_the_wrong_kind_is_refused() {
    let bytes = build([0; 16], b"x").read_all().unwrap();
    assert!(Container::parse(SharedBytes::from(bytes), ContainerKind::ChunkPack).is_err());
}

#[test]
fn every_single_bit_flip_is_detected() {
    let bytes = build([0; 16], b"payload").read_all().unwrap();
    for index in 0..bytes.len() {
        for bit in [0x01u8, 0x80] {
            let mut damaged = bytes.clone();
            damaged[index] ^= bit;
            let outcome = parse(damaged).and_then(|c| c.verify_all());
            assert!(outcome.is_err(), "flip at byte {index} went unnoticed");
        }
    }
}

#[test]
fn truncations_are_errors() {
    let bytes = build([0; 16], b"payload").read_all().unwrap();
    for length in 0..bytes.len() {
        assert!(parse(bytes[..length].to_vec()).is_err(), "length {length}");
    }
}

proptest! {
    /// Arbitrary bytes never panic the parser.
    #[test]
    fn arbitrary_input_never_panics(data in proptest::collection::vec(any::<u8>(), 0..600)) {
        let _ = parse(data);
    }

    /// Overwriting any window with junk, including length fields, is an error.
    #[test]
    fn overwritten_windows_are_rejected(start in 0usize..200, junk in proptest::collection::vec(any::<u8>(), 1..32)) {
        let mut bytes = build([0; 16], b"payload-payload").read_all().unwrap();
        let start = start.min(bytes.len() - 1);
        let end = (start + junk.len()).min(bytes.len());
        let changed = bytes[start..end] != junk[..end - start];
        bytes[start..end].copy_from_slice(&junk[..end - start]);
        let outcome = parse(bytes).and_then(|c| c.verify_all());
        prop_assert_eq!(outcome.is_err(), changed);
    }

    #[test]
    fn section_decoders_never_panic(data in proptest::collection::vec(any::<u8>(), 0..3000)) {
        let _ = super::pvk::decode_recipes(&data, ObjectFormat::Sha1);
        let _ = super::pvk::decode_commit_parents(&data, ObjectFormat::Sha256);
        let _ = super::pvk::decode_object_index(&data, ObjectFormat::Sha1);
        let _ = super::pvc::decode_chunk_index(&data);
        let _ = super::layer::decode_object_layer(&data, ObjectFormat::Sha1, 3);
        let _ = super::layer::decode_chunk_layer(&data, 3);
        let _ = super::hdag::decode_edges(&data);
    }
}

#[test]
fn t12b_offsets_beyond_four_gibibytes() {
    use crate::format::layer::{Located, decode_object_layer, encode_object_layer};
    use crate::format::object::{ObjectType, Storage};
    use crate::format::pvc::{ChunkRecord, Compression, decode_chunk_index, encode_chunk_index};
    use crate::format::pvk::{ObjectRecord, decode_object_index, encode_object_index};
    use crate::ids::{ContentId, ObjectFormat};

    let far = 5 << 30;
    let object = ObjectRecord {
        oid: "ab".repeat(20).parse().unwrap(),
        object_type: ObjectType::Blob,
        storage: Storage::GitFull,
        flags: 0,
        data_offset: far,
        resolved_size: far + 1,
        compressed_size: far + 2,
    };
    let encoded = encode_object_index(&mut [object]).unwrap();
    assert_eq!(
        decode_object_index(&encoded, ObjectFormat::Sha1).unwrap(),
        [object]
    );
    let mut located = vec![Located {
        pack: 0,
        record: object,
    }];
    let layer = encode_object_layer(&mut located);
    assert_eq!(
        decode_object_layer(&layer, ObjectFormat::Sha1, 1).unwrap(),
        located
    );
    let chunk = ChunkRecord {
        id: ContentId::of(b"chunk"),
        compression: Compression::None,
        flags: 0,
        data_offset: far,
        resolved_size: 7,
        compressed_size: 7,
    };
    let encoded = encode_chunk_index(&mut [chunk]).unwrap();
    assert_eq!(decode_chunk_index(&encoded).unwrap(), [chunk]);
}
