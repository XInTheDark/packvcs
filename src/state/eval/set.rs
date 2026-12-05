//! A compact set of live-op positions, usable as a memo key.

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct OpSet {
    words: Vec<u64>,
}

impl OpSet {
    pub fn empty(capacity: usize) -> Self {
        OpSet {
            words: vec![0; capacity.div_ceil(64)],
        }
    }

    pub fn full(count: usize) -> Self {
        let mut set = OpSet::empty(count);
        (0..count).for_each(|i| set.insert(i));
        set
    }

    pub fn insert(&mut self, index: usize) {
        self.words[index / 64] |= 1 << (index % 64);
    }

    pub fn contains(&self, index: usize) -> bool {
        self.words
            .get(index / 64)
            .is_some_and(|w| w & (1 << (index % 64)) != 0)
    }

    pub fn union_with(&mut self, other: &OpSet) {
        for (word, theirs) in self.words.iter_mut().zip(&other.words) {
            *word |= theirs;
        }
    }

    pub fn intersect_with(&mut self, other: &OpSet) {
        for (word, theirs) in self.words.iter_mut().zip(&other.words) {
            *word &= theirs;
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = usize> + '_ {
        self.words.iter().enumerate().flat_map(|(index, word)| {
            (0..64)
                .filter(move |bit| word & (1 << bit) != 0)
                .map(move |bit| index * 64 + bit)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_operations_span_word_boundaries() {
        let mut a = OpSet::empty(130);
        a.insert(1);
        a.insert(64);
        a.insert(129);
        let mut b = OpSet::empty(130);
        b.insert(64);
        let mut both = a.clone();
        both.intersect_with(&b);
        assert_eq!(both.iter().collect::<Vec<_>>(), vec![64]);
        b.union_with(&a);
        assert_eq!(b, a);
        assert_eq!(OpSet::full(65).iter().count(), 65);
    }
}
