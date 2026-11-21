//! Clock gates in latch form: a latch whose output gates a clock becomes a clock gate before
//! the sequential mapping, so it maps to a clock-gate cell; the read-back expands a clock gate
//! into that form again for the comparison.
//!
//! The form is `c & latch(!c, d)`: an AND of a literal `c` (the clock) with the output of a
//! latch that is transparent while `c` is 0. That is the semantics of a `clock_gate` with clock
//! `c` and enable `d` (see `seq.rs`), so the AND is replaced by `clock_gate(c, d)`. A latch whose
//! complemented output gates the clock stays: the cell would hold the complement of the latch,
//! and its state would not pair with the latch by name in the comparison. An enable that is
//! an OR `e | t` is split into the enable `e` and the test enable `t`, so a cell with a test pin
//! can take both. The OR form of the other phase, `c | !latch(c, d)`, is the complement of the
//! AND form on the clock `!c`, so it is the same AND in the Bit IR and maps the same way, with
//! the inverters of the clock and of the output placed by the cover.

use sc_api::diag::Diagnostic;
use sc_bit::{BitIr, Lit, NodeId, NodeKind};

use crate::codes::{SYN0419, SYN0420, SYN0421, SYN0422};
use crate::map::seq::gate_shape;
use crate::matchlib::MatchLib;

/// One latch in clock-gate form that became a clock gate.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TakenGate {
    /// The module.
    pub m: sc_bit::BModuleId,
    /// The latch that was replaced.
    pub latch: NodeId,
    /// The AND that gated the clock, replaced by the gate output.
    pub and: NodeId,
    /// The clock.
    pub clk: Lit,
    /// The gate enable.
    pub en: Lit,
    /// The test enable, `Lit::FALSE` when the latch data was no OR.
    pub te: Lit,
    /// The name of the latch, which the gate takes.
    pub name: String,
}

/// Replaces every latch in clock-gate form whose output only that AND reads by a clock gate of
/// the same name and region, when `lib` has a usable latch-based clock-gate cell for
/// rising-edge registers; the AND and the latch are removed. A latch in that form that stays
/// gets a note: `SYN0421` when the AND reads its complemented output, `SYN0419` when its
/// output is also read elsewhere, `SYN0422` when its data reads the AND, `SYN0420` when there
/// is no such cell. Notes are in module order, then node order.
///
/// Cost: one pass over the live rows of the design for the readers of all latches, one for the
/// replacement and one for the removal, whatever the number of latches.
///
/// # Errors
/// The errors of the Bit IR edits (`BIT0002` when the node budget is reached).
pub fn take_clock_gates(ir: &mut BitIr, lib: &MatchLib) -> Result<Vec<Diagnostic>, Diagnostic> {
    take_clock_gates_with(ir, lib).map(|(notes, _)| notes)
}

/// [`take_clock_gates`] that also returns what it took, in creation order.
///
/// # Errors
/// The errors of the Bit IR edits (`BIT0002` when the node budget is reached).
pub fn take_clock_gates_with(
    ir: &mut BitIr,
    lib: &MatchLib,
) -> Result<(Vec<Diagnostic>, Vec<TakenGate>), Diagnostic> {
    let has_cell = lib.clock_gates().iter().any(|c| gate_shape(c).is_some());
    let mut latches: Vec<(sc_bit::BModuleId, NodeId)> = Vec::new();
    for m in ir.modules() {
        for n in ir.nodes_of(m) {
            if ir.node_kind(n) == NodeKind::Latch {
                latches.push((m, n));
            }
        }
    }
    if latches.is_empty() {
        return Ok((Vec::new(), Vec::new()));
    }
    let nodes: Vec<NodeId> = latches.iter().map(|&(_, n)| n).collect();
    let reads = ir.reads_of(&nodes);
    let mut out = Vec::new();
    let mut takes: Vec<TakenGate> = Vec::new();
    for (&(m, n), (logic, other)) in latches.iter().zip(reads) {
        let Some(seq) = ir.seq_of(n) else { continue };
        let info = ir.seq_info(seq);
        let Some(gate_en) = info.en else { continue };
        // The ANDs that gate the complement of the latch enable with the latch output.
        let mut gating = logic.iter().copied().filter_map(|a| {
            if ir.node_kind(a) != NodeKind::And {
                return None;
            }
            let [first, second] = ir.fanins(a);
            let (q, clk) = if first.node() == n {
                (first, second)
            } else {
                (second, first)
            };
            (q.node() == n && clk.node() != n && clk == gate_en.not()).then_some((a, q, clk))
        });
        let Some((a, q, c)) = gating.next() else {
            continue;
        };
        let name = ir.str(ir.seq_name(seq)).to_owned();
        let module = ir.module_name(m).to_owned();
        let (en, te) = split_or(ir, info.data);
        let extra = logic.len() - 1 + other as usize;
        // Why the latch stays, in this order of the reasons.
        let why = if q.is_compl() {
            // The cell would hold the complement of the latch: the state would not pair with
            // the latch of the Bit IR.
            Some((SYN0421, " with its complemented output".to_owned()))
        } else if extra > 0 {
            Some((
                SYN0419,
                format!(", but its output has {extra} other readers"),
            ))
        } else if !has_cell {
            Some((
                SYN0420,
                ", but the libraries have no usable latch-based clock-gate cell for rising-edge registers"
                    .to_owned(),
            ))
        } else if [en, te].iter().any(|l| l.node() == a) {
            // The clock gate would read its own output.
            Some((SYN0422, ", but its data reads the gated clock".to_owned()))
        } else {
            None
        };
        if let Some((code, why)) = why {
            out.push(
                Diagnostic::new(
                    code,
                    format!(
                        "module {module}: latch {name} gates a clock{why}, so it stays a latch and an AND"
                    ),
                )
                .with_payload(serde_json::json!({"module": module, "latch": name, "reads": extra})),
            );
            continue;
        }
        takes.push(TakenGate {
            m,
            latch: n,
            and: a,
            clk: c,
            en,
            te,
            name,
        });
    }
    apply_takes(ir, &takes)?;
    Ok((out, takes))
}

/// Replays `takes` on `ir` exactly as [`take_clock_gates_with`] made them (same calls, same
/// order, so the same node IDs).
///
/// # Errors
/// The errors of the Bit IR edits.
pub(crate) fn apply_takes(ir: &mut BitIr, takes: &[TakenGate]) -> Result<(), Diagnostic> {
    if takes.is_empty() {
        return Ok(());
    }
    let mut pairs = Vec::with_capacity(takes.len());
    let mut kill = Vec::with_capacity(2 * takes.len());
    for t in takes {
        let region = ir.node_dp_region(t.latch);
        // The latch keeps its name until it is removed below, so the name is briefly twice.
        let (_, gclk) = ir.clock_gate(t.m, t.clk, t.en, t.te, &t.name, region)?;
        // The clock gate is the latch and the AND again: it has the origin of the latch.
        ir.set_node_origin(gclk.node(), ir.node_origin(t.latch))?;
        pairs.push((Lit::new(t.and, false), gclk));
        kill.push(t.and);
        kill.push(t.latch);
    }
    ir.replace_uses_many(&pairs)?;
    ir.kill_nodes(&kill)?;
    Ok(())
}

/// `data` as an enable and a test enable: `(e, t)` when it is the OR `e | t` (the complement of
/// an AND of `!e` and `!t`), else `(x, 0)`.
///
/// The source does not say which operand is the test enable (the AND sorts its fanins by
/// literal, so the order of `en_i | test_en_i` is gone). The test enable is a control signal
/// that comes in from outside, so an operand that is no gate (a port or a state element) is
/// the test enable when the other one is a gate; with two gates or two sources the lower
/// literal is the enable. The enable goes to the `clock_gate_enable_pin` and the test enable
/// to the `clock_gate_test_pin` of the cell, so a case analysis of the test enable does not
/// hold the gate enable constant.
fn split_or(ir: &BitIr, data: Lit) -> (Lit, Lit) {
    if data.is_compl() && ir.node_kind(data.node()) == NodeKind::And {
        let [first, second] = ir.fanins(data.node());
        let (en, te) = (first.not(), second.not());
        let gate = |l: Lit| ir.node_kind(l.node()) == NodeKind::And;
        if !gate(en) && gate(te) {
            (te, en)
        } else {
            (en, te)
        }
    } else {
        (data, Lit::FALSE)
    }
}

/// Expands every clock gate of `ir` into its definition, `clk & latch(!clk, en | te)`: a latch
/// of the same name and region and an AND that takes the place of the clock gate output.
/// Returns the pairs (clock gate output, AND) for the tables that name the old literal.
///
/// Cost: one pass over the live rows of the design for the replacement and one for the
/// removal.
///
/// # Errors
/// The errors of the Bit IR edits.
pub(crate) fn expand_clock_gates(ir: &mut BitIr) -> Result<Vec<(Lit, Lit)>, Diagnostic> {
    let mut gates = Vec::new();
    for m in ir.modules() {
        for n in ir.nodes_of(m) {
            if ir.node_kind(n) == NodeKind::ClockGate {
                gates.push((m, n));
            }
        }
    }
    let mut pairs = Vec::with_capacity(gates.len());
    let mut kill = Vec::with_capacity(gates.len());
    for (m, n) in gates {
        let Some(seq) = ir.seq_of(n) else { continue };
        let info = ir.seq_info(seq);
        let (Some(clk), Some(en)) = (info.clk, info.en) else {
            continue;
        };
        let region = ir.node_dp_region(n);
        // The expansion comes from the scope of the clock gate.
        let origin = ir.node_origin(n);
        let d = if info.data == Lit::FALSE {
            en
        } else {
            let or = ir.and(m, en.not(), info.data.not(), region)?;
            ir.set_node_origin(or.node(), origin)?;
            or.not()
        };
        let name = ir.str(ir.seq_name(seq)).to_owned();
        let (_, q) = ir.latch(m, clk.not(), d, &name, region)?;
        let g = ir.and(m, clk, q, region)?;
        ir.set_node_origin(q.node(), origin)?;
        ir.set_node_origin(g.node(), origin)?;
        pairs.push((Lit::new(n, false), g));
        kill.push(n);
    }
    if pairs.is_empty() {
        return Ok(pairs);
    }
    ir.replace_uses_many(&pairs)?;
    ir.kill_nodes(&kill)?;
    Ok(pairs)
}
