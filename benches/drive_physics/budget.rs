//! Measurements against their budgets, and shared helpers.

use std::process::ExitCode;
use std::time::Duration;

#[derive(Default)]
pub struct Report {
    missed: usize,
}

impl Report {
    pub fn check(
        &mut self,
        bench: &str,
        what: &str,
        value: impl std::fmt::Display,
        ok: bool,
        budget: &str,
    ) {
        let verdict = if ok { "ok  " } else { "MISS" };
        println!("{verdict} {bench:<3} {what:<52} {value:<16} budget {budget}");
        self.missed += usize::from(!ok);
    }

    pub fn note(&self, bench: &str, what: &str, value: impl std::fmt::Display) {
        println!("     {bench:<3} {what:<52} {value}");
    }

    pub fn finish(self) -> ExitCode {
        if self.missed == 0 {
            println!("all budgets met");
            return ExitCode::SUCCESS;
        }
        println!("{} budgets missed", self.missed);
        ExitCode::FAILURE
    }
}

pub fn mib(bytes: u64) -> String {
    format!("{:.2} MiB", bytes as f64 / f64::from(1 << 20))
}

pub fn millis(time: Duration) -> String {
    format!("{} ms", time.as_millis())
}
