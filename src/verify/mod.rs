//! A full audit of what a repository stores (SPEC §5.2.2).
//!
//! The audit downloads every referenced file straight from the backend and builds
//! its own indexes, so it shares only the format decoders with the engine.

mod closure;
mod history;
mod layers;
mod load;
mod metadata;
mod packs;

use crate::error::Result;
use crate::repo::{Guard, Repository};

#[derive(Clone, Debug, Default)]
pub struct Report {
    pub containers: usize,
    pub objects: usize,
    pub chunks: usize,
    /// Violations of the storage invariants.
    pub problems: Vec<String>,
    /// Observations that are legitimate states, such as pushes still arriving.
    pub notes: Vec<String>,
}

impl Report {
    pub fn is_clean(&self) -> bool {
        self.problems.is_empty()
    }

    fn problem(&mut self, message: impl Into<String>) {
        self.problems.push(message.into());
    }

    fn note(&mut self, message: impl Into<String>) {
        self.notes.push(message.into());
    }
}

/// Audits every file the current state depends on.
pub fn verify(repo: &Repository) -> Result<Report> {
    let view = repo.view(Guard::Reader)?;
    let mut report = Report::default();
    metadata::check(repo, &view, &mut report)?;
    let stored = load::Stored::load(repo, &view, &mut report)?;
    packs::check(repo, &stored, &mut report);
    closure::check(repo, &view, &stored, &mut report);
    layers::check(repo, &view, &stored, &mut report);
    history::check(&view, &stored, &mut report);
    Ok(report)
}

#[cfg(test)]
mod tests;
