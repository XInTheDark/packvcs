//! Routing precedence between Git packs and chunk packs (SPEC §3.4).

use crate::gitcli::AttributeSet;
use crate::meta::CdcConfig;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route {
    GitPack,
    Chunked,
}

/// `packvcs-chunk=false`, `text`, or an explicit `delta` keeps a blob in Git.
/// `text=auto` is not an explicit choice (issue C1).
fn asks_for_git(set: &AttributeSet) -> bool {
    matches!(set.chunk.as_str(), "false" | "unset")
        || set.text == "set"
        || !matches!(set.delta.as_str(), "" | "unset" | "unspecified")
}

fn asks_for_chunks(set: &AttributeSet) -> bool {
    matches!(set.chunk.as_str(), "true" | "set") || set.binary == "set" || set.delta == "unset"
}

/// Applies rules 1 to 4 to a blob and the attributes of every place it appears.
/// `None` means only its content can decide.
pub fn by_rules(size: u64, config: &CdcConfig, occurrences: &[&AttributeSet]) -> Option<Route> {
    if size < config.min_blob_size {
        return Some(Route::GitPack);
    }
    if size > config.hard_text_ceiling {
        return Some(Route::Chunked);
    }
    if occurrences.iter().any(|a| asks_for_git(a)) {
        return Some(Route::GitPack);
    }
    occurrences
        .iter()
        .any(|a| asks_for_chunks(a))
        .then_some(Route::Chunked)
}

#[cfg(test)]
mod tests {
    use super::*;

    const BIG: u64 = 4 << 20;

    fn attributes(text: &str, binary: &str, delta: &str, chunk: &str) -> AttributeSet {
        AttributeSet {
            text: text.into(),
            binary: binary.into(),
            delta: delta.into(),
            chunk: chunk.into(),
        }
    }

    fn none() -> AttributeSet {
        attributes("unspecified", "unspecified", "unspecified", "unspecified")
    }

    fn route(size: u64, sets: &[AttributeSet]) -> Option<Route> {
        let borrowed: Vec<_> = sets.iter().collect();
        by_rules(size, &CdcConfig::default(), &borrowed)
    }

    #[test]
    fn size_bounds_override_attributes() {
        let text = attributes("set", "unspecified", "unspecified", "false");
        let binary = attributes("unspecified", "set", "unspecified", "true");
        assert_eq!(
            route(100, std::slice::from_ref(&binary)),
            Some(Route::GitPack)
        );
        assert_eq!(route(200 << 20, &[text]), Some(Route::Chunked));
    }

    #[test]
    fn text_wins_when_one_blob_appears_both_ways() {
        let text = attributes("set", "unspecified", "unspecified", "unspecified");
        let binary = attributes("unspecified", "set", "unspecified", "unspecified");
        assert_eq!(route(BIG, &[binary.clone(), text]), Some(Route::GitPack));
        assert_eq!(route(BIG, &[binary]), Some(Route::Chunked));
    }

    #[test]
    fn each_attribute_routes_as_documented() {
        let with =
            |delta: &str, chunk: &str| attributes("unspecified", "unspecified", delta, chunk);
        assert_eq!(route(BIG, &[with("set", "true")]), Some(Route::GitPack));
        assert_eq!(
            route(BIG, &[with("unset", "unspecified")]),
            Some(Route::Chunked)
        );
        assert_eq!(
            route(BIG, &[with("unspecified", "true")]),
            Some(Route::Chunked)
        );
        assert_eq!(
            route(BIG, &[with("unspecified", "false")]),
            Some(Route::GitPack)
        );
        assert_eq!(route(BIG, &[none()]), None);
        assert_eq!(route(BIG, &[]), None);
    }

    #[test]
    fn issue_c1_text_auto_does_not_disable_chunking() {
        let auto = attributes("auto", "unspecified", "unspecified", "unspecified");
        assert_eq!(route(BIG, std::slice::from_ref(&auto)), None);
    }
}
