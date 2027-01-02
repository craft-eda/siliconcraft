//! The text writer.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

use craft_core::id::DpRegionId;
use craft_db::{Column, Design};
use craft_irtext::print::{quote, region_lines, region_numbers, region_tag};

use super::cell_kind_text;
use crate::ids::{CellId, NONE};
use crate::ir::BitIr;
use crate::kind::{ASYNC_SETS, BitPortDir, CellKind, NodeKind, SEQ_KEEP, SYNC_SETS};

/// The text of a string of the pool, empty for an ID outside it.
fn string(ir: &BitIr, id: u32) -> &str {
    if id < ir.strings.len() {
        ir.strings.get(id)
    } else {
        ""
    }
}

/// Appends one indented line.
fn emit(line: &str, out: &mut String) {
    out.push_str("  ");
    out.push_str(line);
    out.push('\n');
}

/// The raw literals of the pin rows `[start, count]` of `pool`, as far as the pool holds
/// them.
fn pins(pool: &Column<u32>, rows: [u32; 2]) -> Vec<u32> {
    let end = rows[0].saturating_add(rows[1]).min(pool.len());
    (rows[0].min(end)..end).map(|i| *pool.get(i)).collect()
}

struct Printer<'a> {
    ir: &'a BitIr,
    /// The print number of each node, `NONE` before it is numbered. Node 0 is `%0`.
    numbers: Vec<u32>,
    regions: BTreeMap<u32, usize>,
}

impl Printer<'_> {
    /// Appends the text of the raw literal `raw`.
    fn lit(&self, raw: u32, out: &mut String) {
        if raw & 1 == 1 {
            out.push('~');
        }
        match self.numbers.get((raw >> 1) as usize) {
            Some(n) if *n != NONE => {
                let _ = write!(out, "%{n}");
            }
            _ => {
                let _ = write!(out, "%bad{raw}");
            }
        }
    }

    fn lits(&self, raws: &[u32], out: &mut String) {
        for (i, r) in raws.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            self.lit(*r, out);
        }
    }

    /// ` kw L` for a keyword and a literal.
    fn keyed(&self, kw: &str, raw: u32, out: &mut String) {
        let _ = write!(out, " {kw} ");
        self.lit(raw, out);
    }

    /// ` scope N` for a row that does not come from the module scope itself.
    fn scope(origin: u32, out: &mut String) {
        if origin != 0 {
            let _ = write!(out, " scope {origin}");
        }
    }

    fn tag(&self, dp: Option<DpRegionId>, out: &mut String) {
        if let Some(r) = dp
            && let Some(k) = self.regions.get(&r.raw())
        {
            region_tag(*k, out);
        }
    }

    /// `%a, %b = ` for the output nodes `outs`, nothing for none.
    fn results(&self, outs: &[u32], out: &mut String) {
        for (i, n) in outs.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            let num = self.numbers.get(*n as usize).copied().unwrap_or(NONE);
            let _ = write!(out, "%{num}");
        }
        if !outs.is_empty() {
            out.push_str(" = ");
        }
    }

    /// The line of node `n`; none for a cell or instance output.
    fn node(&self, n: u32, out: &mut String) {
        let ir = self.ir;
        let fanin = *ir.nodes.fanin.get(n);
        let kind = *ir.nodes.kind.get(n);
        let mut line = String::new();
        self.results(&[n], &mut line);
        match kind {
            NodeKind::Input => {
                let port = fanin[0];
                let (name, bit, vector) = if port < ir.ports.name.len() {
                    (
                        string(ir, *ir.ports.name.get(port)),
                        *ir.ports.bit.get(port),
                        *ir.ports.vector.get(port) != 0,
                    )
                } else {
                    ("", 0, false)
                };
                line.push_str("input ");
                quote(name, &mut line);
                let _ = write!(line, " {bit}");
                if vector {
                    line.push_str(" vector");
                }
            }
            NodeKind::And | NodeKind::Xor => {
                line.push_str(if kind == NodeKind::And {
                    "and "
                } else {
                    "xor "
                });
                self.lits(&fanin, &mut line);
            }
            NodeKind::Dff | NodeKind::Latch | NodeKind::ClockGate => {
                self.seq(kind, fanin[0], &mut line);
            }
            NodeKind::Const0 | NodeKind::CellOut | NodeKind::InstOut => return,
        }
        Self::scope(*ir.nodes.origin.get(n), &mut line);
        self.tag(*ir.nodes.dp_region.get(n), &mut line);
        emit(&line, out);
    }

    fn seq(&self, kind: NodeKind, row: u32, out: &mut String) {
        let ir = self.ir;
        if row >= ir.seqs.node.len() {
            out.push_str("bad_seq");
            return;
        }
        let [c0, c1] = *ir.seqs.ctrl.get(row);
        let data = *ir.seqs.data.get(row);
        let name = string(ir, *ir.seqs.name.get(row));
        match kind {
            NodeKind::Dff => {
                out.push_str("dff ");
                quote(name, out);
                self.keyed("clk", c0, out);
                self.keyed("d", data, out);
                if c1 != NONE {
                    self.keyed("en", c1, out);
                }
                let flags = *ir.seqs.flags.get(row);
                for (kw, raw, sets) in [
                    ("async", *ir.seqs.async_.get(row), ASYNC_SETS),
                    ("sync", *ir.seqs.sync.get(row), SYNC_SETS),
                ] {
                    if raw != NONE {
                        let what = if flags & sets != 0 { "set" } else { "reset" };
                        let _ = write!(out, " {kw} {what} ");
                        self.lit(raw, out);
                    }
                }
                if flags & SEQ_KEEP != 0 {
                    out.push_str(" keep");
                }
            }
            NodeKind::Latch => {
                out.push_str("latch ");
                quote(name, out);
                self.keyed("en", c0, out);
                self.keyed("d", data, out);
                if *ir.seqs.flags.get(row) & SEQ_KEEP != 0 {
                    out.push_str(" keep");
                }
            }
            _ => {
                out.push_str("clock_gate ");
                quote(name, out);
                self.keyed("clk", c0, out);
                self.keyed("en", c1, out);
                self.keyed("te", data, out);
                if *ir.seqs.flags.get(row) & SEQ_KEEP != 0 {
                    out.push_str(" keep");
                }
            }
        }
    }

    /// The line of a cell. `outs` are its live output nodes.
    fn cell(&self, row: u32, outs: &[u32], out: &mut String) {
        let ir = self.ir;
        let kind = *ir.cells.kind.get(row);
        let mut line = String::new();
        self.results(outs, &mut line);
        let lib = *ir.cells.libcell.get(row);
        let ins = pins(&ir.cells.pin_lit, *ir.cells.pins.get(row));
        if kind == CellKind::Fixed {
            let _ = write!(line, "fixed lib {lib} ");
            quote(string(ir, *ir.cells.name.get(row)), &mut line);
            let (master_in, master_out) = ir.cell_master_pins(CellId::new(row));
            line.push_str(" (");
            for (i, r) in ins.iter().enumerate() {
                if i > 0 {
                    line.push_str(", ");
                }
                let _ = write!(line, "{} ", master_in.get(i).copied().unwrap_or(0));
                self.lit(*r, &mut line);
            }
            line.push_str(") -> (");
            for (i, p) in master_out.iter().enumerate() {
                if i > 0 {
                    line.push_str(", ");
                }
                let _ = write!(line, "{p}");
            }
            line.push(')');
            if let Some(p) = ir.pin_cell_of(CellId::new(row)) {
                line.push_str(" pin ");
                quote(ir.pin_cell_port(p), &mut line);
                if p.scalar {
                    line.push_str(" scalar");
                } else {
                    let _ = write!(line, " {}", p.bit);
                }
                line.push_str(if p.output { " out" } else { " in" });
            }
        } else {
            let _ = write!(line, "{} lib {lib} (", cell_kind_text(kind));
            self.lits(&ins, &mut line);
            line.push(')');
        }
        Self::scope(*ir.cells.origin.get(row), &mut line);
        self.tag(*ir.cells.dp_region.get(row), &mut line);
        emit(&line, out);
    }

    fn inst(&self, row: u32, outs: &[u32], out: &mut String) {
        let ir = self.ir;
        let mut line = String::new();
        self.results(outs, &mut line);
        let callee = *ir.insts.callee.get(row);
        line.push_str("inst ");
        let callee_name = if callee < ir.modules.name.len() {
            string(ir, *ir.modules.name.get(callee))
        } else {
            ""
        };
        quote(callee_name, &mut line);
        line.push(' ');
        quote(string(ir, *ir.insts.name.get(row)), &mut line);
        line.push_str(" (");
        self.lits(&pins(&ir.insts.pin_lit, *ir.insts.pins.get(row)), &mut line);
        line.push(')');
        Self::scope(*ir.insts.origin.get(row), &mut line);
        emit(&line, out);
    }

    /// The line of a wire: `wire "name" member, member`.
    fn wire(&self, w: &crate::wires::Wire<'_>, out: &mut String) {
        use crate::wires::WireMember;
        let ir = self.ir;
        let mut line = String::from("wire ");
        quote(w.name, &mut line);
        for (i, mem) in w.members.iter().enumerate() {
            line.push_str(if i == 0 { " " } else { ", " });
            match *mem {
                WireMember::Port(p) => {
                    let (name, bit) = if p.raw() < ir.ports.name.len() {
                        (
                            string(ir, *ir.ports.name.get(p.raw())),
                            *ir.ports.bit.get(p.raw()),
                        )
                    } else {
                        ("", 0)
                    };
                    line.push_str("port ");
                    quote(name, &mut line);
                    let _ = write!(line, " {bit}");
                }
                WireMember::CellPin { cell, pin } => {
                    line.push_str("cellpin ");
                    quote(self.cell_name(cell.raw()), &mut line);
                    let _ = write!(line, " {pin}");
                }
                WireMember::InstPin { inst, port } => {
                    line.push_str("instpin ");
                    let name = if inst.raw() < ir.insts.name.len() {
                        string(ir, *ir.insts.name.get(inst.raw()))
                    } else {
                        ""
                    };
                    quote(name, &mut line);
                    line.push(' ');
                    let (pname, bit) = if port.raw() < ir.ports.name.len() {
                        (
                            string(ir, *ir.ports.name.get(port.raw())),
                            *ir.ports.bit.get(port.raw()),
                        )
                    } else {
                        ("", 0)
                    };
                    quote(pname, &mut line);
                    let _ = write!(line, " {bit}");
                }
                WireMember::Drive(n) => {
                    line.push_str("drive ");
                    self.lit(n.raw() << 1, &mut line);
                }
                WireMember::Load { cell, input } => {
                    line.push_str("load ");
                    quote(self.cell_name(cell.raw()), &mut line);
                    let _ = write!(line, " {input}");
                }
            }
        }
        emit(&line, out);
    }

    fn cell_name(&self, cell: u32) -> &str {
        if cell < self.ir.cells.name.len() {
            string(self.ir, *self.ir.cells.name.get(cell))
        } else {
            ""
        }
    }

    /// The line of an output or tri-state port; none for an input.
    fn port(&self, p: u32, out: &mut String) {
        let ir = self.ir;
        let name = string(ir, *ir.ports.name.get(p));
        let bit = *ir.ports.bit.get(p);
        let driver = *ir.ports.driver.get(p);
        let mark = if *ir.ports.vector.get(p) != 0 {
            " vector"
        } else {
            ""
        };
        let mut line = String::new();
        match *ir.ports.dir.get(p) {
            BitPortDir::In => return,
            BitPortDir::Out => {
                line.push_str("output ");
                quote(name, &mut line);
                let _ = write!(line, " {bit}{mark} ");
                self.lit(driver, &mut line);
            }
            BitPortDir::Inout => {
                line.push_str("inout ");
                quote(name, &mut line);
                let _ = write!(line, " {bit}{mark}");
            }
            BitPortDir::TriOut => {
                line.push_str("tri ");
                quote(name, &mut line);
                let _ = write!(line, " {bit}");
                if driver < ir.tris.cell.len() {
                    self.keyed("en", *ir.tris.en.get(driver), &mut line);
                    self.keyed("data", *ir.tris.data.get(driver), &mut line);
                    let _ = write!(line, " lib {}", ir.tris.cell.get(driver));
                } else {
                    line.push_str(" bad_tri");
                }
            }
        }
        emit(&line, out);
    }
}

/// Writes the canonical text of a Bit IR.
///
/// `design` gives the names of the datapath regions that live nodes and cells use. The
/// printer expects a value that passes the verifier, and live modules with different names
/// (two live modules with one name are not printable). Dead rows are dropped and the rest is
/// renumbered, so the text of a value with dead rows reads back to a value that is not
/// `content_eq` to it. The interleaving of input and output port rows is not kept: inputs
/// are listed in node order, which is their port order for a built value, and outputs in
/// port order after the nodes. Live modules come in ID order. In a
/// module the live nodes come in ID order and are numbered `%1`, `%2`, ...; a row whose origin is not 0 ends in `scope N` before its region tag, and a module with another scope count than 1 says `scopes N` before its brace; then come the
/// cells and instances without outputs, then the output and tri-state ports. Regions are
/// numbered `#0`, `#1`, ... in region ID order.
#[must_use]
pub fn print(ir: &BitIr, design: &Design) -> String {
    let live = ir.modules();
    // The live nodes of each live module, and the regions in use. A cell output takes the
    // tag of its cell row.
    let by_module: Vec<Vec<u32>> = live
        .iter()
        .map(|m| ir.nodes_of(*m).iter().map(|n| n.raw()).collect())
        .collect();
    let mut used = BTreeSet::new();
    for (m, nodes) in live.iter().zip(&by_module) {
        for n in nodes {
            if !matches!(ir.nodes.kind.get(*n), NodeKind::CellOut | NodeKind::InstOut)
                && let Some(r) = ir.nodes.dp_region.get(*n)
            {
                used.insert(r.raw());
            }
        }
        for c in ir.cells_of(*m) {
            if let Some(r) = ir.cells.dp_region.get(c.raw()) {
                used.insert(r.raw());
            }
        }
    }
    let regions = region_numbers(&used);
    let mut out = String::from("sc.bit 1\n");
    region_lines(&regions, design, &mut out);
    let mut p = Printer {
        ir,
        numbers: vec![NONE; ir.nodes.alive.len() as usize],
        regions,
    };
    if let Some(zero) = p.numbers.first_mut() {
        *zero = 0;
    }
    for (m, nodes) in live.iter().zip(&by_module) {
        for (k, n) in nodes.iter().enumerate() {
            if let Some(slot) = p.numbers.get_mut(*n as usize) {
                *slot = u32::try_from(k + 1).unwrap_or(NONE);
            }
        }
        // The live outputs of each cell and instance row.
        let mut cell_outs: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
        let mut inst_outs: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
        for n in nodes {
            let row = ir.nodes.fanin.get(*n)[0];
            match ir.nodes.kind.get(*n) {
                NodeKind::CellOut => cell_outs.entry(row).or_default().push(*n),
                NodeKind::InstOut => inst_outs.entry(row).or_default().push(*n),
                _ => {}
            }
        }
        out.push_str("module ");
        quote(ir.module_name(*m), &mut out);
        let scopes = ir.module_scopes(*m);
        if scopes != 1 {
            let _ = write!(out, " scopes {scopes}");
        }
        out.push_str(" {\n");
        for n in nodes {
            let row = ir.nodes.fanin.get(*n)[0];
            match ir.nodes.kind.get(*n) {
                NodeKind::CellOut if row < ir.cells.alive.len() => {
                    // The line of a cell stands at its first output.
                    if let Some(outs) = cell_outs.get(&row)
                        && outs.first() == Some(n)
                    {
                        p.cell(row, outs, &mut out);
                    }
                }
                NodeKind::InstOut if row < ir.insts.alive.len() => {
                    if let Some(outs) = inst_outs.get(&row)
                        && outs.first() == Some(n)
                    {
                        p.inst(row, outs, &mut out);
                    }
                }
                _ => p.node(*n, &mut out),
            }
        }
        for c in ir.cells_of(*m) {
            if !cell_outs.contains_key(&c.raw()) {
                p.cell(c.raw(), &[], &mut out);
            }
        }
        for i in ir.insts_of(*m) {
            if !inst_outs.contains_key(&i.raw()) {
                p.inst(i.raw(), &[], &mut out);
            }
        }
        for port in ir.ports_of(*m) {
            p.port(port.raw(), &mut out);
        }
        for port in ir.inouts_of(*m) {
            p.port(port.raw(), &mut out);
        }
        for w in ir.wires_of(*m) {
            p.wire(&w, &mut out);
        }
        out.push_str("}\n");
    }
    out
}
