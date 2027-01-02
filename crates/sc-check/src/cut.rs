//! The combinational cut of a module, and the pairing of two cuts.
//!
//! A cut turns a module into one block of logic. Its inputs are the places where a value
//! enters the logic from outside: module inputs, the outputs of registers, latches and clock
//! gates, and the outputs of cells and instances. Its outputs are the places where the logic
//! hands a value on: module outputs, every pin of a register, latch or clock gate that takes a
//! value, and the inputs of cells, instances and tri-state port nodes. A flop without reset is
//! an input like any other: its output is free.

use std::collections::BTreeMap;

use craft_api::diag::Diagnostic;
use craft_bit::is_cut_point;
use craft_bit::{BInstId, BModuleId, BitIr, BitPortDir, CellKind, Lit, NodeKind, SeqId, TriId};
pub use craft_bit::{CutPoint, SeqPin, TriPin};

use crate::codes::{CHK0101, CHK0104};

/// The cut of one module: where values enter the logic and where they leave it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cut {
    /// The inputs, in node order, each with the literal of its node.
    pub inputs: Vec<(CutPoint, Lit)>,
    /// The outputs, each with the literal that feeds it.
    pub outputs: Vec<(CutPoint, Lit)>,
}

/// The cut of module `m`. Dead elements are not part of it.
///
/// - Inputs: module input bits, the outputs of `dff`, `latch` and `clock_gate`, cell outputs,
///   instance outputs.
/// - Outputs: module output bits; of a `dff` the data, clock and any enable, asynchronous and
///   synchronous control; of a `latch` the data and the gate enable; of a `clock_gate` the
///   clock, the gate enable and the test enable; the inputs of every cell (fixed cells
///   included) and instance; the enable and data of every tri-state port node.
///
/// A cell pin is named by its master pin index for a fixed cell, and by its position
/// otherwise (inputs first, then outputs). An instance pin is named by its position, inputs
/// first, then outputs.
#[must_use]
pub fn comb_cut(ir: &BitIr, m: BModuleId) -> Cut {
    let mut inputs = Vec::new();
    let mut outputs = Vec::new();
    for port in ir.ports_of(m) {
        let info = ir.port_info(port);
        if info.dir == BitPortDir::Out {
            outputs.push((
                CutPoint::Port {
                    name: info.name,
                    bit: info.bit,
                },
                Lit::from_raw(info.driver),
            ));
        }
    }
    for n in ir.nodes_of(m) {
        let lit = Lit::new(n, false);
        if !is_cut_point(ir, n) {
            continue;
        }
        let [f0, _] = ir.fanins(n);
        match ir.node_kind(n) {
            NodeKind::Input => {
                let info = ir.port_info(craft_bit::BPortId::new(f0.raw()));
                inputs.push((
                    CutPoint::Port {
                        name: info.name,
                        bit: info.bit,
                    },
                    lit,
                ));
            }
            NodeKind::Dff | NodeKind::Latch | NodeKind::ClockGate => {
                let seq = SeqId::new(f0.raw());
                inputs.push((
                    CutPoint::Seq {
                        seq,
                        pin: SeqPin::Q,
                    },
                    lit,
                ));
                seq_outputs(ir, seq, &mut outputs);
            }
            NodeKind::CellOut => {
                let [cell, k] = ir.fanins(n).map(Lit::raw);
                let cell = craft_bit::CellId::new(cell);
                let pin = cell_pin(ir, cell, false, k);
                inputs.push((CutPoint::Cell { cell, pin }, lit));
            }
            NodeKind::InstOut => {
                let [inst, k] = ir.fanins(n).map(Lit::raw);
                let inst = BInstId::new(inst);
                let n_in = u32::try_from(ir.inst_inputs(inst).len()).unwrap_or(u32::MAX);
                inputs.push((
                    CutPoint::Inst {
                        inst,
                        pin: n_in.saturating_add(k),
                    },
                    lit,
                ));
            }
            NodeKind::Const0 | NodeKind::And | NodeKind::Xor => {}
        }
    }
    for cell in ir.cells_of(m) {
        for (k, l) in ir.cell_inputs(cell).into_iter().enumerate() {
            let k = u32::try_from(k).unwrap_or(u32::MAX);
            outputs.push((
                CutPoint::Cell {
                    cell,
                    pin: cell_pin(ir, cell, true, k),
                },
                l,
            ));
        }
    }
    for inst in ir.insts_of(m) {
        for (k, l) in ir.inst_inputs(inst).into_iter().enumerate() {
            let pin = u32::try_from(k).unwrap_or(u32::MAX);
            outputs.push((CutPoint::Inst { inst, pin }, l));
        }
    }
    for tri in ir.tris_of(m) {
        tri_outputs(ir, tri, &mut outputs);
    }
    Cut { inputs, outputs }
}

fn seq_outputs(ir: &BitIr, seq: SeqId, out: &mut Vec<(CutPoint, Lit)>) {
    let info = ir.seq_info(seq);
    let mut add = |pin: SeqPin, l: Lit| out.push((CutPoint::Seq { seq, pin }, l));
    match info.kind {
        NodeKind::Dff => {
            add(SeqPin::D, info.data);
            if let Some(l) = info.clk {
                add(SeqPin::Clk, l);
            }
            if let Some(l) = info.en {
                add(SeqPin::En, l);
            }
            if let Some((l, _)) = info.async_ctrl {
                add(SeqPin::Async, l);
            }
            if let Some((l, _)) = info.sync_ctrl {
                add(SeqPin::Sync, l);
            }
        }
        NodeKind::Latch => {
            add(SeqPin::D, info.data);
            if let Some(l) = info.en {
                add(SeqPin::Gate, l);
            }
        }
        _ => {
            if let Some(l) = info.clk {
                add(SeqPin::Clk, l);
            }
            if let Some(l) = info.en {
                add(SeqPin::Gate, l);
            }
            add(SeqPin::Test, info.data);
        }
    }
}

fn tri_outputs(ir: &BitIr, tri: TriId, out: &mut Vec<(CutPoint, Lit)>) {
    out.push((
        CutPoint::Tri {
            tri,
            pin: TriPin::En,
        },
        ir.tri_en(tri),
    ));
    out.push((
        CutPoint::Tri {
            tri,
            pin: TriPin::Data,
        },
        ir.tri_data(tri),
    ));
}

/// The pin number of input or output `k` of a cell.
fn cell_pin(ir: &BitIr, cell: craft_bit::CellId, is_input: bool, k: u32) -> u16 {
    let (ins, outs) = ir.cell_master_pins(cell);
    let list = if is_input { &ins } else { &outs };
    if ir.cell_kind(cell) == CellKind::Fixed && (k as usize) < list.len() {
        return list[k as usize];
    }
    let n_in = u32::try_from(ir.cell_inputs(cell).len()).unwrap_or(u32::MAX);
    let pos = if is_input { k } else { n_in.saturating_add(k) };
    u16::try_from(pos).unwrap_or(u16::MAX)
}

/// A paired cut point: the key and the point and literal on each side.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pair {
    /// The key both points share.
    pub key: String,
    /// The point and literal of the first circuit.
    pub a: (CutPoint, Lit),
    /// The point and literal of the second circuit.
    pub b: (CutPoint, Lit),
}

/// The paired cut points of two circuits, each list sorted by key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pairs {
    /// The paired inputs.
    pub inputs: Vec<Pair>,
    /// The paired outputs.
    pub outputs: Vec<Pair>,
}

type KeyFn<'a> = &'a dyn Fn(&CutPoint) -> Option<String>;

/// Pairs the points of `a` with the points of `b` by key, inputs with inputs and outputs with
/// outputs.
///
/// # Errors
/// `CHK0101` for a point without a key or without a partner (inputs are looked at before
/// outputs, the first circuit before the second, keys in order); `CHK0104` when two points of
/// one circuit have the same key.
pub fn pair(a: &Cut, b: &Cut, key_a: KeyFn<'_>, key_b: KeyFn<'_>) -> Result<Pairs, Diagnostic> {
    Ok(Pairs {
        inputs: pair_side("input", &a.inputs, &b.inputs, key_a, key_b)?,
        outputs: pair_side("output", &a.outputs, &b.outputs, key_a, key_b)?,
    })
}

fn keyed(
    what: &str,
    which: &str,
    points: &[(CutPoint, Lit)],
    key: KeyFn<'_>,
) -> Result<BTreeMap<String, (CutPoint, Lit)>, Diagnostic> {
    let mut map = BTreeMap::new();
    for &(p, l) in points {
        let Some(k) = key(&p) else {
            return Err(Diagnostic::new(
                CHK0101,
                format!("cut {what} {p:?} of the {which} circuit has no key"),
            ));
        };
        if map.insert(k.clone(), (p, l)).is_some() {
            return Err(Diagnostic::new(
                CHK0104,
                format!("two cut {what}s of the {which} circuit have the key `{k}`"),
            ));
        }
    }
    Ok(map)
}

fn pair_side(
    what: &str,
    pa: &[(CutPoint, Lit)],
    pb: &[(CutPoint, Lit)],
    key_a: KeyFn<'_>,
    key_b: KeyFn<'_>,
) -> Result<Vec<Pair>, Diagnostic> {
    let ma = keyed(what, "first", pa, key_a)?;
    let mut mb = keyed(what, "second", pb, key_b)?;
    let mut out = Vec::with_capacity(ma.len());
    for (key, a) in ma {
        let Some(b) = mb.remove(&key) else {
            return Err(Diagnostic::new(
                CHK0101,
                format!("cut {what} `{key}` of the first circuit has no partner in the second"),
            ));
        };
        out.push(Pair { key, a, b });
    }
    if let Some(key) = mb.keys().next() {
        return Err(Diagnostic::new(
            CHK0101,
            format!("cut {what} `{key}` of the second circuit has no partner in the first"),
        ));
    }
    Ok(out)
}

/// The key function that names points by port name and bit and by element ID. It is for
/// passes that work in place, where the IDs of registers, cells and instances survive. Two
/// circuits from different passes use `craft_bit::name_key`.
///
/// A port bit is `<name>[<bit>]`, a register pin is `seq<ID>#<role>`, a cell pin
/// `cell<ID>#<pin>`, an instance pin `inst<ID>#<pin>` and a tri-state pin `tri<ID>#en` or
/// `tri<ID>#data`.
pub fn id_key(ir: &BitIr) -> impl Fn(&CutPoint) -> Option<String> + '_ {
    move |point| match *point {
        CutPoint::Port { name, bit } => {
            (name.raw() < ir.str_count()).then(|| format!("{}[{bit}]", ir.str(name)))
        }
        CutPoint::Seq { seq, pin } => Some(format!("seq{}#{}", seq.raw(), pin.role())),
        CutPoint::Cell { cell, pin } => Some(format!("cell{}#{pin}", cell.raw())),
        CutPoint::Inst { inst, pin } => Some(format!("inst{}#{pin}", inst.raw())),
        CutPoint::Tri { tri, pin } => Some(format!(
            "tri{}#{}",
            tri.raw(),
            match pin {
                TriPin::En => "en",
                TriPin::Data => "data",
            }
        )),
    }
}
