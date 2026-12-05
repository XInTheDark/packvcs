//! Walks over the manifest and op DAGs, which share one shape.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use crate::format::hdag::Edge;
use crate::ids::ContentId;

#[derive(Clone, Debug, Default)]
struct Node {
    rank: u64,
    parents: Vec<ContentId>,
}

/// Parent links gathered from listed files and history layers. A node absent
/// here is known by id only.
#[derive(Clone, Debug, Default)]
pub struct Dag {
    nodes: BTreeMap<ContentId, Node>,
}

impl Dag {
    pub fn insert(&mut self, id: ContentId, rank: u64, parents: &[ContentId]) {
        self.nodes.entry(id).or_insert_with(|| Node {
            rank,
            parents: parents.to_vec(),
        });
    }

    pub fn extend(&mut self, edges: &[Edge]) {
        for edge in edges {
            self.insert(edge.id, edge.rank, &edge.parents);
        }
    }

    pub fn contains(&self, id: &ContentId) -> bool {
        self.nodes.contains_key(id)
    }

    pub fn rank(&self, id: &ContentId) -> Option<u64> {
        self.nodes.get(id).map(|n| n.rank)
    }

    pub fn parents(&self, id: &ContentId) -> &[ContentId] {
        self.nodes.get(id).map_or(&[], |n| n.parents.as_slice())
    }

    pub fn edge(&self, id: &ContentId) -> Option<Edge> {
        self.nodes.get(id).map(|n| Edge {
            id: *id,
            rank: n.rank,
            parents: n.parents.clone(),
        })
    }

    /// Every strict ancestor of any seed.
    pub fn ancestors<'a>(
        &self,
        seeds: impl IntoIterator<Item = &'a ContentId>,
    ) -> BTreeSet<ContentId> {
        let mut found = BTreeSet::new();
        let mut queue: VecDeque<ContentId> = seeds
            .into_iter()
            .flat_map(|id| self.parents(id).iter().copied())
            .collect();
        while let Some(id) = queue.pop_front() {
            if found.insert(id) {
                queue.extend(self.parents(&id).iter().copied());
            }
        }
        found
    }

    /// The seeds themselves and their ancestors.
    pub fn closure<'a>(
        &self,
        seeds: impl IntoIterator<Item = &'a ContentId> + Clone,
    ) -> BTreeSet<ContentId> {
        let mut found = self.ancestors(seeds.clone());
        found.extend(seeds.into_iter().copied());
        found
    }

    /// The members that are not strict ancestors of another member.
    pub fn antichain(&self, members: &BTreeSet<ContentId>) -> BTreeSet<ContentId> {
        let ancestors = self.ancestors(members);
        members.difference(&ancestors).copied().collect()
    }

    /// Common ancestors (each seed counting as its own) that have no common
    /// descendant among themselves: the maximal common ancestors.
    pub fn maximal_common_ancestors(&self, seeds: &[ContentId]) -> BTreeSet<ContentId> {
        let mut common: Option<BTreeSet<ContentId>> = None;
        for seed in seeds {
            let closure = self.closure([seed]);
            common = Some(match common {
                None => closure,
                Some(previous) => previous.intersection(&closure).copied().collect(),
            });
        }
        self.antichain(&common.unwrap_or_default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(name: &str) -> ContentId {
        ContentId::of(name.as_bytes())
    }

    fn dag(edges: &[(&str, &[&str])]) -> Dag {
        let mut dag = Dag::default();
        for (name, parents) in edges {
            let parents: Vec<_> = parents.iter().map(|p| id(p)).collect();
            dag.insert(id(name), 0, &parents);
        }
        dag
    }

    fn set(names: &[&str]) -> BTreeSet<ContentId> {
        names.iter().map(|n| id(n)).collect()
    }

    #[test]
    fn antichains_drop_covered_members() {
        let graph = dag(&[("a", &[]), ("b", &["a"]), ("c", &["b"]), ("d", &["a"])]);
        assert_eq!(
            graph.antichain(&set(&["a", "b", "c", "d"])),
            set(&["c", "d"])
        );
        assert_eq!(graph.ancestors(&set(&["c"])), set(&["a", "b"]));
    }

    #[test]
    fn criss_cross_merges_have_two_maximal_common_ancestors() {
        let graph = dag(&[
            ("root", &[]),
            ("a", &["root"]),
            ("b", &["root"]),
            ("x", &["a", "b"]),
            ("y", &["a", "b"]),
        ]);
        assert_eq!(
            graph.maximal_common_ancestors(&[id("x"), id("y")]),
            set(&["a", "b"])
        );
        assert_eq!(
            graph.maximal_common_ancestors(&[id("a"), id("b")]),
            set(&["root"])
        );
    }

    #[test]
    fn parents_known_only_by_id_still_count_as_ancestors() {
        let graph = dag(&[("b", &["gone"])]);
        assert_eq!(graph.ancestors(&set(&["b"])), set(&["gone"]));
    }
}
