//! Ref names, including the conflict namespace (SPEC §4.2).

use crate::ids::ContentId;

pub const CONFLICT_PREFIX: &str = "refs/packvcs/conflicts/";
pub const PRIVATE_PREFIX: &str = "refs/packvcs/";
/// Git stores each component as a file name; keep ours well under 255 bytes.
const MAX_ENCODED_LEN: usize = 200;
const TRUNCATED_LEN: usize = 160;

/// The rules of `git check-ref-format` for a full ref under `refs/`.
pub fn is_valid_ref(name: &str) -> bool {
    let forbidden = |c: char| c.is_ascii_control() || " ~^:?*[\\".contains(c);
    name.starts_with("refs/")
        && !name.ends_with(['/', '.'])
        && !name.contains("..")
        && !name.contains("@{")
        && !name.chars().any(forbidden)
        && name
            .split('/')
            .all(|part| !part.is_empty() && !part.starts_with('.') && !part.ends_with(".lock"))
}

pub fn is_conflict_ref(name: &str) -> bool {
    name.starts_with(CONFLICT_PREFIX)
}

/// Whose divergent value a conflict ref preserves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConflictOwner {
    Op(ContentId),
    Manifest(ContentId),
}

/// `refs/packvcs/conflicts/<enc(R)>/<op_id>` or `.../m_<manifest_id>`.
pub fn conflict_ref(target: &str, owner: ConflictOwner) -> String {
    let encoded = encode_target(target);
    match owner {
        ConflictOwner::Op(id) => format!("{CONFLICT_PREFIX}{encoded}/{id}"),
        ConflictOwner::Manifest(id) => format!("{CONFLICT_PREFIX}{encoded}/m_{id}"),
    }
}

/// `enc(R)`: drop `refs/`, then escape `%` and `/`. Names too long for a file
/// system keep a readable prefix and a hash.
fn encode_target(target: &str) -> String {
    let short = target.strip_prefix("refs/").unwrap_or(target);
    let encoded = short.replace('%', "%25").replace('/', "%2F");
    if encoded.len() <= MAX_ENCODED_LEN {
        return encoded;
    }
    let mut cut = TRUNCATED_LEN;
    while !encoded.is_char_boundary(cut) {
        cut -= 1;
    }
    let digest = ContentId::of(target.as_bytes()).short();
    format!("{}%_{digest}", &encoded[..cut])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conflict_refs_encode_the_target() {
        let id = ContentId::of(b"op");
        assert_eq!(
            conflict_ref("refs/heads/main", ConflictOwner::Op(id)),
            format!("refs/packvcs/conflicts/heads%2Fmain/{id}")
        );
        assert_eq!(
            conflict_ref("refs/tags/50%/x", ConflictOwner::Manifest(id)),
            format!("refs/packvcs/conflicts/tags%2F50%25%2Fx/m_{id}")
        );
    }

    #[test]
    fn long_targets_stay_valid_and_distinct() {
        let id = ContentId::of(b"op");
        let long = |tail: &str| format!("refs/heads/{}{tail}", "é/".repeat(100));
        let a = conflict_ref(&long("a"), ConflictOwner::Op(id));
        let b = conflict_ref(&long("b"), ConflictOwner::Op(id));
        assert_ne!(a, b);
        assert!(is_valid_ref(&a));
        assert!(a.split('/').all(|part| part.len() <= 255));
    }

    #[test]
    fn invalid_ref_names_are_rejected() {
        for good in ["refs/heads/main", "refs/heads/café", "refs/tags/v1.0"] {
            assert!(is_valid_ref(good), "{good}");
        }
        for bad in [
            "main",
            "refs/heads/a b",
            "refs/heads/a..b",
            "refs/heads/.a",
            "refs/heads/a.lock",
            "refs/heads/a/",
            "refs//a",
            "refs/heads/a\n",
            "refs/heads/a@{1}",
        ] {
            assert!(!is_valid_ref(bad), "{bad}");
        }
    }
}
