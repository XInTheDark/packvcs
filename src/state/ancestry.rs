//! Commit ancestry as the state machine sees it.

use std::collections::BTreeSet;

use crate::error::Result;
use crate::ids::Oid;

/// Answers ancestry questions from remote data only, so that every client
/// reading one snapshot reaches the same answer (SPEC §2.5).
pub trait Ancestry {
    /// Whether `ancestor` equals `descendant` or is reachable from it. Annotated
    /// tags are peeled.
    fn is_ancestor(&self, ancestor: Oid, descendant: Oid) -> Result<bool>;
}

/// The members of `oids` that no other member descends from, in id order.
pub fn antichain(oids: impl IntoIterator<Item = Oid>, ancestry: &dyn Ancestry) -> Result<Vec<Oid>> {
    let unique: BTreeSet<Oid> = oids.into_iter().collect();
    let mut maximal = Vec::new();
    'candidates: for candidate in &unique {
        for other in &unique {
            if other != candidate && ancestry.is_ancestor(*candidate, *other)? {
                // Mutual ancestry (a tag and its target) keeps the smaller id.
                let mutual = ancestry.is_ancestor(*other, *candidate)?;
                if !mutual || other < candidate {
                    continue 'candidates;
                }
            }
        }
        maximal.push(*candidate);
    }
    Ok(maximal)
}

#[cfg(test)]
pub mod fake {
    //! A commit graph described by hand.

    use std::collections::{BTreeMap, BTreeSet};

    use super::*;

    /// A stable object id for a short label.
    pub fn oid(label: &str) -> Oid {
        let hash = blake3::hash(label.as_bytes());
        Oid::from_bytes(&hash.as_bytes()[..20]).unwrap()
    }

    #[derive(Default)]
    pub struct FakeGraph {
        parents: BTreeMap<Oid, Vec<Oid>>,
    }

    impl FakeGraph {
        /// Builds a graph from `(commit, parents)` labels.
        pub fn new(commits: &[(&str, &[&str])]) -> Self {
            let mut graph = FakeGraph::default();
            for (commit, parents) in commits {
                graph
                    .parents
                    .insert(oid(commit), parents.iter().map(|p| oid(p)).collect());
            }
            graph
        }
    }

    impl Ancestry for FakeGraph {
        fn is_ancestor(&self, ancestor: Oid, descendant: Oid) -> Result<bool> {
            let mut seen = BTreeSet::new();
            let mut queue = vec![descendant];
            while let Some(next) = queue.pop() {
                if next == ancestor {
                    return Ok(true);
                }
                if seen.insert(next) {
                    queue.extend(self.parents.get(&next).into_iter().flatten());
                }
            }
            Ok(false)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fake::{FakeGraph, oid};
    use super::*;

    #[test]
    fn the_antichain_drops_ancestors_and_duplicates() {
        let graph = FakeGraph::new(&[("b", &["a"]), ("c", &["b"]), ("d", &["a"])]);
        let result = antichain([oid("a"), oid("b"), oid("c"), oid("d"), oid("c")], &graph).unwrap();
        let mut expected = vec![oid("c"), oid("d")];
        expected.sort();
        assert_eq!(result, expected);
    }
}
