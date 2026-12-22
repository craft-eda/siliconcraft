//! Bit-blasting of three-state drivers and of the resolution of several of them.
//!
//! A net that a three-state driver drives carries, besides its value (`v` and `x`), a drive
//! literal per bit: `v` is 1 when the bit is driven, `x` is 1 when it is unknown whether it is
//! driven (an x enable), and `v` implies not `x`. A bit that is not driven has no defined value;
//! the value rail then is whatever the formulas give and a consumer must look at the drive first.
//! The drive is an enable, not a z rail: no operator reads it, and an operator that can read a
//! bit that may be z is refused by the caller ([`super::Refusal::ZOperand`]).
//!
//! The rules (IEEE 1800-2023 6.6.1, Table 6-2, p. 92; an x enable merges as 11.4.11, Table 11-20,
//! p. 285):
//!
//! - [`driver`]: the bit is driven where the enable is 1, and its value is the data. An x enable
//!   gives an unknown drive and an x value.
//! - [`resolve`]: the bit is driven when some driver is driven for sure; it is unknown whether
//!   it is driven when no driver is driven for sure and some driver is unknown. The value is x
//!   when a driver that may drive has an x value, when the drivers that may drive disagree, or
//!   when none may drive. Otherwise it is the common value.
//!
//! The value rail follows the rule of [`super::logic`]: the data of a driver, and the or of the
//! value rails of the drivers that may drive. The drive itself is no value rail: its `v` is 0
//! for an x enable, because it says "driven for sure" and the miter and [`resolve`] read it so.
//!
//! In the two-valued encoding the x literals are `Lit::FALSE` on the way in, so only the value
//! of a conflict (and of a bit that no driver drives) is x, and that is a free value there.
//!
//! The cost is linear in the number of driver bits.

use super::logic::G;
use super::{Encoding, XLit};
use crate::aig::{AigBuilder, Lit};

/// The drive and the value of the bits of one three-state driver: `en` is its enable (the first
/// bit is used) and `d` the data.
#[must_use]
pub fn driver(en: XLit, d: &[XLit], enc: Encoding, aig: &mut AigBuilder) -> (Vec<XLit>, Vec<XLit>) {
    let mut g = G::new(aig);
    let drive = XLit {
        v: g.and(en.v, !en.x),
        x: en.x,
    };
    let values = d
        .iter()
        .map(|b| {
            let x = g.or(b.x, en.x);
            let bit = XLit { v: b.v, x };
            match enc {
                Encoding::Dual => bit,
                Encoding::Two => g.defined(bit),
            }
        })
        .collect::<Vec<_>>();
    (values, vec![drive; d.len()])
}

/// The drive and the value of a net with several drivers. `values` and `drives` hold the bits
/// of each driver, all of the same width.
#[must_use]
pub fn resolve(
    values: &[&[XLit]],
    drives: &[&[XLit]],
    enc: Encoding,
    aig: &mut AigBuilder,
) -> (Vec<XLit>, Vec<XLit>) {
    let width = values.first().map_or(0, |v| v.len());
    let mut g = G::new(aig);
    let mut out_values = Vec::with_capacity(width);
    let mut out_drives = Vec::with_capacity(width);
    for j in 0..width {
        let (mut on, mut unknown, mut value) = (Lit::FALSE, Lit::FALSE, Lit::FALSE);
        let (mut some_x, mut some_1, mut some_0, mut may) =
            (Lit::FALSE, Lit::FALSE, Lit::FALSE, Lit::FALSE);
        for (val, drv) in values.iter().zip(drives) {
            let (v, dr) = (val[j], drv[j]);
            on = g.or(on, dr.v);
            unknown = g.or(unknown, dr.x);
            // A driver that may drive: driven for sure, or unknown.
            let mays = g.or(dr.v, dr.x);
            may = g.or(may, mays);
            let x = g.and(mays, v.x);
            some_x = g.or(some_x, x);
            let one = g.and(mays, v.v);
            value = g.or(value, one);
            let defined_1 = g.and(one, !v.x);
            some_1 = g.or(some_1, defined_1);
            let defined = g.and(mays, !v.x);
            let defined_0 = g.and(defined, !v.v);
            some_0 = g.or(some_0, defined_0);
        }
        let conflict = g.and(some_1, some_0);
        let none = !may;
        let x = g.or_all([some_x, conflict, none]);
        let bit = XLit { v: value, x };
        out_values.push(match enc {
            Encoding::Dual => bit,
            Encoding::Two => g.defined(bit),
        });
        out_drives.push(XLit {
            v: on,
            x: g.and(!on, unknown),
        });
    }
    (out_values, out_drives)
}
