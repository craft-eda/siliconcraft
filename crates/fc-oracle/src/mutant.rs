//! Wrong readings of a system, as an engine or an importer could make them.
//!
//! Each [`Change`] gives a system that differs from the original on purpose. A generator is good
//! when each change alters a verdict on many of its systems: the tests count it.

use fc_ts::{Init, Ts, TsBuilder};

/// A wrong reading.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum Change {
    /// The assumptions are left out.
    DropAssumptions,
    /// Each assumption is read with the other polarity.
    NegateAssumptions,
    /// The fairness literals are left out.
    DropFairness,
    /// A free initial value is read as 0.
    FreeAsZero,
    /// A literal initial value is read as free.
    LitAsFree,
    /// A literal initial value is read as 0.
    LitAsZero,
}

/// `ts` with `change`.
///
/// # Panics
///
/// Only if the result is not a valid system, which is a bug here.
#[must_use]
pub fn mutate(ts: &Ts, change: Change) -> Ts {
    let mut b = TsBuilder::new(ts.num_inputs(), ts.num_regs());
    for n in 0..ts.num_nodes() {
        if let Some([x, y]) = ts.and_fanins(n) {
            b.and(x, y);
        }
    }
    for r in 0..ts.num_regs() {
        b.set_next(r, ts.reg_nexts()[r as usize]);
        let init = match (ts.reg_inits()[r as usize], change) {
            (Init::Free, Change::FreeAsZero) | (Init::Lit(_), Change::LitAsZero) => Init::Zero,
            (Init::Lit(_), Change::LitAsFree) => Init::Free,
            (other, _) => other,
        };
        b.set_init(r, init);
    }
    for &a in ts.assumptions() {
        match change {
            Change::DropAssumptions => {}
            Change::NegateAssumptions => b.assume(!a),
            _ => b.assume(a),
        }
    }
    for &s in ts.safety() {
        b.safety(s);
    }
    for k in 0..ts.num_justice() {
        b.justice(ts.justice(k).unwrap_or(&[]));
    }
    if change != Change::DropFairness {
        for &f in ts.fairness() {
            b.fairness(f);
        }
    }
    match b.build() {
        Ok(t) => t,
        Err(ds) => panic!("a mutant is not a system: {}", ds[0].message),
    }
}
