//! Random input patterns: 64 patterns per `u64` word, one row per input.

/// The `SplitMix64` output function (Steele, Lea and Flood, OOPSLA 2014).
const fn mix(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

const GOLDEN: u64 = 0x9E37_79B9_7F4A_7C15;

/// Input patterns: row `i` holds the values of input `i`, 64 patterns per word.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Patterns {
    words: u32,
    rows: Vec<u64>,
}

impl Patterns {
    /// One pattern: input `i` takes `bits[i]`. It fills bit 0 of one word per input.
    #[must_use]
    pub fn from_bits(bits: &[bool]) -> Patterns {
        Patterns {
            words: 1,
            rows: bits.iter().map(|&b| u64::from(b)).collect(),
        }
    }

    /// Patterns from `rows`, input after input, `words` words each. `None` when `rows` does
    /// not hold a whole number of inputs of `words` words, or `words` is 0.
    #[must_use]
    pub fn from_rows(words: u32, rows: Vec<u64>) -> Option<Patterns> {
        (words > 0 && rows.len().is_multiple_of(words as usize)).then_some(Patterns { words, rows })
    }

    /// The number of inputs (rows).
    #[must_use]
    pub fn inputs(&self) -> u32 {
        u32::try_from(self.rows.len() / self.words.max(1) as usize).unwrap_or(u32::MAX)
    }

    /// The number of words per row.
    #[must_use]
    pub fn words(&self) -> u32 {
        self.words
    }

    /// The row of input `i`.
    ///
    /// # Panics
    /// Panics when `i` is not an input.
    #[must_use]
    pub fn row(&self, i: u32) -> &[u64] {
        let w = self.words as usize;
        &self.rows[i as usize * w..(i as usize + 1) * w]
    }

    /// The row of input `i`, to change.
    ///
    /// # Panics
    /// Panics when `i` is not an input.
    pub fn row_mut(&mut self, i: u32) -> &mut [u64] {
        let w = self.words as usize;
        &mut self.rows[i as usize * w..(i as usize + 1) * w]
    }

    /// The value of input `i` in pattern `p` (word `p / 64`, bit `p % 64`).
    ///
    /// # Panics
    /// Panics when `i` or `p` is out of range.
    #[must_use]
    pub fn bit(&self, i: u32, p: u32) -> bool {
        self.row(i)[(p / 64) as usize] >> (p % 64) & 1 == 1
    }
}

/// `words` words of random patterns for `inputs` inputs. Each row has its own `SplitMix64`
/// stream, seeded from `seed` and the row number, so a row does not depend on the number of
/// inputs. The same arguments give the same patterns on every machine.
#[must_use]
pub fn patterns(seed: u64, inputs: u32, words: u32) -> Patterns {
    keyed(seed, (0..inputs).map(u64::from), words)
}

/// `words` words of random patterns, one row per key. The row of a key is a function of the
/// seed and the key alone, so it does not depend on the other keys or on the order: a row
/// keyed by a node ID is the same in every cone that reads the node. `patterns` keys the rows
/// by their number.
#[must_use]
pub fn keyed(seed: u64, keys: impl IntoIterator<Item = u64>, words: u32) -> Patterns {
    let keys = keys.into_iter();
    let mut rows = Vec::with_capacity(keys.size_hint().0 * words as usize);
    for key in keys {
        let mut state = mix(seed ^ mix(key));
        for _ in 0..words {
            state = state.wrapping_add(GOLDEN);
            rows.push(mix(state));
        }
    }
    Patterns { words, rows }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_arguments_same_patterns() {
        assert_eq!(patterns(7, 5, 3), patterns(7, 5, 3));
        assert_ne!(patterns(7, 5, 3), patterns(8, 5, 3));
    }

    #[test]
    fn a_row_does_not_depend_on_the_input_count() {
        let (a, b) = (patterns(1, 2, 4), patterns(1, 9, 4));
        assert_eq!(a.row(1), b.row(1));
        assert_ne!(a.row(0), a.row(1));
        assert_eq!((a.inputs(), a.words()), (2, 4));
    }

    #[test]
    fn splitmix64_matches_the_reference_stream() {
        // The reference generator seeded with 0 steps its state by the golden constant
        // before each output; its first two outputs are these.
        assert_eq!(mix(GOLDEN), 0xE220_A839_7B1D_CDAF);
        assert_eq!(mix(GOLDEN.wrapping_mul(2)), 0x6E78_9E6A_A1B9_65F4);
    }

    #[test]
    fn rows_are_taken_as_given() {
        let p = Patterns::from_rows(2, vec![1, 2, 3, 4]).unwrap();
        assert_eq!((p.inputs(), p.words()), (2, 2));
        assert_eq!(p.row(1), [3, 4]);
        assert!(Patterns::from_rows(2, vec![1, 2, 3]).is_none());
        assert!(Patterns::from_rows(0, vec![]).is_none());
    }

    #[test]
    fn bits_are_read_back() {
        let p = Patterns::from_bits(&[true, false, true]);
        assert_eq!(p.inputs(), 3);
        assert!(p.bit(0, 0) && !p.bit(1, 0) && p.bit(2, 0));
        let r = patterns(3, 1, 2);
        assert_eq!(r.bit(0, 65), r.row(0)[1] >> 1 & 1 == 1);
    }
}
