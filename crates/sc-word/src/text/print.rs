//! The text writer.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

use sc_core::id::DpRegionId;
use sc_db::Design;

use super::{kind_text, pred_text};
use crate::ids::{NONE, OpId, StrId, ValueId, WModuleId};
use crate::ir::{REG_ASYNC, REG_ENABLE, REG_RESET, WordIr};
use crate::op::{OpKind, Pred};

/// Writes `s` as a quoted string: `"`, `\` and newline as `\"`, `\\` and `\n`, other control
/// bytes as `\xHH`, other characters as they are.
fn quote(s: &str, out: &mut String) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            c if (c as u32) < 0x20 || c as u32 == 0x7f => {
                let _ = write!(out, "\\x{:02x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// The text of a string of the table, empty for an ID outside it.
fn string(ir: &WordIr, id: u32) -> &str {
    if id < ir.strings.len() {
        ir.str(StrId::new(id))
    } else {
        ""
    }
}

/// A constant in lower-case hex without leading zeros.
fn hex(words: &[u32]) -> String {
    let Some(top) = words.iter().rposition(|w| *w != 0) else {
        return "0x0".to_owned();
    };
    let mut s = format!("0x{:x}", words[top]);
    for w in words[..top].iter().rev() {
        let _ = write!(s, "{w:08x}");
    }
    s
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
        if matches!(kind, OpKind::Reg | OpKind::Latch | OpKind::ClockGate) {
            out.push(' ');
            quote(string(ir, attr[1]), out);
        }
        match kind {
            OpKind::Input => {
                out.push(' ');
                quote(string(ir, attr[0]), out);
            }
            OpKind::Output => {
                out.push(' ');
                quote(string(ir, attr[0]), out);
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
            OpKind::DontCare => {}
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
            OpKind::Slice | OpKind::Replicate => {
                let _ = write!(out, " {}, {}", self.arg(&args, 0), attr[0]);
            }
            OpKind::Reg => self.reg(&args, attr[0], out),
            OpKind::Inst => {
                out.push(' ');
                let callee = WModuleId::new(attr[0]);
                if callee.raw() < ir.modules_alive.len() {
                    quote(ir.module_name(callee), out);
                } else {
                    quote("", out);
                }
                out.push(' ');
                quote(string(ir, attr[1]), out);
                let _ = write!(out, " ({})", self.list(&args));
            }
            _ => {
                let _ = write!(out, " {}", self.list(&args));
            }
        }
        if !results.is_empty() {
            let types: Vec<String> = results
                .map(|r| format!("i{}", ir.value_width(ValueId::new(r))))
                .collect();
            let _ = write!(out, " : {}", types.join(", "));
        }
        if let Some(r) = ir.op_dp_region(op)
            && let Some(k) = self.regions.get(&r.raw())
        {
            let _ = write!(out, " #{k}");
        }
        if let Some(s) = ir.op_span(op) {
            out.push_str(" loc ");
            quote(s.file, out);
            let _ = write!(out, " {}..{}", s.start, s.end);
        }
        out.push('\n');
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
    }
}

/// Writes the canonical text of a Word IR.
///
/// `design` gives the names of the datapath regions that live ops use. The printer expects
/// a value that passes the verifier. Live modules come in ID order and live ops in ID order.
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
    let regions: BTreeMap<u32, usize> = used.iter().enumerate().map(|(k, r)| (*r, k)).collect();
    let mut out = String::from("sc.word 1\n");
    for (r, k) in &regions {
        let _ = write!(out, "dp_region #{k} ");
        quote(region_name(design, *r), &mut out);
        out.push('\n');
    }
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
        out.push_str("}\n");
    }
    out
}

fn region_name(design: &Design, r: u32) -> &str {
    use sc_core::names::NameLookup;
    if r < design.dp_regions.len() {
        let id = *design.dp_regions.name.get(r);
        if id.raw() < design.names.len() {
            return design.name(id);
        }
    }
    ""
}
