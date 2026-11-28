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

/// `Kit_TruthIsop_rec`, and `Kit_TruthIsop5_rec` below the first call whose top variable is
/// under 5 (`one_word`; the one-word form fetches no table words): a cover `c` with
/// `on <= func(c) <= on_dc`. `None` when the memory of the source is spent.
fn rec(on: &Tt, on_dc: &Tt, store: &mut Store, one_word: bool) -> Option<Cover> {
    let n = on.num_vars();
    if !one_word && !store.fetch(word_num(n)) {
        return None;
    }
    if on.is_zero() {
        return Some(Cover {
            cubes: Vec::new(),
            lits: 0,
            func: Tt::zero(n),
        });
    }
    if on_dc.is_one() {
        if !store.fetch(1) {
            return None;
        }
        return Some(Cover {
            cubes: vec![0],
            lits: 0,
            func: Tt::one(n),
        });
    }
    let var = (0..n)
        .rev()
        .find(|&v| on.depends_on(v) || on_dc.depends_on(v))?;
    let one_word = one_word || var < 5;
    let on0 = on.cofactor(var, false);
    let on1 = on.cofactor(var, true);
    let dc0 = on_dc.cofactor(var, false);
    let dc1 = on_dc.cofactor(var, true);
    let r0 = rec(&(&on0 & &!dc1.clone()), &dc0, store, one_word)?;
    let r1 = rec(&(&on1 & &!dc0.clone()), &dc1, store, one_word)?;
    let rest0 = &on0 & &!r0.func.clone();
    let rest1 = &on1 & &!r1.func.clone();
    let r2 = rec(&(&rest0 | &rest1), &(&dc0 & &dc1), store, one_word)?;
    let n_cubes = r0.cubes.len() + r1.cubes.len() + r2.cubes.len();
    if !store.fetch(n_cubes) {
        return None;
    }
    let mut cubes = Vec::with_capacity(n_cubes);
    cubes.extend(r0.cubes.iter().map(|c| c | neg_bit(var)));
    cubes.extend(r1.cubes.iter().map(|c| c | pos_bit(var)));
    cubes.extend(r2.cubes.iter().copied());
    let x = Tt::var(n, var);
    let func = &(&(&r0.func & &!x.clone()) | &(&r1.func & &x)) | &r2.func;
    let lits = r0.lits
        + r1.lits
        + r2.lits
        + u32::try_from(r0.cubes.len() + r1.cubes.len()).unwrap_or(u32::MAX);
    Some(Cover { cubes, lits, func })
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
    rec(on, on_dc, &mut Store { used: 0 }, false)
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
    let first = rec(f, f, &mut store, false)?;
    if first.cubes.is_empty() || (first.cubes.len() == 1 && first.cubes[0] == 0) {
        return Some(Isop {
            cubes: first.cubes,
            complemented: false,
        });
    }
    if try_both {
        let nf = !f.clone();
        if let Some(second) = rec(&nf, &nf, &mut store, false)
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
