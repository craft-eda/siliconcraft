//! The swap of two input pins of one cell: pins of the same logic function trade their nets.
//!
//! [`commutative`] is the one rule for both sides of the edit: the candidate generator of
//! `opt.repair_timing` asks it before it proposes a swap, and the independent check of an edit
//! ([`mod@crate::verify`]) asks it again, from the operation log, before it accepts the two moved
//! pins as a swap.

use sc_core::id::LibCellId;
use sc_db::LibSet;
use sc_db::library::{FnVar, Function};

/// Whether swapping the variables of pins `pin_a` and `pin_b` leaves a truth table as it is. Both pins
/// are variables of it, or neither; a function that is not a truth table is not judged.
#[must_use]
pub fn symmetric(function: &Function, pin_a: u16, pin_b: u16) -> bool {
    let Function::TruthTable { vars, bits } = function else {
        return false;
    };
    let pos = |pin: u16| vars.iter().position(|v| *v == FnVar::Pin(pin));
    match (pos(pin_a), pos(pin_b)) {
        (None, None) => true,
        (Some(ia), Some(ib)) => {
            let rows = 1_u32 << vars.len();
            (0..rows).all(|row| {
                let (bit_a, bit_b) = ((row >> ia) & 1, (row >> ib) & 1);
                let swapped = (row & !(1 << ia) & !(1 << ib)) | (bit_b << ia) | (bit_a << ib);
                (bits >> row) & 1 == (bits >> swapped) & 1
            })
        }
        _ => false,
    }
}

/// Whether the pins `pin_a` and `pin_b` of `cell` are interchangeable: both are signal input
/// pins of the cell, every output function and every three-state condition is symmetric in
/// them, and the cell is not sequential.
#[must_use]
pub fn commutative(libs: &LibSet, cell: LibCellId, pin_a: u16, pin_b: u16) -> bool {
    use sc_db::library::{PinDirection, PinUse};
    let m = libs.master(cell);
    if m.seq.is_some() || pin_a == pin_b {
        return false;
    }
    let input = |p: u16| {
        m.pins
            .get(usize::from(p))
            .is_some_and(|q| q.direction == PinDirection::Input && q.use_ == PinUse::Signal)
    };
    if !input(pin_a) || !input(pin_b) {
        return false;
    }
    let mut any = false;
    for p in &m.pins {
        for f in [&p.function, &p.three_state].into_iter().flatten() {
            any = true;
            if !symmetric(f, pin_a, pin_b) {
                return false;
            }
        }
    }
    any
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tt(vars: &[u16], f: impl Fn(u32) -> bool) -> Function {
        let bits = (0..1_u32 << vars.len()).fold(0_u64, |b, r| b | (u64::from(f(r)) << r));
        Function::TruthTable {
            vars: vars.iter().map(|&p| FnVar::Pin(p)).collect(),
            bits,
        }
    }

    #[test]
    fn pins_of_an_and_trade_and_the_pin_of_an_or_with_an_and_do_not() {
        // (A0 & A1) | B0 over the pins 0, 1, 2.
        let f = tt(&[0, 1, 2], |r| (r & 1 == 1 && r & 2 == 2) || r & 4 == 4);
        assert!(symmetric(&f, 0, 1));
        assert!(!symmetric(&f, 0, 2));
        assert!(!symmetric(&f, 1, 2));
        // A pin that is no variable trades with another that is none.
        assert!(symmetric(&f, 5, 6));
        assert!(!symmetric(&f, 0, 6));
    }
}
