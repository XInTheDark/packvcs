//! Instrumentation counters and a rough model of Drive's speed.

use std::collections::BTreeMap;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Call {
    List,
    Stat,
    Get,
    Put,
    Delete,
}

const PER_CALL: Duration = Duration::from_millis(150);
const BYTES_PER_SECOND: u64 = 20_000_000;

#[derive(Clone, Debug, Default)]
pub struct Stats {
    calls: BTreeMap<Call, u64>,
    pub bytes_uploaded: u64,
    pub bytes_downloaded: u64,
    downloaded_from: BTreeMap<String, u64>,
    downloaded_by_path: BTreeMap<String, u64>,
}

impl Stats {
    pub(super) fn count(&mut self, call: Call) {
        *self.calls.entry(call).or_default() += 1;
    }

    pub fn calls(&self, call: Call) -> u64 {
        self.calls.get(&call).copied().unwrap_or(0)
    }

    pub(super) fn received(&mut self, path: &str, bytes: u64) {
        let directory = path.split('/').next().unwrap_or(path).to_string();
        *self.downloaded_from.entry(directory).or_default() += bytes;
        *self.downloaded_by_path.entry(path.to_string()).or_default() += bytes;
        self.bytes_downloaded += bytes;
    }

    /// Bytes downloaded from files of one repository directory.
    pub fn downloaded_from(&self, directory: &str) -> u64 {
        self.downloaded_from.get(directory).copied().unwrap_or(0)
    }

    /// Bytes downloaded from one exact remote path.
    pub fn downloaded_of(&self, path: &str) -> u64 {
        self.downloaded_by_path.get(path).copied().unwrap_or(0)
    }

    pub fn total_calls(&self) -> u64 {
        self.calls.values().sum()
    }

    /// What these calls and transfers would cost against real Drive.
    pub fn simulated_wall_time(&self) -> Duration {
        let bytes = self.bytes_uploaded + self.bytes_downloaded;
        let transfer = Duration::from_secs_f64(bytes as f64 / BYTES_PER_SECOND as f64);
        PER_CALL * u32::try_from(self.total_calls()).unwrap_or(u32::MAX) + transfer
    }
}
