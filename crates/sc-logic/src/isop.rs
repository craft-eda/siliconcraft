//! Irredundant sum of products (ISOP) of a truth table: the Minato-Morreale recursion, ported
//! from ABC `Kit_TruthIsop`.
//!
//! Source: ABC `src/bool/kit/kitIsop.c` (`Kit_TruthIsop`, `Kit_TruthIsop_rec`,
//! `Kit_TruthIsop5_rec`) of `berkeley-abc/abc` at `bd23a971519f70b1a8dbb8d0a2c0574eeb69af69`
//! (the ABC of `nix/abc.nix`). The method is Minato, "Fast generation of irredundant
//! sum-of-products forms from binary decision diagrams", SASIMI 1992, in the form of Morreale,
//! "Partitioned list algorithms for prime implicant determination from canonical forms", IEEE
//! Trans. Computers 1970 (the on-set and the care set are the two bounds of the cover). Kitty
//! `include/kitty/isop.hpp` (`lsils/kitty`, MIT, with mockturtle at
//! `a3f817de4005ee6ae12b4dd1ffcf4a4f910691d7`) is the same recursion on the topmost variable;
//! this is the one copy for both.
//!
//! The recursion takes the topmost variable the on-set or the care set depends on, solves the
//! two cofactors with the care set of the other side as a don't care, and covers what is left
//! with the cubes that do not read the variable. The cover is prime and irredundant. A cube is
//! a `u32` with two bits per variable: bit `2k` when variable `k` is read negative (the
//! cofactor 0 branch), bit `2k + 1` when it is read positive; the empty cube (all bits 0) is
//! the constant 1.
//!
//! Restructured against the source: one recursion on [`Tt`] for every size (ABC has a
//! one-word copy for up to 5 variables, `Kit_TruthIsop5_rec`, that does the same on a `u32`);
//! the cover is a `Vec` of cubes; the memory limit of the source (`KIT_ISOP_MEM_LIMIT`, words of
//! intermediate storage, where the source gives up) is a counter of the same words, so the
//! same functions fail.

use crate::tt::Tt;

/// The intermediate memory of the source, in `u32` words (`KIT_ISOP_MEM_LIMIT`).
const MEM_LIMIT: usize = 1 << 20;

/// The most variables a cube holds.
pub const MAX_VARS: u8 = 16;

/// A cube: two bits per variable.
pub type Cube = u32;

/// The cube bit of variable `v` read negative.
#[must_use]
pub const fn neg_bit(v: u8) -> Cube {
    1 << (2 * v as u32)
}

/// The cube bit of variable `v` read positive.
#[must_use]
pub const fn pos_bit(v: u8) -> Cube {
    1 << (2 * v as u32 + 1)
}

/// A cover with its function.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cover {
    /// The cubes, in the order of the recursion.
    pub cubes: Vec<Cube>,
    /// The number of literals as the source counts them: the literals of the cubes of the
    /// cofactors plus one for every cube that gets the variable (`Kit_Sop_t.nLits`). It is not
    /// the sum of the literals of the cubes of a cover with the constant 1 cube.
    pub lits: u32,
    /// The function of the cover.
    pub func: Tt,
}

/// The result of [`isop`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Isop {
    /// The cubes of the cover.
    pub cubes: Vec<Cube>,
    /// Whether the cover is the one of the complemented function.
    pub complemented: bool,
}

struct Store {
    used: usize,
}

impl Store {
    /// `Vec_IntFetch`: false when the memory is spent.
    fn fetch(&mut self, words: usize) -> bool {
        if self.used + words > MEM_LIMIT {
            return false;
        }
        self.used += words;
        true
    }
}

/// `Kit_TruthWordNum`: the `u32` words of a table of `n` variables.
fn word_num(n: u8) -> usize {
    if n <= 5 { 1 } else { 1usize << (n - 5) }
}

/// The rows where variable `i < 6` is 1, in one word.
const ONES: [u64; 6] = [
    0xAAAA_AAAA_AAAA_AAAA,
    0xCCCC_CCCC_CCCC_CCCC,
    0xF0F0_F0F0_F0F0_F0F0,
    0xFF00_FF00_FF00_FF00,
    0xFFFF_0000_FFFF_0000,
    0xFFFF_FFFF_0000_0000,
];

/// The recursion on words. Every table of the recursion lives in `arena`, a stack of tables of
/// `nw` words (one allocation for the whole run; a call leaves its answer on top of the stack),
/// so the recursion allocates nothing per call. Sized by the table of the cone, never by the
/// network.
struct Rec {
    n: u8,
    nw: usize,
    mask: u64,
    store: Store,
    cubes: Vec<Cube>,
    arena: Vec<u64>,
}

impl Rec {
    /// The table at `at` as a range.
    fn range(&self, at: usize) -> std::ops::Range<usize> {
        at..at + self.nw
    }

    fn push_zero(&mut self) -> usize {
        let at = self.arena.len();
        self.arena.resize(at + self.nw, 0);
        at
    }

    fn is_zero(&self, at: usize) -> bool {
        self.arena[self.range(at)].iter().all(|&w| w == 0)
    }

    fn is_one(&self, at: usize) -> bool {
        self.arena[self.range(at)].iter().all(|&w| w == self.mask)
    }

    /// Whether the table at `at` depends on variable `v`.
    fn depends_on(&self, at: usize, v: u8) -> bool {
        let t = &self.arena[self.range(at)];
        if v < 6 {
            let s = 1u32 << v;
            t.iter()
                .any(|&w| (w ^ (w >> s)) & !ONES[usize::from(v)] != 0)
        } else {
            let s = 1usize << (v - 6);
            (0..t.len())
                .step_by(2 * s)
                .any(|base| (0..s).any(|k| t[base + k] != t[base + s + k]))
        }
    }

    /// Pushes the cofactor of the table at `at` with variable `v` fixed to `val`.
    fn push_cofactor(&mut self, at: usize, v: u8, val: bool) -> usize {
        let to = self.push_zero();
        if v < 6 {
            let s = 1u32 << v;
            let ones = ONES[usize::from(v)];
            for k in 0..self.nw {
                let w = self.arena[at + k];
                self.arena[to + k] = if val {
                    let p = w & ones;
                    p | (p >> s)
                } else {
                    let p = w & !ones;
                    p | (p << s)
                };
            }
        } else {
            let s = 1usize << (v - 6);
            for base in (0..self.nw).step_by(2 * s) {
                for k in 0..s {
                    let w = self.arena[at + base + if val { s } else { 0 } + k];
                    self.arena[to + base + k] = w;
                    self.arena[to + base + s + k] = w;
                }
            }
        }
        to
    }

    /// Pushes `a & !b` (`not_b`) or `a & b`.
    fn push_and(&mut self, a: usize, b: usize, not_b: bool) -> usize {
        let to = self.push_zero();
        for k in 0..self.nw {
            let y = self.arena[b + k];
            self.arena[to + k] = self.arena[a + k] & if not_b { !y } else { y };
        }
        to
    }

    /// [`Rec::rec`] for a table of one word: every table that reads only the variables below 6
    /// (every word of such a table is the same, so the call runs on the first word and the
    /// answer is repeated by the caller). No arena: the tables are `u64` values.
    fn rec1(&mut self, on: u64, on_dc: u64, top: u8, one_word: bool) -> Option<(u64, u32)> {
        if !one_word && !self.store.fetch(word_num(self.n)) {
            return None;
        }
        if on == 0 {
            return Some((0, 0));
        }
        if on_dc == self.mask {
            if !self.store.fetch(1) {
                return None;
            }
            self.cubes.push(0);
            return Some((self.mask, 0));
        }
        let dep = |w: u64, v: u8| (w ^ (w >> (1u32 << v))) & !ONES[usize::from(v)] != 0;
        let var = (0..top).rev().find(|&v| dep(on, v) || dep(on_dc, v))?;
        let one_word = one_word || var < 5;
        let (s, ones) = (1u32 << var, ONES[usize::from(var)]);
        let cof = |w: u64, val: bool| {
            if val {
                let p = w & ones;
                p | (p >> s)
            } else {
                let p = w & !ones;
                p | (p << s)
            }
        };
        let (on0, on1) = (cof(on, false), cof(on, true));
        let (dc0, dc1) = (cof(on_dc, false), cof(on_dc, true));
        let c0 = self.cubes.len();
        let (f0, l0) = self.rec1(on0 & !dc1, dc0, var, one_word)?;
        let c1 = self.cubes.len();
        let (f1, l1) = self.rec1(on1 & !dc0, dc1, var, one_word)?;
        let c2 = self.cubes.len();
        let (f2, l2) = self.rec1((on0 & !f0) | (on1 & !f1), dc0 & dc1, var, one_word)?;
        if !self.store.fetch(self.cubes.len() - c0) {
            return None;
        }
        for c in &mut self.cubes[c0..c1] {
            *c |= neg_bit(var);
        }
        for c in &mut self.cubes[c1..c2] {
            *c |= pos_bit(var);
        }
        let f = (f0 & !ones) | (f1 & ones) | f2;
        Some((f, l0 + l1 + l2 + u32::try_from(c2 - c0).unwrap_or(u32::MAX)))
    }

    /// `Kit_TruthIsop_rec`, and `Kit_TruthIsop5_rec` below the first call whose top variable is
    /// under 5 (`one_word`; the one-word form fetches no table words): a cover `c` with
    /// `on <= func(c) <= on_dc`; the cubes are appended to `self.cubes`, the function is the
    /// table left on top of the arena, and the number of literals is returned. `None` when the
    /// memory of the source is spent.
    fn rec(&mut self, on: usize, on_dc: usize, top: u8, one_word: bool) -> Option<u32> {
        if top <= 6 {
            let (f, l) = self.rec1(self.arena[on], self.arena[on_dc], top, one_word)?;
            let at = self.arena.len();
            self.arena.resize(at + self.nw, f);
            return Some(l);
        }
        let n = self.n;
        if !one_word && !self.store.fetch(word_num(n)) {
            return None;
        }
        if self.is_zero(on) {
            self.push_zero();
            return Some(0);
        }
        if self.is_one(on_dc) {
            if !self.store.fetch(1) {
                return None;
            }
            self.cubes.push(0);
            let at = self.push_zero();
            let m = self.mask;
            self.arena[at..at + self.nw].fill(m);
            return Some(0);
        }
        // The tables of a call read no variable from `top` up (the caller split on `top` and
        // the variables above it were free already), so the scan starts below it.
        let var = (0..top)
            .rev()
            .find(|&v| self.depends_on(on, v) || self.depends_on(on_dc, v))?;
        let one_word = one_word || var < 5;
        let base = self.arena.len();
        let on0 = self.push_cofactor(on, var, false);
        let on1 = self.push_cofactor(on, var, true);
        let dc0 = self.push_cofactor(on_dc, var, false);
        let dc1 = self.push_cofactor(on_dc, var, true);
        let c0 = self.cubes.len();
        let t = self.push_and(on0, dc1, true);
        let l0 = self.rec(t, dc0, var, one_word)?;
        let r0 = self.arena.len() - self.nw;
        let c1 = self.cubes.len();
        let t = self.push_and(on1, dc0, true);
        let l1 = self.rec(t, dc1, var, one_word)?;
        let r1 = self.arena.len() - self.nw;
        let c2 = self.cubes.len();
        let rest0 = self.push_and(on0, r0, true);
        let rest1 = self.push_and(on1, r1, true);
        let u = self.push_zero();
        let d = self.push_zero();
        for k in 0..self.nw {
            self.arena[u + k] = self.arena[rest0 + k] | self.arena[rest1 + k];
            self.arena[d + k] = self.arena[dc0 + k] & self.arena[dc1 + k];
        }
        let l2 = self.rec(u, d, var, one_word)?;
        let r2 = self.arena.len() - self.nw;
        let n_cubes = self.cubes.len() - c0;
        if !self.store.fetch(n_cubes) {
            return None;
        }
        for c in &mut self.cubes[c0..c1] {
            *c |= neg_bit(var);
        }
        for c in &mut self.cubes[c1..c2] {
            *c |= pos_bit(var);
        }
        let out = self.push_zero();
        for k in 0..self.nw {
            let x = if var < 6 {
                ONES[usize::from(var)]
            } else if (k >> (var - 6)) & 1 == 1 {
                u64::MAX
            } else {
                0
            };
            self.arena[out + k] =
                (self.arena[r0 + k] & !x) | (self.arena[r1 + k] & x) | self.arena[r2 + k];
        }
        let m = self.mask;
        self.arena[out] &= m;
        self.arena.copy_within(out..out + self.nw, base);
        self.arena.truncate(base + self.nw);
        Some(l0 + l1 + l2 + u32::try_from(c2 - c0).unwrap_or(u32::MAX))
    }
}

/// Runs [`Rec::rec`] on two tables with the memory counter `store`.
fn run(on: &Tt, on_dc: &Tt, store: &mut Store) -> Option<Cover> {
    let n = on.num_vars();
    let nw = on.words().len();
    let mut r = Rec {
        n,
        nw,
        mask: if n >= 6 {
            u64::MAX
        } else {
            (1u64 << (1u32 << n)) - 1
        },
        store: Store { used: store.used },
        cubes: Vec::new(),
        arena: Vec::with_capacity(nw * 16),
    };
    r.arena.extend_from_slice(on.words());
    r.arena.extend_from_slice(on_dc.words());
    let lits = r.rec(0, nw, n, false)?;
    store.used = r.store.used;
    let func = Tt::from_words(n, r.arena[r.arena.len() - nw..].to_vec());
    Some(Cover {
        cubes: r.cubes,
        lits,
        func,
    })
}

/// The cover between `on` and `on_dc` (`Kit_TruthIsop_rec` with the on-set and the care set):
/// prime, irredundant, `on <= func <= on_dc`. `None` when the memory of the source is spent.
///
/// # Panics
/// When the tables have different numbers of variables, more than [`MAX_VARS`] variables, or
/// the on-set is not inside the care set.
#[must_use]
pub fn isop_between(on: &Tt, on_dc: &Tt) -> Option<Cover> {
    assert_eq!(on.num_vars(), on_dc.num_vars(), "tables of different sizes");
    assert!(on.num_vars() <= MAX_VARS, "{} variables", on.num_vars());
    assert!(
        (on & &!on_dc.clone()).is_zero(),
        "on-set outside the care set"
    );
    run(on, on_dc, &mut Store { used: 0 })
}

/// `Kit_TruthIsop`: the ISOP of `f`; with `try_both` also of its complement, which is taken
/// when it has fewer cubes, or as many and fewer literals. A constant gives its cover without
/// the second try. `None` when the memory of the source is spent in the first cover (a
/// complement that does not fit is not taken).
///
/// # Panics
/// With more than [`MAX_VARS`] variables.
#[must_use]
pub fn isop(f: &Tt, try_both: bool) -> Option<Isop> {
    assert!(f.num_vars() <= MAX_VARS, "{} variables", f.num_vars());
    let mut store = Store { used: 0 };
    let first = run(f, f, &mut store)?;
    if first.cubes.is_empty() || (first.cubes.len() == 1 && first.cubes[0] == 0) {
        return Some(Isop {
            cubes: first.cubes,
            complemented: false,
        });
    }
    if try_both {
        let nf = !f.clone();
        if let Some(second) = run(&nf, &nf, &mut store)
            && (first.cubes.len() > second.cubes.len()
                || (first.cubes.len() == second.cubes.len() && first.lits > second.lits))
        {
            return Some(Isop {
                cubes: second.cubes,
                complemented: true,
            });
        }
    }
    Some(Isop {
        cubes: first.cubes,
        complemented: false,
    })
}

/// The function of a cover of `n` variables.
#[must_use]
pub fn cover_function(cubes: &[Cube], n: u8) -> Tt {
    let mut f = Tt::zero(n);
    for &c in cubes {
        let mut t = Tt::one(n);
        for v in 0..n {
            if c & neg_bit(v) != 0 {
                t = &t & &!Tt::var(n, v);
            }
            if c & pos_bit(v) != 0 {
                t = &t & &Tt::var(n, v);
            }
        }
        f = &f | &t;
    }
    f
}
