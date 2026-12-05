//! Choosing what to roll up so sizes stay geometric (SPEC §2.8.B.4).

use std::collections::BTreeSet;

#[derive(Clone, Debug)]
pub(super) struct Candidate {
    pub key: String,
    pub size: u64,
    /// Dead bytes per thousand.
    pub dead_permille: u64,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Rules {
    pub factor: u64,
    pub max_size: u64,
    pub dead_ratio_permille: u64,
    pub full: bool,
}

/// How many of the ascending `sizes` must be merged, together with `incoming`
/// bytes, so that each survivor is at least `factor` times all below it.
pub(super) fn rollup(sizes: &[u64], incoming: u64, factor: u64) -> usize {
    let mut below = incoming;
    let mut cut = 0;
    for (index, &size) in sizes.iter().enumerate() {
        if u128::from(size) < u128::from(factor) * u128::from(below) {
            cut = index + 1;
        }
        below = below.saturating_add(size);
    }
    cut
}

/// The existing packs to rewrite.
pub(super) fn select(
    mut candidates: Vec<Candidate>,
    incoming: u64,
    rules: Rules,
) -> BTreeSet<String> {
    if rules.full {
        return candidates.into_iter().map(|c| c.key).collect();
    }
    let mut selected: BTreeSet<String> = candidates
        .iter()
        .filter(|c| c.dead_permille > rules.dead_ratio_permille)
        .map(|c| c.key.clone())
        .collect();
    candidates.retain(|c| c.size < rules.max_size);
    candidates.sort_by(|a, b| a.size.cmp(&b.size).then_with(|| a.key.cmp(&b.key)));
    let sizes: Vec<u64> = candidates.iter().map(|c| c.size).collect();
    let cut = rollup(&sizes, incoming, rules.factor);
    selected.extend(candidates.into_iter().take(cut).map(|c| c.key));
    selected
}

pub(super) fn permille(dead: u64, total: u64) -> u64 {
    if total == 0 {
        return 0;
    }
    (u128::from(dead) * 1_000 / u128::from(total)) as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    const RULES: Rules = Rules {
        factor: 2,
        max_size: 1_000,
        dead_ratio_permille: 300,
        full: false,
    };

    fn candidate(key: &str, size: u64, dead: u64) -> Candidate {
        Candidate {
            key: key.into(),
            size,
            dead_permille: dead,
        }
    }

    #[test]
    fn a_geometric_progression_is_left_alone() {
        assert_eq!(rollup(&[1, 2, 6, 18], 0, 2), 0);
        assert_eq!(rollup(&[10], 0, 2), 0);
    }

    #[test]
    fn violations_roll_up_everything_below_them() {
        assert_eq!(rollup(&[5, 5, 100], 0, 2), 2);
        assert_eq!(rollup(&[1, 2, 10, 11], 0, 2), 4);
        assert_eq!(rollup(&[8, 100], 10, 2), 1);
        assert_eq!(rollup(&[u64::MAX], u64::MAX, 2), 1);
    }

    #[test]
    fn repeated_compaction_keeps_the_count_logarithmic() {
        let mut packs: Vec<u64> = Vec::new();
        for _ in 0..64 {
            packs.sort_unstable();
            let cut = rollup(&packs, 1, 2);
            let merged: u64 = packs.drain(..cut).sum::<u64>() + 1;
            packs.push(merged);
            assert!(packs.len() <= 8, "{packs:?}");
        }
    }

    #[test]
    fn large_packs_are_rewritten_only_when_mostly_dead() {
        let packs = vec![candidate("big", 5_000, 0), candidate("rotten", 5_000, 301)];
        assert_eq!(
            select(packs.clone(), 100, RULES),
            ["rotten".to_string()].into()
        );
        let full = Rules {
            full: true,
            ..RULES
        };
        assert_eq!(select(packs, 100, full).len(), 2);
    }

    #[test]
    fn dead_ratios_are_integer_permille() {
        assert_eq!(permille(1, 4), 250);
        assert_eq!(permille(0, 0), 0);
        assert_eq!(permille(u64::MAX, u64::MAX), 1_000);
    }
}
