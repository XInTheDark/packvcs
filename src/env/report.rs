//! Destination for warnings, notes and progress.

use std::collections::HashSet;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

pub trait Reporter: Send + Sync {
    fn warn(&self, message: &str);

    /// Something worth telling that is not a problem.
    fn note(&self, message: &str) {
        self.warn(message);
    }

    /// A progress line, replacing the one before; `done` keeps it.
    fn status(&self, _line: &str, _done: bool) {}

    /// Whether progress lines are wanted at all.
    fn show_progress(&self, _show: bool) {}
}

/// Prints each distinct warning once per process.
#[derive(Default)]
pub struct StderrReporter {
    seen: Mutex<HashSet<String>>,
    progress: AtomicBool,
}

impl Reporter for StderrReporter {
    fn warn(&self, message: &str) {
        let mut seen = self.seen.lock().unwrap_or_else(|e| e.into_inner());
        if seen.insert(message.to_string()) {
            eprintln!("packvcs: warning: {message}");
        }
    }

    fn note(&self, message: &str) {
        eprintln!("packvcs: {message}");
    }

    fn status(&self, line: &str, done: bool) {
        if self.progress.load(Ordering::Relaxed) {
            let end = if done { "\n" } else { "" };
            // Trailing spaces cover what a longer line before left behind.
            eprint!("\rpackvcs: {line}    {end}");
        }
    }

    fn show_progress(&self, show: bool) {
        self.progress.store(show, Ordering::Relaxed);
    }
}

/// Collects messages so callers can inspect them.
#[derive(Default)]
pub struct MemoryReporter {
    messages: Mutex<Vec<String>>,
}

impl MemoryReporter {
    pub fn messages(&self) -> Vec<String> {
        self.messages
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn contains(&self, needle: &str) -> bool {
        self.messages().iter().any(|m| m.contains(needle))
    }
}

impl Reporter for MemoryReporter {
    fn warn(&self, message: &str) {
        self.messages
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(message.to_string());
    }
}
