//! The record of what the clock gate pass did, and the one function that applies it.
//!
//! The pass fills a [`GateRecord`] while it works and builds its result with [`apply_record`]'s
//! second half; the refinement of the pass applies the whole record to the input again, so the
//! two sides are made by the same calls.

use sc_api::diag::Diagnostic;
use sc_bit::{BModuleId, BitIr, Lit, NodeId, SeqId};

use crate::codes::SYN1216;

use crate::map::gates::{TakenGate, apply_takes};

/// What one run of the pass did, in the order it did it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GateRecord {
    /// The latches in clock-gate form that became clock gates before the grouping.
    pub takes: Vec<TakenGate>,
    /// The edits, in the order they are applied.
    pub ops: Vec<GateOp>,
    /// The equalities and implications the edits rest on.
    pub relations: Vec<Relation>,
}

/// One edit of the pass.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GateOp {
    /// `!and(!en, !srst)`: the enable of a group whose synchronous control wins over its enable.
    Or {
        /// The module.
        m: BModuleId,
        /// The enable.
        en: Lit,
        /// The synchronous control.
        srst: Lit,
    },
    /// A clock gate `clock_gate(m, clk, en, Lit::FALSE, name, None)` whose output has the
    /// origin of `origin_of`.
    Gate {
        /// The module.
        m: BModuleId,
        /// The clock of the gate.
        clk: Lit,
        /// The enable of the gate.
        en: GateEn,
        /// The name of the gate.
        name: String,
        /// The register whose origin the gate output takes.
        origin_of: NodeId,
    },
    /// The data of the flops of one gate that get a found enable, simplified under that enable:
    /// the node of the condition `c = !g` is its constant, and the data cones are rebuilt.
    /// Made before the gates (the rebuilt nodes come first), see [`DataBit`].
    Data {
        /// The module.
        m: BModuleId,
        /// The condition `c`: the found enable `g` is `!c`.
        c: Lit,
        /// The flops, in element order.
        bits: Vec<DataBit>,
    },
    /// Flop `seq` moved behind the `gate`-th `Gate` op, keeping its own enable or not.
    Move {
        /// The flop.
        seq: SeqId,
        /// The index among the `Gate` ops.
        gate: u32,
        /// Whether the flop keeps its own enable.
        keep_en: bool,
        /// Why the flop may join the gate.
        why: Why,
    },
}

/// The data rewrite of one flop of a [`GateOp::Data`].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct DataBit {
    /// The flop.
    pub seq: SeqId,
    /// The new data, the rebuilt cone of the old data with the node of `c` at its constant.
    pub d2: Lit,
    /// The [`RelKind::Rewrite`] relation (index) that was proved; none when it was not proved,
    /// and then the data stays (the nodes are made all the same: the replay makes them too).
    pub rel: Option<u32>,
}

/// The enable of a gate.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum GateEn {
    /// A literal of the module.
    Lit(Lit),
    /// The result of the `Or` op with this index among the `Or` ops.
    Or(u32),
}

/// Why a flop may join a gate.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Why {
    /// The gate has the flop's own enable literal.
    Literal,
    /// An equality in `relations` (index) joins the enables.
    Equal(u32),
    /// An implication in `relations` (index) from the flop's enable to the gate enable.
    Implied(u32),
    /// The flop has no enable. The relation `hold` (index, a [`RelKind::Hold`] of this flop)
    /// says it keeps its value where the found enable is off. The gate has the found enable, or,
    /// with `equal` (index), the other side of that equality.
    Hold {
        /// The hold relation of the flop.
        hold: u32,
        /// The equality that joins the found enable to the enable of the gate.
        equal: Option<u32>,
    },
}

/// The kind of a relation.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum RelKind {
    /// `a == b`.
    Equal,
    /// `a -> b`.
    Implies,
    /// `(!a & !r) -> b == q`: where the found enable `a` is off and the synchronous control `r`
    /// (`Lit::FALSE` for none) is off, the data `b` of the flop with output `q` is its value.
    Hold {
        /// The output of the flop.
        q: Lit,
        /// The synchronous control that wins over the enable.
        r: Lit,
    },
    /// `(a & !r) -> b == d2`: where the found enable `a` holds and the synchronous control `r`
    /// (`Lit::FALSE` for none) is off, the new data `d2` of a flop is its old data `b`.
    Rewrite {
        /// The synchronous control that wins over the enable.
        r: Lit,
        /// The new data.
        d2: Lit,
    },
}

/// A relation between literals of a module: two, and for [`RelKind::Hold`] and
/// [`RelKind::Rewrite`] two more.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Relation {
    /// The module.
    pub m: BModuleId,
    /// Equality or implication.
    pub kind: RelKind,
    /// The left literal (the found enable of a hold or a rewrite).
    pub a: Lit,
    /// The right literal (the data of a hold, the old data of a rewrite).
    pub b: Lit,
}

/// Applies `record` to `ir`: the takes, then the ops in order (OR and gate nodes serially, then
/// one `set_dff_controls` with every move). The refinement builds with it.
///
/// # Errors
/// The errors of the Bit IR edits, and `SYN1216` for an op that names a gate or an OR that the
/// record does not make.
pub(crate) fn apply_record(ir: &mut BitIr, record: &GateRecord) -> Result<(), Diagnostic> {
    apply_takes(ir, &record.takes)?;
    apply_ops(ir, &record.ops)
}

fn bad(what: String) -> Diagnostic {
    Diagnostic::new(SYN1216, what)
}

/// Applies `ops`: the OR and gate nodes and the rebuilt data cones are made one by one (one node
/// per group, and the nodes of a cone that reads the condition: the serial part of the pass,
/// edit-sized), then every move is written by one `set_dff_controls`.
pub(crate) fn apply_ops(ir: &mut BitIr, ops: &[GateOp]) -> Result<(), Diagnostic> {
    let mut ors: Vec<Lit> = Vec::new();
    let mut gates: Vec<Lit> = Vec::new();
    let mut moves: Vec<(SeqId, Lit, Option<Lit>)> = Vec::new();
    for op in ops {
        match op {
            GateOp::Data { m, c, bits } => super::rewrite::replay(ir, *m, *c, bits)?,
            GateOp::Or { m, en, srst } => {
                let both_off = ir.and(*m, en.not(), srst.not(), None)?;
                ors.push(both_off.not());
            }
            GateOp::Gate {
                m,
                clk,
                en,
                name,
                origin_of,
            } => {
                let en = match en {
                    GateEn::Lit(l) => *l,
                    GateEn::Or(i) => *ors.get(*i as usize).ok_or_else(|| {
                        bad(format!("the gate {name} reads OR {i}, which is not made"))
                    })?,
                };
                let (_, out) = ir.clock_gate(*m, *clk, en, Lit::FALSE, name, None)?;
                ir.set_node_origin(out.node(), ir.node_origin(*origin_of))?;
                gates.push(out);
            }
            GateOp::Move {
                seq, gate, keep_en, ..
            } => {
                let out = *gates.get(*gate as usize).ok_or_else(|| {
                    bad(format!("{seq} moves behind gate {gate}, which is not made"))
                })?;
                let own = if *keep_en { ir.seq_info(*seq).en } else { None };
                moves.push((*seq, out, own));
            }
        }
    }
    ir.set_dff_controls(&moves)
}

#[cfg(test)]
mod tests {
    use sc_bit::DffSpec;

    use super::*;

    fn flop() -> (BitIr, BModuleId, SeqId, Lit) {
        let mut ir = BitIr::new();
        let m = ir.add_module("top");
        let clk = ir.add_input(m, "clk", 0).unwrap();
        let spec = DffSpec {
            clk,
            d: clk,
            en: None,
            async_ctrl: None,
            sync_ctrl: None,
        };
        let (seq, _) = ir.dff(m, spec, "q", None).unwrap();
        (ir, m, seq, clk)
    }

    #[test]
    fn a_move_behind_a_gate_that_is_not_made_is_syn1216() {
        let (mut ir, _, seq, _) = flop();
        let ops = [GateOp::Move {
            seq,
            gate: 0,
            keep_en: false,
            why: Why::Literal,
        }];
        let e = apply_ops(&mut ir, &ops).unwrap_err();
        assert_eq!(e.code().as_str(), "SYN1216");
        assert_eq!(
            e.message,
            format!("{seq} moves behind gate 0, which is not made")
        );
    }

    #[test]
    fn a_gate_that_reads_an_or_that_is_not_made_is_syn1216() {
        let (mut ir, m, seq, clk) = flop();
        let ops = [GateOp::Gate {
            m,
            clk,
            en: GateEn::Or(0),
            name: "g".to_owned(),
            origin_of: ir.seq_info(seq).node,
        }];
        let e = apply_ops(&mut ir, &ops).unwrap_err();
        assert_eq!(e.code().as_str(), "SYN1216");
        assert_eq!(e.message, "the gate g reads OR 0, which is not made");
    }
}
