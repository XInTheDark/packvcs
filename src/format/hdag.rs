//! Append-only history layers holding op and manifest ancestry (SPEC §2.2).

use super::wire::Reader;
use crate::error::{Result, corrupt};
use crate::ids::ContentId;

const MIN_EDGE_LEN: usize = 32 + 8 + 4;

/// One node of either history graph. `rank` is an op's DAG height or a
/// manifest's sequence number.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Edge {
    pub id: ContentId,
    pub rank: u64,
    pub parents: Vec<ContentId>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HistoryEdges {
    pub ops: Vec<Edge>,
    pub manifests: Vec<Edge>,
}

impl HistoryEdges {
    pub fn len(&self) -> usize {
        self.ops.len() + self.manifests.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Appends another set and drops repeated ids. No edge is ever discarded.
    pub fn merge(&mut self, other: HistoryEdges) {
        self.ops.extend(other.ops);
        self.manifests.extend(other.manifests);
        self.normalize();
    }

    pub fn normalize(&mut self) {
        for edges in [&mut self.ops, &mut self.manifests] {
            edges.sort_by_key(|a| a.id);
            edges.dedup_by(|later, first| later.id == first.id);
        }
    }
}

pub fn encode_edges(edges: &[Edge]) -> Vec<u8> {
    let mut out = (edges.len() as u64).to_le_bytes().to_vec();
    for edge in edges {
        out.extend_from_slice(&edge.id.0);
        out.extend_from_slice(&edge.rank.to_le_bytes());
        out.extend_from_slice(&(edge.parents.len() as u32).to_le_bytes());
        for parent in &edge.parents {
            out.extend_from_slice(&parent.0);
        }
    }
    out
}

pub fn decode_edges(data: &[u8]) -> Result<Vec<Edge>> {
    let mut r = Reader::new(data, "history edges");
    let count = r.count(true, MIN_EDGE_LEN)?;
    let mut edges: Vec<Edge> = Vec::with_capacity(count);
    for _ in 0..count {
        let id = r.content_id()?;
        let rank = r.u64()?;
        let parent_count = r.count(false, 32)?;
        let parents = (0..parent_count)
            .map(|_| r.content_id())
            .collect::<Result<Vec<_>>>()?;
        if edges.last().is_some_and(|previous| previous.id >= id) {
            return corrupt("history edges are not strictly sorted");
        }
        edges.push(Edge { id, rank, parents });
    }
    r.finish()?;
    Ok(edges)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edge(name: &str, parents: &[&str]) -> Edge {
        Edge {
            id: ContentId::of(name.as_bytes()),
            rank: 1,
            parents: parents
                .iter()
                .map(|p| ContentId::of(p.as_bytes()))
                .collect(),
        }
    }

    #[test]
    fn edges_round_trip_at_seventy_six_bytes_with_one_parent() {
        let bytes = encode_edges(&[edge("a", &["b"])]);
        assert_eq!(bytes.len(), 8 + 76);
        assert_eq!(decode_edges(&bytes).unwrap(), vec![edge("a", &["b"])]);
    }

    #[test]
    fn merging_keeps_every_distinct_edge() {
        let mut all = HistoryEdges {
            ops: vec![edge("a", &[])],
            manifests: vec![],
        };
        all.merge(HistoryEdges {
            ops: vec![edge("a", &[]), edge("b", &["a"])],
            manifests: vec![edge("m", &[])],
        });
        assert_eq!(all.ops.len(), 2);
        assert_eq!(all.len(), 3);
        assert!(decode_edges(&encode_edges(&all.ops)).is_ok());
    }
}
