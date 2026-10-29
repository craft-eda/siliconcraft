//! Bit-blasting of tristate drivers.
//!
//! Not written yet: every op is an internal refusal.

use super::{Encoding, Refusal, XLit};
use crate::aig::AigBuilder;
use crate::ir::Op;
use crate::rules::Rules;

/// Blasts one node of this class: the operand bits, bit 0 first, and the result width.
///
/// # Errors
///
/// Always an internal refusal until the blaster is written.
pub fn blast(
    op: &Op,
    _args: &[&[XLit]],
    _width: u32,
    _enc: Encoding,
    _rules: &Rules,
    _aig: &mut AigBuilder,
) -> Result<Vec<XLit>, Refusal> {
    Err(Refusal::internal(
        "tristate",
        format!("the tristate blaster does not handle {op:?} yet"),
    ))
}
