//! The text writer.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

use craft_core::id::DpRegionId;
use craft_db::Design;
use craft_irtext::print::{hex, loc, quote, region_lines, region_numbers, region_tag};

use super::{kind_text, pred_text};
use crate::attach::MemberOf;
use crate::ids::{NONE, OpId, StrId, ValueId, WModuleId};
use crate::ir::{REG_ASYNC, REG_EN_FIRST, REG_ENABLE, REG_KEEP, REG_RESET, WordIr};
use crate::op::{OpKind, Pred};

/// The text of a string of the table, empty for an ID outside it.
fn string(ir: &WordIr, id: u32) -> &str {
    if id < ir.strings.len() {
        ir.str(StrId::new(id))
    } else {
        ""
    }
}

struct Printer<'a> {
    ir: &'a WordIr,
    /// The print number of each value, `NONE` before it is numbered.
    numbers: Vec<u32>,
    regions: BTreeMap<u32, usize>,
}

impl Printer<'_> {
    fn value(&self, v: ValueId) -> String {
        match self.numbers.get(v.index()) {
            Some(n) if *n != NONE => format!("%{n}"),
            _ => format!("%bad{}", v.raw()),
        }
    }

    fn arg(&self, args: &[ValueId], i: usize) -> String {
        args.get(i)
            .map_or_else(|| "%bad".to_owned(), |v| self.value(*v))
    }

    fn list(&self, args: &[ValueId]) -> String {
        args.iter()
            .map(|v| self.value(*v))
            .collect::<Vec<_>>()
            .join(", ")
    }

    fn op(&self, op: OpId, out: &mut String) {
        let ir = self.ir;
        let kind = ir.op_kind(op);
        let args = ir.op_args(op);
        let attr = ir.op_attr(op);
        let results = ir.op_results(op);
        out.push_str("  ");
        if !results.is_empty() {
            let names: Vec<String> = results
                .clone()
                .map(|r| self.value(ValueId::new(r)))
                .collect();
            out.push_str(&names.join(", "));
            out.push_str(" = ");
        }
        out.push_str(kind_text(kind));
        if matches!(
            kind,
            OpKind::Reg | OpKind::Latch | OpKind::ClockGate | OpKind::Memory
        ) {
            out.push(' ');
            quote(string(ir, attr[1]), out);
        }
        match kind {
            OpKind::Input => {
                out.push(' ');
                quote(string(ir, attr[0]), out);
                if ir.port_is_vector(op) {
                    out.push_str(" vector");
                }
            }
            OpKind::Output => {
                out.push(' ');
                quote(string(ir, attr[0]), out);
                if ir.port_is_vector(op) {
                    out.push_str(" vector");
                }
                // An output of a library module has no driver: it lists the inputs that it
                // depends on, which may be none.
                if ir.is_library(ir.op_module(op)) {
                    if !args.is_empty() {
                        let _ = write!(out, " {}", self.list(&args));
                    }
                } else {
                    let _ = write!(out, " {}", self.arg(&args, 0));
                }
            }
            OpKind::Const => {
                let _ = write!(out, " {}", hex(ir.const_bits(op).words()));
            }
            OpKind::Undef => {}
            OpKind::WritePort => {
                let _ = write!(out, " {} prio {}", self.list(&args), attr[0]);
            }
            OpKind::Memory => {
                if attr[0] & REG_KEEP != 0 {
                    out.push_str(" keep");
                }
            }
            OpKind::Icmp => {
                let pred = Pred::from_code(attr[0])
                    .map_or_else(|| format!("bad{}", attr[0]), |p| pred_text(p).to_owned());
                let _ = write!(
                    out,
                    " {pred} {}, {}",
                    self.arg(&args, 0),
                    self.arg(&args, 1)
                );
            }
            OpKind::OnehotMux => {
                let mark = if ir.is_array_read(op) { "array " } else { "" };
                let _ = write!(out, " {mark}{}", self.list(&args));
            }
            OpKind::Macc => self.macc(op, &args, out),
            OpKind::Extract | OpKind::Replicate => {
                let _ = write!(out, " {}, {}", self.arg(&args, 0), attr[0]);
            }
            OpKind::Reg => self.reg(&args, attr[0], out),
            OpKind::Latch => {
                let _ = write!(out, " {}", self.list(&args));
                if attr[0] & REG_KEEP != 0 {
                    out.push_str(" keep");
                }
            }
            OpKind::Inst => self.inst(op, &args, out),
            _ => {
                let _ = write!(out, " {}", self.list(&args));
            }
        }
        if !results.is_empty() {
            let types: Vec<String> = results
                .map(|r| ir.value_ty(ValueId::new(r)).to_string())
                .collect();
            let _ = write!(out, " : {}", types.join(", "));
        }
        self.tags(op, out);
        if let Some(s) = ir.op_span(op) {
            loc(s.file, s.start, s.end, out);
        }
        out.push('\n');
    }

    /// The terms of a `macc`: `add|sub <value> [mul <value>] [zext|sext] [shl <n>]`.
    fn macc(&self, op: OpId, args: &[ValueId], out: &mut String) {
        let ir = self.ir;
        out.push(' ');
        let mut at = 0;
        // A macc with a bad attribute prints no terms; the verifier refuses it.
        for (i, t) in ir.macc_raw(op).unwrap_or_default().iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            let _ = write!(
                out,
                "{} {}",
                if t.sub { "sub" } else { "add" },
                self.arg(args, at)
            );
            at += 1;
            if t.product {
                let _ = write!(out, " mul {}", self.arg(args, at));
                at += 1;
            }
            if let Some(w) = t.ext.word() {
                let _ = write!(out, " {w}");
            }
            if t.shift != 0 {
                let _ = write!(out, " shl {}", t.shift);
            }
        }
    }

    /// The region tag and the anchor of an op, each preceded by a space.
    fn tags(&self, op: OpId, out: &mut String) {
        let ir = self.ir;
        if let Some(r) = ir.op_dp_region(op)
            && let Some(k) = self.regions.get(&r.raw())
        {
            region_tag(*k, out);
        }
        if let Some(a) = ir.op_anchor(op) {
            let _ = write!(out, " anchor {a}");
        }
    }

    /// The callee, the instance name and the arguments of an `inst`.
    fn inst(&self, op: OpId, args: &[ValueId], out: &mut String) {
        let ir = self.ir;
        let attr = ir.op_attr(op);
        out.push(' ');
        let callee = WModuleId::new(attr[0]);
        if callee.raw() < ir.modules_alive.len() {
            quote(ir.module_name(callee), out);
        } else {
            quote("", out);
        }
        out.push(' ');
        quote(string(ir, attr[1]), out);
        let _ = write!(out, " ({})", self.list(args));
    }

    /// The `inout` ports of a module and its attach entries, after the ops.
    fn wires(&self, m: WModuleId, out: &mut String) {
        let ir = self.ir;
        for p in ir.inout_ports(m) {
            out.push_str("  inout ");
            quote(p.name, out);
            if p.vector {
                out.push_str(" vector");
            }
            let _ = writeln!(out, " : i{}", p.width);
        }
        let inst_name = |inst: OpId| string(ir, ir.op_attr(inst)[1]).to_owned();
        for e in ir.attach_entries(m) {
            out.push_str("  attach ");
            quote(e.name, out);
            out.push(' ');
            let mut first = true;
            for mem in &e.members {
                if !first {
                    out.push_str(", ");
                }
                first = false;
                match mem.of {
                    MemberOf::Port { port } => {
                        out.push_str("port ");
                        quote(
                            ir.inout_ports(m).get(port as usize).map_or("", |p| p.name),
                            out,
                        );
                    }
                    MemberOf::Pin { inst, pin } => {
                        out.push_str("pin ");
                        quote(&inst_name(inst), out);
                        out.push(' ');
                        let name = ir
                            .inst_callee(m, inst)
                            .and_then(|c| ir.inout_ports(c).get(pin as usize).map(|p| p.name))
                            .unwrap_or("");
                        quote(name, out);
                    }
                    MemberOf::Load { inst, pin } => {
                        out.push_str("load ");
                        quote(&inst_name(inst), out);
                        out.push(' ');
                        let name = ir
                            .inst_callee(m, inst)
                            .and_then(|c| ir.input_name(c, pin))
                            .unwrap_or("");
                        quote(name, out);
                    }
                    MemberOf::Drive { inst, result } => {
                        out.push_str("drive ");
                        quote(&inst_name(inst), out);
                        out.push(' ');
                        let name = ir
                            .inst_callee(m, inst)
                            .and_then(|c| ir.output_name(c, result))
                            .unwrap_or("");
                        quote(name, out);
                    }
                }
                let _ = write!(out, " {}..{}", mem.lo, mem.hi);
            }
            out.push('\n');
        }
    }

    fn reg(&self, args: &[ValueId], flags: u32, out: &mut String) {
        let _ = write!(out, " {}, {}", self.arg(args, 0), self.arg(args, 1));
        let mut i = 2;
        if flags & REG_ENABLE != 0 {
            let _ = write!(out, " en {}", self.arg(args, i));
            i += 1;
        }
        if flags & REG_RESET != 0 {
            let kind = if flags & REG_ASYNC != 0 {
                "async"
            } else if flags & REG_EN_FIRST != 0 {
                "sync_en"
            } else {
                "sync"
            };
            let _ = write!(
                out,
                " rst {kind} {}, {}",
                self.arg(args, i),
                self.arg(args, i + 1)
            );
        }
        if flags & REG_KEEP != 0 {
            out.push_str(" keep");
        }
    }
}

/// Writes the canonical text of a Word IR.
///
/// `design` gives the names of the datapath regions that live ops use. The printer expects
/// a value that passes the verifier, and live modules with different names (two live modules
/// with one name are not printable). Dead ops are dropped and the rest is renumbered, so the
/// text of a value with dead ops reads back to a value that is not `content_eq` to it. Live
/// modules come in ID order and live ops in ID order.
/// Values are numbered `%0`, `%1`, ... per module in print order, and regions `#0`, `#1`, ...
/// in region ID order.
#[must_use]
pub fn print(ir: &WordIr, design: &Design) -> String {
    let mut by_module: Vec<Vec<OpId>> = vec![Vec::new(); ir.modules_alive.len() as usize];
    for o in 0..ir.op_count() {
        let op = OpId::new(o);
        if ir.is_alive(op)
            && let Some(list) = by_module.get_mut(ir.op_module(op).index())
        {
            list.push(op);
        }
    }
    let live = ir.modules();
    let used: BTreeSet<u32> = live
        .iter()
        .flat_map(|m| &by_module[m.index()])
        .filter_map(|op| ir.op_dp_region(*op))
        .map(DpRegionId::raw)
        .collect();
    let regions = region_numbers(&used);
    let mut out = String::from("sc.word 1\n");
    region_lines(&regions, design, &mut out);
    let mut p = Printer {
        ir,
        numbers: vec![NONE; ir.value_count() as usize],
        regions,
    };
    for m in live {
        let mut n = 0u32;
        for op in &by_module[m.index()] {
            for r in ir.op_results(*op) {
                if let Some(slot) = p.numbers.get_mut(r as usize) {
                    *slot = n;
                }
                n += 1;
            }
        }
        out.push_str(if ir.is_library(m) {
            "library "
        } else {
            "module "
        });
        quote(ir.module_name(m), &mut out);
        out.push_str(" {\n");
        for op in &by_module[m.index()] {
            p.op(*op, &mut out);
        }
        p.wires(m, &mut out);
        out.push_str("}\n");
    }
    out
}
