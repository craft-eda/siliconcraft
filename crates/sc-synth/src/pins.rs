//! The constants that a named pin keeps out of the facts of the ports.
//!
//! [`port_meet_bits`] finds the input bits of a module that every instance ties to the same
//! constant while a constraint names the pin, so `port_constants` left the constant out; one
//! note [`meet_notes`] (`SYN0140`) tells it. One scan of the instances of the modules with a
//! named pin (serial, edit-sized next to the work around it). The results do not depend on the
//! thread count.

use std::collections::{BTreeMap, BTreeSet};

use craft_api::diag::Diagnostic;
use craft_bit::{BModuleId, BitIr, BitPortDir, Lit};

use crate::codes::SYN0140;

/// The most bits a note names; the rest is counted.
const NAMED: usize = 8;

/// For each module that is no top and has a bit in `pins`, the input bits of `pins` (by position
/// among its input bits, ascending) that every instance ties to the same constant: one entry for
/// each bit, in module and bit order. `ir` is the Bit IR after the propagation, so these are the
/// facts that the pins kept out. One scan of the instances of the modules; `ir` is not changed.
#[must_use]
pub fn port_meet_bits(
    ir: &BitIr,
    tops: &[BModuleId],
    pins: &crate::specialise::PinKeep,
) -> Vec<(BModuleId, u32)> {
    let wanted: BTreeSet<BModuleId> = pins
        .iter()
        .filter(|(m, out, _)| !out && !tops.contains(m))
        .map(|&(m, _, _)| m)
        .collect();
    if wanted.is_empty() {
        return Vec::new();
    }
    // Per boundary: the constant at each input pin, `None` once two instances differ or one
    // connects a signal.
    let mut ties: BTreeMap<BModuleId, Vec<Option<Lit>>> = BTreeMap::new();
    for p in ir.modules() {
        for i in ir.insts_of(p) {
            let c = ir.inst_callee(i);
            if !wanted.contains(&c) {
                continue;
            }
            let pins = ir.inst_inputs(i);
            match ties.get_mut(&c) {
                None => {
                    let first = pins
                        .iter()
                        .map(|&l| (l == Lit::TRUE || l == Lit::FALSE).then_some(l))
                        .collect();
                    ties.insert(c, first);
                }
                Some(t) => {
                    for (k, slot) in t.iter_mut().enumerate() {
                        if *slot != pins.get(k).copied() {
                            *slot = None;
                        }
                    }
                }
            }
        }
    }
    let mut out = Vec::new();
    for (m, t) in ties {
        for (k, slot) in t.iter().enumerate() {
            if slot.is_some() && pins.contains(&(m, false, k)) {
                out.push((m, u32::try_from(k).unwrap_or(u32::MAX)));
            }
        }
    }
    out
}

/// The name of the input bit at position `index` of module `m`, as `name[bit]`.
fn input_name(ir: &BitIr, m: BModuleId, index: u32) -> String {
    ir.ports_of(m)
        .into_iter()
        .map(|p| ir.port_info(p))
        .filter(|p| p.dir == BitPortDir::In)
        .nth(index as usize)
        .map_or_else(
            || format!("input {index}"),
            |p| craft_core::names::bus_bit_name(ir.str(p.name), p.bit),
        )
}

/// The note `SYN0140` for each module of `bits` (see [`port_meet_bits`]): its count of input
/// bits and the names of the first of them.
#[must_use]
pub fn meet_notes(ir: &BitIr, bits: &[(BModuleId, u32)]) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    let mut at = 0;
    while at < bits.len() {
        let m = bits[at].0;
        let end = bits[at..]
            .iter()
            .position(|(o, _)| *o != m)
            .map_or(bits.len(), |k| at + k);
        let group = &bits[at..end];
        let names: Vec<String> = group
            .iter()
            .take(NAMED)
            .map(|&(_, i)| input_name(ir, m, i))
            .collect();
        let more = group.len().saturating_sub(NAMED);
        let tail = if more > 0 {
            format!(" and {more} more")
        } else {
            String::new()
        };
        out.push(Diagnostic::new(
            SYN0140,
            format!(
                "module {}: {} tied to the same constant at every occurrence, not used because a constraint names the pin: {}{tail}",
                ir.module_name(m),
                if group.len() == 1 {
                    "1 input bit is".to_owned()
                } else {
                    format!("{} input bits are", group.len())
                },
                names.join(", "),
            ),
        ));
        at = end;
    }
    out
}
