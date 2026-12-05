//! Performance and Drive-physics budgets `B1`–`B6` (SPEC §5.4).
//!
//! ```bash
//! cargo bench            # all of them
//! cargo bench -- B2 B4   # some
//! ```
//!
//! Budgets that count calls and bytes are deterministic; timing budgets depend on
//! the machine. The process exits non-zero if any budget is missed.

mod budget;
mod chunking;
mod delta;
mod geometric;
mod large;

use std::process::ExitCode;

use budget::Report;

fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    if let Some(log) = arguments.iter().position(|a| a == delta::CHILD) {
        delta::pack_a_large_text_blob(&arguments[log + 1..]);
        return ExitCode::SUCCESS;
    }
    let wanted: Vec<&str> = arguments
        .iter()
        .map(String::as_str)
        .filter(|a| a.starts_with('B'))
        .collect();
    let selected = |name: &str| wanted.is_empty() || wanted.contains(&name);
    let mut report = Report::default();
    if selected("B2") {
        chunking::b2(&mut report);
    }
    if selected("B3") {
        delta::b3(&mut report);
    }
    if selected("B4") {
        geometric::b4(&mut report);
    }
    if selected("B5") {
        large::b5_divergent_heads(&mut report);
    }
    if ["B1", "B5", "B6"].into_iter().any(selected) {
        large::on_a_large_repository(&mut report, &selected);
    }
    report.finish()
}
