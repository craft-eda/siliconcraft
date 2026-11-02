//! The area estimate of a job: its ANDs and XORs priced by the smallest usable cell of each
//! class.
//!
//! The worker works on an AIG, where an XOR is three ANDs. To compare a job with its answer on
//! one scale, both are counted the same way: an XOR is found again in the AIG by its shape (an
//! AND of the complements of two ANDs with complementary operand pairs) and counted as one XOR. The price of an AND is the smallest usable 2-input AND in any
//! phase, and the price of an XOR the smallest usable XOR or XNOR (`MatchLib::estimate`).
//! Inverters are free: every edge may be complemented in the Bit IR.

use std::collections::HashMap;

use sc_api::diag::Diagnostic;
use sc_bit::aiger::Aig;

use crate::codes::SYN0301;
use crate::matchlib::MatchLib;

/// The gates of an AIG, with each XOR shape counted as one XOR.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Census {
    /// The ANDs that are not the top or a private child of an XOR shape.
    pub ands: u32,
    /// The XOR shapes.
    pub xors: u32,
    /// All ANDs of the AIG, the ANDs of a shape included.
    pub aig_ands: u32,
}

impl Census {
    /// The sum of two counts.
    #[must_use]
    pub fn plus(self, other: Census) -> Census {
        Census {
            ands: self.ands.saturating_add(other.ands),
            xors: self.xors.saturating_add(other.xors),
            aig_ands: self.aig_ands.saturating_add(other.aig_ands),
        }
    }
}

/// The price of a 2-input AND and of a 2-input XOR, in square microns.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Prices {
    /// The smallest usable AND in any phase.
    pub and2: f64,
    /// The smallest usable XOR or XNOR.
    pub xor2: f64,
}

impl Prices {
    /// The prices of `lib`.
    ///
    /// # Errors
    /// `SYN0301` when no usable cell is a 2-input AND in any phase, or none is an XOR or
    /// XNOR: the estimate would have to guess a price.
    pub fn of(lib: &MatchLib) -> Result<Prices, Diagnostic> {
        let e = lib.estimate();
        let missing = |what: &str| {
            Diagnostic::new(
                SYN0301,
                format!(
                    "no usable cell is a 2-input {what}, in any input phase, so the area of a \
                     logic optimisation job cannot be estimated"
                ),
            )
        };
        let and2 = e.and2_um2.ok_or_else(|| missing("AND"))?;
        let xor2 = e.xor2_um2.ok_or_else(|| missing("XOR or XNOR"))?;
        Ok(Prices { and2, xor2 })
    }

    /// The area of a census.
    #[must_use]
    pub fn area(&self, c: Census) -> f64 {
        f64::from(c.ands) * self.and2 + f64::from(c.xors) * self.xor2
    }
}

/// Counts the gates of `aig`.
///
/// An AND `g = !x & !y` is an XOR shape when `x` and `y` are ANDs with the operands `(a, b)`
/// and `(!a, !b)` over the same two variables, in either order. It counts as one XOR. A child
/// that only `g` reads counts with it, so an isolated shape is three ANDs for one XOR; a child
/// that something else reads stays an AND, as in a half adder whose `a & b` is also the carry.
/// The AIG may be in any order.
#[must_use]
pub fn census(aig: &Aig) -> Census {
    let n = aig.ands.len();
    let index: HashMap<u32, usize> = aig
        .ands
        .iter()
        .enumerate()
        .map(|(k, g)| (g.lhs >> 1, k))
        .collect();
    let mut reads = vec![0u32; n];
    let operands = aig
        .ands
        .iter()
        .flat_map(|g| [g.rhs0, g.rhs1])
        .chain(aig.outputs.iter().copied())
        .chain(aig.latches.iter().map(|l| l.next));
    for lit in operands {
        if let Some(&k) = index.get(&(lit >> 1)) {
            reads[k] += 1;
        }
    }
    let mut xors = 0u32;
    let mut absorbed = 0u32;
    for g in &aig.ands {
        if g.rhs0 & 1 == 0 || g.rhs1 & 1 == 0 {
            continue;
        }
        let (Some(&kx), Some(&ky)) = (index.get(&(g.rhs0 >> 1)), index.get(&(g.rhs1 >> 1))) else {
            continue;
        };
        let (x, y) = (&aig.ands[kx], &aig.ands[ky]);
        if kx != ky && complementary_pairs([x.rhs0, x.rhs1], [y.rhs0, y.rhs1]) {
            xors += 1;
            // A child that only this AND reads goes with it; a shared child stays an AND.
            absorbed += u32::from(reads[kx] == 1) + u32::from(reads[ky] == 1);
        }
    }
    let total = u32::try_from(n).unwrap_or(u32::MAX);
    Census {
        ands: total.saturating_sub(xors).saturating_sub(absorbed),
        xors,
        aig_ands: total,
    }
}

/// Whether `[p, q]` and `[r, s]` are the operands `(a, b)` and `(!a, !b)` of two ANDs over two
/// different variables, with the operands in either order.
fn complementary_pairs(x: [u32; 2], y: [u32; 2]) -> bool {
    let [p, q] = x;
    if p >> 1 == q >> 1 {
        return false;
    }
    let flipped = |a: u32, b: u32| a >> 1 == b >> 1 && a != b;
    (flipped(p, y[0]) && flipped(q, y[1])) || (flipped(p, y[1]) && flipped(q, y[0]))
}
