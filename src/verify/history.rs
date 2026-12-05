//! The history layers must connect the current manifest to genesis and the op
//! frontier to every folded op.

use std::collections::BTreeSet;

use super::Report;
use super::load::Stored;
use crate::error::Result;
use crate::format::envelope::section;
use crate::format::hdag::decode_edges;
use crate::ids::ContentId;
use crate::repo::RepoView;
use crate::state::graph::Dag;

fn recorded(view: &RepoView, stored: &Stored) -> Result<(Dag, Dag)> {
    let mut manifests = Dag::default();
    let mut ops = Dag::default();
    for file in &view.effective.history_dag_layers {
        let Some(layer) = stored.layers.get(&file.path) else {
            continue;
        };
        manifests.extend(&decode_edges(&layer.section(section::LAYER_MANIFEST_DAG)?)?);
        ops.extend(&decode_edges(&layer.section(section::LAYER_OP_DAG)?)?);
    }
    Ok((manifests, ops))
}

/// Walks from `seeds` and reports nodes the layers do not record. A parentless
/// node must have rank zero.
fn connected(dag: &Dag, seeds: Vec<ContentId>, what: &str, report: &mut Report) {
    let mut queue = seeds;
    let mut seen = BTreeSet::new();
    while let Some(id) = queue.pop() {
        if !seen.insert(id) {
            continue;
        }
        if !dag.contains(&id) {
            report.problem(format!("history layers lack {what} {}", id.short()));
        } else if dag.parents(&id).is_empty() && dag.rank(&id) != Some(0) {
            report.problem(format!(
                "{what} {} has no path to the beginning",
                id.short()
            ));
        }
        queue.extend(dag.parents(&id));
    }
}

pub(super) fn check(view: &RepoView, stored: &Stored, report: &mut Report) {
    let (manifests, ops) = match recorded(view, stored) {
        Ok(found) => found,
        Err(e) => return report.problem(format!("history layers are unreadable: {e}")),
    };
    // Each current manifest's own layers record its parents, not itself.
    let parents = view
        .manifests
        .tips
        .iter()
        .flat_map(|id| view.snapshot.manifests[id].parent_manifests.clone())
        .collect();
    connected(&manifests, parents, "manifest", report);
    connected(&ops, view.effective.op_frontier.clone(), "op", report);
}
