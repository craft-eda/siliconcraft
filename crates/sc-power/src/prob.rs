//! Signal probability and transition density of one logic function, for independent inputs.
//!
//! The method is the transition density method (Najm, IEEE TCAD 12(2), 1993): with independent
//! inputs `x_i` of signal probability `p_i` and transition density `d_i`, the output `y = f(x)`
//! has the probability `P(y)` (the sum over the minterms of `f` of the product of the `p_i`)
//! and the density
//!
//! `D(y) = sum_i P(df/dx_i) * d_i`, with `df/dx_i = f(x_i = 1) xor f(x_i = 0)`.
//!
//! Both are exact for the function and independent inputs, evaluated on the truth table: the
//! cost of one function is `n * 2^n` steps for `n` variables, at most `n` = [`MAX_VARS`].
//! The inputs of a net are not independent in a real design (reconvergent fan-out); the report
//! states the assumption.

use sc_db::library::{FnVar, Function};

/// The most variables of a function the method evaluates (a truth table of `2^12` bits).
pub const MAX_VARS: usize = 12;

/// Truth table words of the first six variables: bit `i` of `MASKS[k]` is bit `k` of `i`.
const MASKS: [u64; 6] = [
    0xAAAA_AAAA_AAAA_AAAA,
    0xCCCC_CCCC_CCCC_CCCC,
    0xF0F0_F0F0_F0F0_F0F0,
    0xFF00_FF00_FF00_FF00,
    0xFFFF_0000_FFFF_0000,
    0xFFFF_FFFF_0000_0000,
];

/// A logic function as a truth table over its variables. Variable `i` is bit `i` of the row
/// index; bit `r` of the table is the output in row `r`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Table {
    vars: Vec<FnVar>,
    words: Vec<u64>,
}

impl Table {
    /// The truth table of `f`, `None` when `f` has more than [`MAX_VARS`] variables (the caller
    /// raises `PWR0003`, which names the cell).
    #[must_use]
    pub fn of(f: &Function) -> Option<Table> {
        match f {
            Function::TruthTable { vars, bits } => {
                if vars.len() > MAX_VARS {
                    return None;
                }
                let rows = 1_usize << vars.len();
                let mask = if rows >= 64 {
                    u64::MAX
                } else {
                    (1_u64 << rows) - 1
                };
                Some(Table {
                    vars: vars.clone(),
                    words: vec![bits & mask],
                })
            }
            Function::Aig(a) => {
                if a.vars.len() > MAX_VARS {
                    return None;
                }
                Some(Table {
                    vars: a.vars.clone(),
                    words: aig_words(a),
                })
            }
        }
    }

    /// A table from its variables and rows (`2^n` bits in words of 64, row `r` is bit `r % 64`
    /// of word `r / 64`).
    pub(crate) fn from_parts(vars: Vec<FnVar>, words: Vec<u64>) -> Table {
        debug_assert!(
            vars.len() <= MAX_VARS && words.len() == (1_usize << vars.len()).div_ceil(64)
        );
        Table { vars, words }
    }

    /// The variables, in the order of the probability and density slices.
    #[must_use]
    pub fn vars(&self) -> &[FnVar] {
        &self.vars
    }

    pub(crate) fn bit(&self, r: usize) -> bool {
        self.words[r / 64] >> (r % 64) & 1 == 1
    }

    /// The probability that the output is 1, for the input probabilities `p`, one per variable.
    ///
    /// # Panics
    /// When `p` has fewer entries than the function has variables.
    #[must_use]
    pub fn prob(&self, p: &[f64]) -> f64 {
        let n = self.vars.len();
        with_weights(n, |w| {
            weights(n, p, None, w);
            sum_rows(self, w, None)
        })
    }

    /// The transition density of the output, for the input probabilities `p` and densities `d`.
    ///
    /// # Panics
    /// When `p` or `d` has fewer entries than the function has variables.
    #[must_use]
    pub fn density(&self, p: &[f64], d: &[f64]) -> f64 {
        let n = self.vars.len();
        let mut total = 0.0;
        for (i, &di) in d.iter().enumerate().take(n) {
            if di == 0.0 {
                continue;
            }
            let diff = with_weights(n, |w| {
                weights(n, p, Some(i), w);
                sum_rows(self, w, Some(i))
            });
            total += diff * di;
        }
        total
    }

    /// The probability, over the other variables, that the output is 1 with variable `state`
    /// at 0 and 0 with it at 1: an input assignment for which a register whose stored state
    /// is that variable toggles by itself. The probability of variable `state` is not read.
    ///
    /// # Panics
    /// When `p` has fewer entries than the function has variables.
    #[must_use]
    pub(crate) fn flips(&self, state: usize, p: &[f64]) -> f64 {
        let n = self.vars.len();
        let bit = 1_usize << state;
        with_weights(n, |w| {
            weights(n, p, Some(state), w);
            let mut s = 0.0;
            for (r, &wr) in w.iter().enumerate() {
                if r & bit == 0 && self.bit(r) && !self.bit(r | bit) {
                    s += wr;
                }
            }
            s
        })
    }
}

/// The truth table words of an and-inverter graph of at most [`MAX_VARS`] variables.
fn aig_words(a: &sc_db::library::Aig) -> Vec<u64> {
    let n = a.vars.len();
    let nw = (1_usize << n).div_ceil(64);
    let mut nodes: Vec<Vec<u64>> = Vec::with_capacity(1 + n + a.ands.len());
    nodes.push(vec![0; nw]);
    for k in 0..n {
        nodes.push(
            (0..nw)
                .map(|w| {
                    if let Some(mask) = MASKS.get(k) {
                        *mask
                    } else if (w >> (k - 6)) & 1 == 1 {
                        u64::MAX
                    } else {
                        0
                    }
                })
                .collect(),
        );
    }
    let lit = |nodes: &[Vec<u64>], l: u32, w: usize| -> u64 {
        let v = nodes[(l >> 1) as usize][w];
        if l & 1 == 1 { !v } else { v }
    };
    for and in &a.ands {
        let v: Vec<u64> = (0..nw)
            .map(|w| lit(&nodes, and[0], w) & lit(&nodes, and[1], w))
            .collect();
        nodes.push(v);
    }
    let mut out: Vec<u64> = (0..nw).map(|w| lit(&nodes, a.output, w)).collect();
    if n < 6 {
        out[0] &= (1_u64 << (1_usize << n)) - 1;
    }
    out
}

/// Runs `f` on a zeroed weight buffer for `n` variables: the stack for up to 6, else the heap.
fn with_weights<R>(n: usize, f: impl FnOnce(&mut [f64]) -> R) -> R {
    if n <= 6 {
        let mut buf = [0.0_f64; 64];
        f(&mut buf[..1 << n])
    } else {
        let mut buf = vec![0.0_f64; 1 << n];
        f(&mut buf)
    }
}

/// The weight of each row: the product over the variables of `p_i` where the row has the bit
/// and `1 - p_i` where it has not. With `skip = Some(i)` the factor of variable `i` is 1.
fn weights(n: usize, p: &[f64], skip: Option<usize>, w: &mut [f64]) {
    assert!(p.len() >= n, "a probability for every variable");
    w[0] = 1.0;
    for (i, &pi) in p.iter().enumerate().take(n) {
        let (hi, lo) = if skip == Some(i) {
            (1.0, 1.0)
        } else {
            (pi, 1.0 - pi)
        };
        let half = 1_usize << i;
        for r in (0..half).rev() {
            let base = w[r];
            w[r + half] = base * hi;
            w[r] = base * lo;
        }
    }
}

/// With `diff = None` the sum of the weights of the rows where the output is 1; with
/// `Some(i)` the sum over the rows without bit `i` of the weight where the output differs
/// from the row with bit `i`.
fn sum_rows(t: &Table, w: &[f64], diff: Option<usize>) -> f64 {
    let mut s = 0.0;
    match diff {
        None => {
            for (r, &wr) in w.iter().enumerate() {
                if t.bit(r) {
                    s += wr;
                }
            }
        }
        Some(i) => {
            let bit = 1_usize << i;
            for (r, &wr) in w.iter().enumerate() {
                if r & bit == 0 && t.bit(r) != t.bit(r | bit) {
                    s += wr;
                }
            }
        }
    }
    s
}

/// The probability that the output of `f` is 1, for the input probabilities `p`, one per
/// variable of `f` in the order of its variable list. `None` for a function of more than
/// [`MAX_VARS`] variables.
///
/// # Panics
/// When `p` has fewer entries than `f` has variables.
#[must_use]
pub fn signal_prob(f: &Function, p: &[f64]) -> Option<f64> {
    Some(Table::of(f)?.prob(p))
}

/// The transition density in toggles per time unit of `d`, of the output of `f`: the sum over
/// the inputs of the probability of the Boolean difference times the density of the input.
/// `None` for a function of more than [`MAX_VARS`] variables.
///
/// # Panics
/// When `p` or `d` has fewer entries than `f` has variables.
#[must_use]
pub fn transition_density(f: &Function, p: &[f64], d: &[f64]) -> Option<f64> {
    Some(Table::of(f)?.density(p, d))
}
