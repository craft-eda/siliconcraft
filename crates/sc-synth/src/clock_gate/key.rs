//! The clock trace, the classes and the keys of the register bits.
//!
//! Each register bit is looked at on its own: its clock is followed to a module input, and the
//! bit gets a class or a [`Key`]. The work is a pure function of the Bit IR and the libraries, so
//! chunks of registers run in parallel and the result is the same at any thread count.

use sc_bit::{BitIr, CellId, Lit, NodeId, NodeKind, SeqId};
use sc_db::LibSet;
use sc_db::library::{GateEdge, Repeater};

use super::GateClass;

/// The most steps of a clock trace: a longer chain is not traced.
const MAX_TRACE: u32 = 1 << 12;

/// What a clock trace found.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum Trace {
    /// A module input through clock gates, library gate cells and buffers, with no inversion.
    Traced,
    /// A module input, with an inversion on the way.
    Falling,
    /// Anything else.
    NotTraced,
}

/// Follows `clk` to a module input.
///
/// A complemented literal and an inverter are inversions: with any of them the trace ends in
/// `Falling` (the pass gates rising-edge registers only). A clock gate, a latch-based rising
/// library gate cell (through its clock pin, when the literal is its gated output) and a library
/// buffer or inverter are passed; anything else is `NotTraced`.
pub(crate) fn trace(ir: &BitIr, libs: Option<&LibSet>, clk: Lit) -> Trace {
    let mut l = clk;
    let mut inverted = false;
    for _ in 0..MAX_TRACE {
        if l.is_compl() {
            inverted = true;
            l = l.not();
        }
        let n = l.node();
        match ir.node_kind(n) {
            NodeKind::Input => {
                return if inverted {
                    Trace::Falling
                } else {
                    Trace::Traced
                };
            }
            NodeKind::ClockGate => {
                let Some(next) = ir.seq_of(n).and_then(|s| ir.seq_info(s).clk) else {
                    return Trace::NotTraced;
                };
                l = next;
            }
            NodeKind::CellOut => {
                let Some(libs) = libs else {
                    return Trace::NotTraced;
                };
                let Some((next, inverts)) = through_cell(ir, libs, n) else {
                    return Trace::NotTraced;
                };
                inverted |= inverts;
                l = next;
            }
            _ => return Trace::NotTraced,
        }
    }
    Trace::NotTraced
}

/// The input literal that the fixed-cell output `n` passes on as a clock, and whether it inverts
/// it: the clock pin of a latch-based rising clock-gate cell for its gated output, the input of
/// a buffer or an inverter.
fn through_cell(ir: &BitIr, libs: &LibSet, n: NodeId) -> Option<(Lit, bool)> {
    let [cell, k] = ir.fanins(n).map(Lit::raw);
    let cell = CellId::new(cell);
    let (ins, outs) = ir.cell_master_pins(cell);
    let out_pin = *outs.get(k as usize)?;
    let master = libs.master(ir.cell_libcell(cell));
    let inputs = ir.cell_inputs(cell);
    let from_pin = |pin: u16| {
        let at = ins.iter().position(|&p| p == pin)?;
        inputs.get(at).copied()
    };
    if let Some(cg) = master.seq.as_ref().and_then(|s| s.clock_gate) {
        return (cg.latch_based && cg.edge == GateEdge::Rising && cg.out == out_pin)
            .then(|| from_pin(cg.clock))
            .flatten()
            .map(|l| (l, false));
    }
    let rep = master.repeater()?;
    (rep.output == out_pin)
        .then(|| from_pin(rep.input))
        .flatten()
        .map(|l| (l, rep.kind == Repeater::Inverter))
}

/// What puts two flops in one group: the same module, the same clock literal (which fixes root,
/// edge and chain), the same enable literal and the same synchronous control that wins over the
/// enable.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Key {
    pub clk: Lit,
    pub en: Lit,
    pub srst: Option<Lit>,
}

/// What the look at one register bit found.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// The bit is in a class already.
    Class(GateClass),
    /// The bit may join a group.
    Key(Key),
}

/// A register bit and what was found about it.
pub(crate) type Found = (NodeId, SeqId, Outcome);

/// Looks at the register `n`: its class, or its key. A flop with a clock that is traced, and
/// an enable that is not constant, has a key.
pub(crate) fn look(ir: &BitIr, libs: Option<&LibSet>, n: NodeId) -> Option<Found> {
    let seq = ir.seq_of(n)?;
    let info = ir.seq_info(seq);
    let outcome = if info.kind == NodeKind::Latch {
        Outcome::Class(GateClass::Latch)
    } else {
        let clk = info.clk?;
        match trace(ir, libs, clk) {
            Trace::Falling => Outcome::Class(GateClass::FallingEdge),
            Trace::NotTraced => Outcome::Class(GateClass::ClockNotTraced),
            Trace::Traced => match info.en {
                Some(en) if en != Lit::TRUE && en != Lit::FALSE => {
                    // A synchronous control of the form `and(rst, en)` acts under the enable, so
                    // the gate may stop it. Any other control wins over the enable and opens
                    // the gate.
                    let srst = info
                        .sync_ctrl
                        .map(|(r, _)| r)
                        .filter(|&r| !under_enable(ir, r, en));
                    Outcome::Key(Key { clk, en, srst })
                }
                _ => Outcome::Class(GateClass::NoEnable),
            },
        }
    };
    Some((n, seq, outcome))
}

/// Whether the control `r` is `and(x, en)`: a reset that is active only under the enable.
fn under_enable(ir: &BitIr, r: Lit, en: Lit) -> bool {
    !r.is_compl() && ir.node_kind(r.node()) == NodeKind::And && ir.fanins(r.node()).contains(&en)
}
