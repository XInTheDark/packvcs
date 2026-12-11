//! Git pack entries, delta streams and object contents from untrusted packs.

#![no_main]

use libfuzzer_sys::fuzz_target;
use packvcs::format::object::ObjectType;
use packvcs::ids::{ContentId, ObjectFormat};
use packvcs::objects::resolver::{Resolver, within};
use packvcs::objects::{delta, links, pack_entry};

const LIMIT: u64 = 1 << 20;

fn corrupt<T>(outcome: packvcs::Result<T>) {
    if let Err(e) = outcome {
        assert_eq!(e.exit_code(), 3, "{e}");
    }
}

fuzz_target!(|data: &[u8]| {
    let [selector, offset, payload @ ..] = data else {
        return;
    };
    let format = ObjectFormat::Sha1;
    match selector % 6 {
        0 => corrupt(pack_entry::parse(payload, u64::from(*offset), format)),
        1 => {
            // Resolution only after every declared size has been bounded.
            let entry = pack_entry::parse(payload, u64::from(*offset), format);
            if entry.is_ok_and(|e| e.data_size <= LIMIT) {
                let (pack, id) = (within(payload), ContentId::of(payload));
                corrupt(Resolver::default().resolve(id, pack, u64::from(*offset), format));
            }
        }
        2 => {
            let split = usize::from(*offset).min(payload.len());
            let (base, changes) = payload.split_at(split);
            match delta::apply(base, changes, LIMIT) {
                Ok(out) => assert!(out.len() as u64 <= LIMIT),
                Err(e) => assert_eq!(e.exit_code(), 3, "{e}"),
            }
        }
        3 => corrupt(links::links(ObjectType::Commit, payload, format)),
        4 => corrupt(links::links(ObjectType::Tree, payload, format)),
        _ => corrupt(links::links(ObjectType::Tag, payload, format)),
    }
});
