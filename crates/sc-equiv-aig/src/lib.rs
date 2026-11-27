//! The and-inverter graph of the equivalence checker: the builder, the name tables, the AIGER
//! writer and the trace evaluation.
#![allow(
    unreachable_pub,
    reason = "ratchet in xtask/ratchet.toml: make the item pub(crate) or re-export it"
)]

pub mod aig;
pub mod names;
pub mod trace;
pub mod vcd;
pub mod write;

pub use aig::{Aig, AigBuilder, AigError, Init, LatchId, Lit};
pub use names::{NameTable, RailMap, Side};

pub use trace::{
    Claim, Evaluation, Model, ShapeError, Trace, TraceError, TraceFormatError, TraceVerdict,
    check_trace, eval, first_hits, read_trace, write_trace,
};
pub use vcd::write_vcd;
pub use write::{Form, file_vars, write};

#[cfg(test)]
mod testutil {
    use crate::aig::{Aig, Init, Lit};

    /// A 2-bit counter with output `hi` (q1) and bad `three` (q1 and q0).
    pub fn counter() -> (Aig, [Lit; 2]) {
        let mut b = Aig::builder();
        let q0 = b.latch("q0", Init::Zero);
        let q1 = b.latch("q1", Init::Zero);
        let (l0, l1) = (b.latch_lit(q0), b.latch_lit(q1));
        let both = b.and(l1, l0);
        let none = b.and(!l1, !l0);
        let xor = b.and(!both, !none);
        b.set_next(q0, !l0);
        b.set_next(q1, xor);
        b.output("hi", l1);
        b.bad("three", both);
        (b.finish().unwrap_or_else(|e| panic!("{e}")), [l0, l1])
    }
}
