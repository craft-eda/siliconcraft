//! Truth tables of any number of variables, in words of 64 rows.
//!
//! Row `r` is bit `r % 64` of word `r / 64`; variable `i` is bit `i` of `r`. A table of `n <= 6`
//! variables is one word with only the low `2^n` bits used (the `u64` form of [`crate::npn`]).
//! Source for the layout and the operations: kitty `include/kitty/dynamic_truth_table.hpp` and
//! `operations.hpp` (`lsils/kitty`, MIT, taken with mockturtle at
//! `a3f817de4005ee6ae12b4dd1ffcf4a4f910691d7`, `lib/kitty/kitty/`). Restructured: one type for
//! every size instead of a static and a dynamic one.

use std::ops::{BitAnd, BitOr, BitXor, Not};

/// The rows where variable `i < 6` is 1, in one word.
const ONES: [u64; 6] = [
    0xAAAA_AAAA_AAAA_AAAA,
    0xCCCC_CCCC_CCCC_CCCC,
    0xF0F0_F0F0_F0F0_F0F0,
    0xFF00_FF00_FF00_FF00,
    0xFFFF_0000_FFFF_0000,
    0xFFFF_FFFF_0000_0000,
];

/// A truth table of `n` variables.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Tt {
    n: u8,
    words: Vec<u64>,
}

impl Tt {
    fn len_words(n: u8) -> usize {
        if n <= 6 { 1 } else { 1usize << (n - 6) }
    }

    fn mask(&self) -> u64 {
        if self.n >= 6 {
            u64::MAX
        } else {
            (1u64 << (1u32 << self.n)) - 1
        }
    }

    /// The constant 0 of `n` variables.
    #[must_use]
    pub fn zero(n: u8) -> Tt {
        Tt {
            n,
            words: vec![0; Tt::len_words(n)],
        }
    }

    /// The constant 1 of `n` variables.
    #[must_use]
    pub fn one(n: u8) -> Tt {
        !Tt::zero(n)
    }

    /// Variable `i` of `n` variables.
    ///
    /// # Panics
    /// When `i >= n`.
    #[must_use]
    pub fn var(n: u8, i: u8) -> Tt {
        assert!(i < n, "variable {i} of {n}");
        let mut t = Tt::zero(n);
        for (w, word) in t.words.iter_mut().enumerate() {
            *word = if i < 6 {
                ONES[usize::from(i)]
            } else if (w >> (i - 6)) & 1 == 1 {
                u64::MAX
            } else {
                0
            };
        }
        let m = t.mask();
        t.words[0] &= m;
        t
    }

    /// A table of `n` variables from its words (masked, `2^n` rows in words of 64).
    pub(crate) fn from_words(n: u8, words: Vec<u64>) -> Tt {
        debug_assert_eq!(words.len(), Tt::len_words(n));
        Tt { n, words }
    }

    /// A table of at most 6 variables from its `u64` form.
    ///
    /// # Panics
    /// When `n > 6`.
    #[must_use]
    pub fn from_u64(n: u8, f: u64) -> Tt {
        assert!(n <= 6, "{n} variables do not fit a word");
        let mut t = Tt { n, words: vec![f] };
        t.words[0] &= t.mask();
        t
    }

    /// The `u64` form of a table of at most 6 variables.
    #[must_use]
    pub fn to_u64(&self) -> Option<u64> {
        (self.n <= 6).then(|| self.words[0])
    }

    /// The number of variables.
    #[must_use]
    pub fn num_vars(&self) -> u8 {
        self.n
    }

    /// The words.
    #[must_use]
    pub fn words(&self) -> &[u64] {
        &self.words
    }

    /// The value at `row`.
    #[must_use]
    pub fn get(&self, row: usize) -> bool {
        (self.words[row / 64] >> (row % 64)) & 1 == 1
    }

    /// Sets the value at `row`.
    pub fn set(&mut self, row: usize, v: bool) {
        let (w, b) = (row / 64, row % 64);
        self.words[w] = (self.words[w] & !(1 << b)) | (u64::from(v) << b);
    }

    /// Whether the table is the constant 0.
    #[must_use]
    pub fn is_zero(&self) -> bool {
        self.words.iter().all(|&w| w == 0)
    }

    /// Whether the table is the constant 1.
    #[must_use]
    pub fn is_one(&self) -> bool {
        let m = self.mask();
        self.words.iter().all(|&w| w == m)
    }

    /// The number of rows at 1.
    #[must_use]
    pub fn count_ones(&self) -> u32 {
        self.words.iter().map(|w| w.count_ones()).sum()
    }

    /// The table with variable `i` negated: `t'(x) = t(x ^ e_i)`.
    ///
    /// # Panics
    /// When `i >= n`.
    #[must_use]
    pub fn flip(&self, i: u8) -> Tt {
        assert!(i < self.n, "variable {i} of {}", self.n);
        let mut out = self.clone();
        if i < 6 {
            let s = 1u32 << i;
            for w in &mut out.words {
                let z = !ONES[usize::from(i)];
                *w = ((*w & z) << s) | ((*w >> s) & z);
            }
        } else {
            let s = 1usize << (i - 6);
            for base in (0..self.words.len()).step_by(2 * s) {
                for k in 0..s {
                    out.words.swap(base + k, base + s + k);
                }
            }
        }
        let m = out.mask();
        out.words[0] &= m;
        out
    }

    /// The cofactor with variable `i` fixed to `v`, as a table of the same variables that no
    /// longer depends on `i`.
    ///
    /// # Panics
    /// When `i >= n`.
    #[must_use]
    pub fn cofactor(&self, i: u8, v: bool) -> Tt {
        let x = Tt::var(self.n, i);
        let keep = if v { x.clone() } else { !x };
        let part = self & &keep;
        let moved = part.flip(i);
        &part | &moved
    }

    /// Whether the table depends on variable `i`.
    #[must_use]
    pub fn depends_on(&self, i: u8) -> bool {
        self.cofactor(i, false) != self.cofactor(i, true)
    }
}

impl Not for Tt {
    type Output = Tt;
    fn not(mut self) -> Tt {
        let m = self.mask();
        for w in &mut self.words {
            *w = !*w;
        }
        self.words[0] &= m;
        self
    }
}

macro_rules! binop {
    ($tr:ident, $f:ident, $op:tt) => {
        impl $tr for &Tt {
            type Output = Tt;
            fn $f(self, o: &Tt) -> Tt {
                assert_eq!(self.n, o.n, "tables of different variables");
                Tt {
                    n: self.n,
                    words: self.words.iter().zip(&o.words).map(|(a, b)| a $op b).collect(),
                }
            }
        }
    };
}
binop!(BitAnd, bitand, &);
binop!(BitOr, bitor, |);
binop!(BitXor, bitxor, ^);

/// The rows where variable `i < 6` is 0, in one word.
const ZEROS: [u64; 6] = [
    0x5555_5555_5555_5555,
    0x3333_3333_3333_3333,
    0x0F0F_0F0F_0F0F_0F0F,
    0x00FF_00FF_00FF_00FF,
    0x0000_FFFF_0000_FFFF,
    0x0000_0000_FFFF_FFFF,
];

/// `f` with variables `i` and `i + 1` exchanged (`i + 1 < 6`).
fn swap_adjacent(f: u64, i: usize) -> u64 {
    let a = !ZEROS[i] & ZEROS[i + 1];
    let s = 1u32 << i;
    (f & !(a | (a << s))) | ((f & a) << s) | ((f >> s) & a)
}

/// The function `f` of `pos.len()` variables (low `2^len` bits) as a function of `n` variables,
/// where variable `j` of `f` becomes variable `pos[j]` (`pos` strictly increasing, below `n`,
/// `n <= 6`); the result does not depend on the other variables. This is the stretch of a cut
/// table to the leaves of a merged cut. Source: ABC `src/misc/extra/extraUtilTruth.c`
/// `Extra_TruthStretch` (`YosysHQ/abc` at `6c5104934c90eb3cdef9ea063318f7588908a185`): the same
/// adjacent swaps, the phase mask is a position list.
///
/// # Panics
/// When `pos` is not strictly increasing below `n` or `n > 6`.
#[must_use]
pub fn expand(f: u64, n: u8, pos: &[u8]) -> u64 {
    assert!(n <= 6, "{n} variables do not fit a word");
    assert!(
        pos.windows(2).all(|w| w[0] < w[1]) && pos.last().is_none_or(|&p| p < n),
        "positions {pos:?} of {n} variables"
    );
    let m = pos.len();
    let mut f = if m >= 6 {
        f
    } else {
        f & ((1u64 << (1u32 << m)) - 1)
    };
    // Repeat the table over the variables it does not read, so the swaps see a function of
    // all six variables.
    for s in m..6 {
        f |= f << (1u32 << s);
    }
    for (j, &p) in pos.iter().enumerate().rev() {
        for q in j..usize::from(p) {
            f = swap_adjacent(f, q);
        }
    }
    if n < 6 {
        f & ((1u64 << (1u32 << n)) - 1)
    } else {
        f
    }
}
