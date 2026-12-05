//! Destination for non-fatal warnings.

use std::collections::HashSet;
use std::sync::Mutex;

pub trait Reporter: Send + Sync {
    fn warn(&self, message: &str);
}

/// Prints each distinct warning once per process.
#[derive(Default)]
pub struct StderrReporter {
    seen: Mutex<HashSet<String>>,
}

impl Reporter for StderrReporter {
    fn warn(&self, message: &str) {
        let mut seen = self.seen.lock().unwrap_or_else(|e| e.into_inner());
        if seen.insert(message.to_string()) {
            eprintln!("packvcs: warning: {message}");
        }
    }
}

/// Collects warnings so callers can inspect them.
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
