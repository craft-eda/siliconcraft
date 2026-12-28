//! The clock trace, the classes and the keys of the register bits.
//!
//! Each register bit is looked at on its own: its clock is followed to a root (a module input or a
//! clock source of the constraints), and the
//! bit gets a class or a [`Key`]. The work is a pure function of the Bit IR and the libraries, so
//! chunks of registers run in parallel and the result is the same at any thread count.

use std::collections::BTreeMap;

use sc_bit::{BitIr, CellId, Lit, NodeId, NodeKind, SeqId};
use sc_db::LibSet;
use sc_db::library::{ClockPass, GateEdge};

use super::GateClass;

/// The most steps of a clock trace: a longer chain is not traced.
const MAX_TRACE: u32 = 1 << 12;

/// What the first stop of a trace that ended before a root was.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Stop {
    /// The output of a flop or a latch.
    Register,
    /// A gate or a constant, or a chain that is too long to follow.
    Logic,
    /// The output of a fixed cell that passes no clock: no library, a cell that is no buffer,
    /// inverter or clock gate, or a pin that does not carry the clock.
    NoClockCell,
    /// The output of an instance of a module.
    InstOutput,
}

impl Stop {
    /// Every kind, in report order.
    pub const ALL: [Stop; 4] = [
        Stop::Register,
        Stop::Logic,
        Stop::NoClockCell,
        Stop::InstOutput,
    ];

    /// The name in the note and the payload.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Stop::Register => "register_output",
            Stop::Logic => "logic",
            Stop::NoClockCell => "cell_passing_no_clock",
            Stop::InstOutput => "instance_output",
        }
    }

    /// The place of the kind in [`Stop::ALL`].
    #[must_use]
    pub fn index(self) -> usize {
        Stop::ALL.iter().position(|&s| s == self).unwrap_or(0)
    }
}

/// What a clock trace found.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum Trace {
    /// A root through clock gates, library gate cells and buffers, with no inversion.
    Traced,
    /// A root, with an inversion on the way.
    Falling,
    /// Anything else, with the first stop.
    NotTraced(Stop),
}

/// The roots of a trace: the nodes where it ends, sorted. A module input always ends it.
#[derive(Copy, Clone, Debug)]
pub(crate) struct Roots<'a> {
    /// The root nodes of the constraints, ascending.
    pub nodes: &'a [NodeId],
    /// With the fault `root_any_output_pin`: the cells (raw IDs, ascending) of which every output
    /// ends the trace when one of them is a root.
    pub cells: Option<&'a [u32]>,
    /// With the fault `parity_past_root`: the trace goes on past a root that passes a clock and
    /// counts the inversions up to the module input.
    pub past: bool,
}

impl Roots<'_> {
    fn contains(&self, ir: &BitIr, n: NodeId) -> bool {
        if self.nodes.binary_search(&n).is_ok() {
            return true;
        }
        match self.cells {
            Some(cells) if ir.node_kind(n) == NodeKind::CellOut => {
                let [cell, _] = ir.fanins(n).map(Lit::raw);
                cells.binary_search(&cell).is_ok()
            }
            _ => false,
        }
    }
}

/// Follows `clk` to the first root it meets: a module input or a node of `roots`. A root is
/// checked before the node is followed.
///
/// A complemented literal and an inverter are inversions, counted by parity from the flop to
/// that root: an odd number of them ends the trace in `Falling` (the pass gates rising-edge
/// registers only), an even number is the rising edge of the root. A clock gate, a latch-based
/// rising library gate cell (through its clock pin, when the literal is its gated output) and a
/// library buffer or inverter are passed; anything else is `NotTraced` with the kind of the
/// node it stopped at.
fn trace(ir: &BitIr, libs: Option<&LibSet>, roots: &Roots<'_>, clk: Lit) -> Trace {
    let mut l = clk;
    let mut inverted = false;
    // With `past`: the parity at the first root, taken when the walk past it ends elsewhere.
    let mut at_root: Option<bool> = None;
    let done = |inverted: bool| {
        if inverted {
            Trace::Falling
        } else {
            Trace::Traced
        }
    };
    for _ in 0..MAX_TRACE {
        if l.is_compl() {
            inverted = !inverted;
            l = l.not();
        }
        let n = l.node();
        let kind = ir.node_kind(n);
        if kind != NodeKind::Input && roots.past && at_root.is_none() && roots.contains(ir, n) {
            at_root = Some(inverted);
        } else if kind != NodeKind::Input && at_root.is_none() && roots.contains(ir, n) {
            return done(inverted);
        }
        let stop = |s: Stop| at_root.map_or(Trace::NotTraced(s), done);
        match kind {
            NodeKind::Input => return done(inverted),
            NodeKind::ClockGate => {
                let Some(next) = ir.seq_of(n).and_then(|s| ir.seq_info(s).clk) else {
                    return stop(Stop::Logic);
                };
                l = next;
            }
            NodeKind::CellOut => {
                let Some(libs) = libs else {
                    return stop(Stop::NoClockCell);
                };
                let Some((next, inverts)) = through_cell(ir, libs, n) else {
                    return stop(Stop::NoClockCell);
                };
                inverted ^= inverts;
                l = next;
            }
            NodeKind::Dff | NodeKind::Latch => return stop(Stop::Register),
            NodeKind::InstOut => return stop(Stop::InstOutput),
            _ => return stop(Stop::Logic),
        }
    }
    at_root.map_or(Trace::NotTraced(Stop::Logic), done)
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
    let (from, pass) = ins
        .iter()
        .find_map(|&p| master.clock_pass(p, out_pin).map(|c| (p, c)))?;
    match pass {
        ClockPass::GateInput => {
            let cg = master.seq.as_ref().and_then(|s| s.clock_gate)?;
            (cg.latch_based && cg.edge == GateEdge::Rising).then_some(())?;
        }
        ClockPass::Passes | ClockPass::Inverts => {}
    }
    let at = ins.iter().position(|&p| p == from)?;
    let l = ir.cell_inputs(cell).get(at).copied()?;
    Some((l, pass == ClockPass::Inverts))
}

/// What puts two flops in one group: the same module, the same clock literal (which fixes root,
/// edge and chain), the same enable literal and the same synchronous control that wins over the
/// enable. The order of the fields is the sort order: the groups of one family (module, clock,
/// control) are next to each other, which the sharing relies on.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Key {
    pub clk: Lit,
    pub srst: Option<Lit>,
    pub en: Lit,
}

/// What the look at one register bit found.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// The bit is in a class already.
    Class(GateClass),
    /// The clock is not traced to a root; the class is `ClockNotTraced`.
    NotTraced(Stop),
    /// The bit may join a group.
    Key(Key),
    /// The bit has no enable and a traced rising clock: the hold search may give it one. Only
    /// with `search` of [`look`].
    Search,
}

/// Looks at the register `n` (element `seq`; `roots` end its clock trace): its class, or its key. A flop with a clock that
/// is traced, and an enable that is not constant, has a key. `cache` holds the traces of the
/// clock literals of the chunk, so a chain is followed once per literal.
pub(crate) fn look(
    ir: &BitIr,
    libs: Option<&LibSet>,
    roots: &Roots<'_>,
    cache: &mut BTreeMap<Lit, Trace>,
    n: NodeId,
    seq: SeqId,
    search: bool,
) -> Outcome {
    let info = ir.seq_info(seq);
    debug_assert_eq!(info.node, n);
    if info.kind == NodeKind::Latch {
        return Outcome::Class(GateClass::Latch);
    }
    let Some(clk) = info.clk else {
        // A flop always has a clock; a row without one is counted, not skipped.
        return Outcome::NotTraced(Stop::Logic);
    };
    let traced = *cache
        .entry(clk)
        .or_insert_with(|| trace(ir, libs, roots, clk));
    match traced {
        Trace::Falling => Outcome::Class(GateClass::FallingEdge),
        Trace::NotTraced(stop) => Outcome::NotTraced(stop),
        Trace::Traced => match info.en {
            Some(en) if en != Lit::TRUE && en != Lit::FALSE => {
                // A synchronous control of the form `and(x, en)` acts under the enable, so the
                // gate may stop it. Any other control wins over the enable and opens the gate.
                let srst = info
                    .sync_ctrl
                    .map(|(r, _)| r)
                    .filter(|&r| !under_enable(ir, r, en));
                Outcome::Key(Key { clk, srst, en })
            }
            None | Some(Lit::TRUE)
                if search && !crate::legalize_dff::root_hold(ir, info.data, Lit::new(n, false)) =>
            {
                Outcome::Search
            }
            _ => Outcome::Class(GateClass::NoEnable),
        },
    }
}

/// The key of a flop that has the found enable `g`: its clock, the control that wins over `g`
/// and `g`.
pub(crate) fn key_with(ir: &BitIr, clk: Lit, sync: Option<Lit>, g: Lit) -> Key {
    let srst = sync.filter(|&r| !under_enable(ir, r, g));
    Key { clk, srst, en: g }
}

/// Whether the control `r` is `and(x, en)`: a reset that is active only under the enable.
fn under_enable(ir: &BitIr, r: Lit, en: Lit) -> bool {
    !r.is_compl() && ir.node_kind(r.node()) == NodeKind::And && ir.fanins(r.node()).contains(&en)
}
