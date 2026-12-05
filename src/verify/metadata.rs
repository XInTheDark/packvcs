//! Manifest and op files must hash to their names.

use super::Report;
use crate::backend::get_bytes;
use crate::error::Result;
use crate::ids::ContentId;
use crate::meta::layout::{FileClass, MANIFESTS, OPS, classify};
use crate::repo::{RepoView, Repository};

const MAX_METADATA: u64 = 256 << 20;

pub(super) fn check(repo: &Repository, view: &RepoView, report: &mut Report) -> Result<()> {
    let listing = &view.snapshot.listing;
    for path in listing.paths_in(MANIFESTS).chain(listing.paths_in(OPS)) {
        let id = match classify(path) {
            Some(FileClass::Manifest { id, .. } | FileClass::Op { id }) => id,
            _ => continue,
        };
        match get_bytes(repo.backend(), path, MAX_METADATA) {
            Ok(bytes) if ContentId::of(&bytes) == id => {}
            Ok(_) => report.problem(format!("{path} does not match its name")),
            Err(e) if repo.backend().stat(path, false)?.is_none() => {
                report.note(format!("{path} disappeared during the audit: {e}"));
            }
            Err(e) => return Err(e),
        }
    }
    note_arriving(view, report);
    Ok(())
}

fn note_arriving(view: &RepoView, report: &mut Report) {
    let why = |files: Option<String>| files.map(|f| format!(": {f}")).unwrap_or_default();
    for id in &view.ops.pending {
        let files = view
            .snapshot
            .ops
            .get(id)
            .and_then(|op| view.listing.describe_unavailable(op.files()));
        report.note(format!(
            "push {} is still arriving{}",
            id.short(),
            why(files)
        ));
    }
    for id in view
        .manifests
        .pending
        .difference(&view.manifests.superseded)
    {
        let files = view
            .listing
            .describe_unavailable(view.snapshot.manifests[id].required_files());
        report.note(format!(
            "manifest {} is still arriving{}",
            id.short(),
            why(files)
        ));
    }
}
