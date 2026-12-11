//! A progress line for a transfer of known size.

use std::sync::atomic::{AtomicU64, Ordering};

use super::Reporter;

/// Smaller transfers finish before a line about them would help.
const WORTH_SHOWING: u64 = 1 << 20;

pub struct Meter<'a> {
    reporter: &'a dyn Reporter,
    verb: &'static str,
    total: u64,
    done: AtomicU64,
    /// The last percentage shown.
    shown: AtomicU64,
}

/// `12.3 MiB`.
pub fn mebibytes(bytes: u64) -> String {
    format!("{:.1} MiB", bytes as f64 / f64::from(1 << 20))
}

impl<'a> Meter<'a> {
    /// `None` when the transfer is too small to be worth reporting.
    pub fn new(reporter: &'a dyn Reporter, verb: &'static str, total: u64) -> Option<Self> {
        (total >= WORTH_SHOWING).then(|| Meter {
            reporter,
            verb,
            total,
            done: AtomicU64::new(0),
            shown: AtomicU64::new(0),
        })
    }

    pub fn add(&self, bytes: u64) {
        let done = self.done.fetch_add(bytes, Ordering::Relaxed) + bytes;
        let percent = done.min(self.total) * 100 / self.total;
        if percent < 100 && percent >= self.shown.load(Ordering::Relaxed) + 2 {
            self.shown.store(percent, Ordering::Relaxed);
            self.reporter.status(&self.line(percent), false);
        }
    }

    pub fn finish(&self) {
        self.reporter.status(&self.line(100), true);
    }

    fn line(&self, percent: u64) -> String {
        format!("{} {}: {percent}%", self.verb, mebibytes(self.total))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[derive(Default)]
    struct Lines(Mutex<Vec<(String, bool)>>);

    impl Reporter for Lines {
        fn warn(&self, _message: &str) {}

        fn status(&self, line: &str, done: bool) {
            self.0.lock().unwrap().push((line.to_string(), done));
        }
    }

    #[test]
    fn only_sizeable_transfers_are_shown_and_end_complete() {
        let lines = Lines::default();
        assert!(Meter::new(&lines, "downloading", 10).is_none());
        let meter = Meter::new(&lines, "downloading", 4 << 20).unwrap();
        (0..4).for_each(|_| meter.add(1 << 20));
        meter.finish();
        let shown = lines.0.lock().unwrap();
        assert_eq!(shown[0], ("downloading 4.0 MiB: 25%".to_string(), false));
        assert_eq!(
            *shown.last().unwrap(),
            ("downloading 4.0 MiB: 100%".to_string(), true)
        );
    }
}
