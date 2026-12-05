//! Seeded random histories over several machines (SPEC §5.2.3). A failure prints
//! the seed and the actions taken; `PACKVCS_FUZZ_SEED` replays it.

mod actors;
mod chaos;
mod invariants;
mod quiesce;
mod rng;
mod stage;

use self::rng::Rng;
use self::stage::Stage;

/// Runs one history to its end, judging it after every step.
pub fn run_history(seed: u64) {
    let mut rng = Rng::new(seed);
    let mut stage = Stage::new(&mut rng);
    let steps = 50 + rng.below(151);
    eprintln!("history {seed}: {steps} steps");
    for step in 0..steps {
        stage.step(&mut rng, step);
        stage.judge(step);
    }
    quiesce::finish(&mut stage);
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;

    fn setting(name: &str, default: u64) -> u64 {
        std::env::var(name)
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(default)
    }

    /// `PACKVCS_FUZZ_HISTORIES=120` runs the full campaign.
    #[test]
    fn seeded_histories() {
        let first = setting("PACKVCS_FUZZ_SEED", 1);
        let count = setting("PACKVCS_FUZZ_HISTORIES", 6);
        let workers = std::thread::available_parallelism()
            .map_or(1, |n| n.get() / 2)
            .clamp(1, 4);
        let next = AtomicU64::new(0);
        let failed = Mutex::new(Vec::new());
        std::thread::scope(|scope| {
            for _ in 0..workers {
                scope.spawn(|| {
                    loop {
                        let n = next.fetch_add(1, Ordering::SeqCst);
                        if n >= count {
                            return;
                        }
                        let seed = first + n;
                        if std::panic::catch_unwind(|| run_history(seed)).is_err() {
                            failed.lock().expect("failures").push(seed);
                        }
                    }
                });
            }
        });
        let failed = failed.into_inner().expect("failures");
        assert!(
            failed.is_empty(),
            "failing seeds {failed:?}; replay one with PACKVCS_FUZZ_SEED=<seed> PACKVCS_FUZZ_HISTORIES=1"
        );
    }
}
