//! The canonical printer of the tree. It exists for round trips: `parse(print(t))` is `t`.

use std::fmt::Write as _;

use crate::ast::{Line, Module, ModuleKind, Op, ResetKind, Val, WordText};

/// Writes the canonical text of the tree.
#[must_use]
pub fn print(ast: &WordText) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "sc.word {}", ast.version);
    for r in &ast.regions {
        let _ = write!(out, "dp_region #{} ", r.id);
        string(&mut out, &r.name);
        out.push('\n');
    }
    for m in &ast.modules {
        module(&mut out, m);
    }
    out
}

fn module(out: &mut String, m: &Module) {
    out.push_str(match m.kind {
        ModuleKind::Module => "module ",
        ModuleKind::Library => "library ",
    });
    string(out, &m.name);
    out.push_str(" {\n");
    for l in &m.lines {
        line(out, l);
    }
    out.push_str("}\n");
}

/// Writes a string with the escapes of the page.
fn string(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            c if c.is_ascii_control() => {
                let _ = write!(out, "\\x{:02x}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

fn list(out: &mut String, vals: &[Val]) {
    for (i, v) in vals.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        let _ = write!(out, "%{}", v.name);
    }
}

fn line(out: &mut String, l: &Line) {
    out.push_str("  ");
    if !l.results.is_empty() {
        list(out, &l.results);
        out.push_str(" = ");
    }
    op(out, &l.op);
    if !l.types.is_empty() {
        out.push_str(" : ");
        for (i, t) in l.types.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            let _ = write!(out, "i{}", t.width);
        }
    }
    if let Some(r) = &l.region {
        let _ = write!(out, " #{}", r.id);
    }
    if let Some(loc) = &l.loc {
        out.push_str(" loc ");
        string(out, &loc.file);
        let _ = write!(out, " {}..{}", loc.start, loc.end);
    }
    out.push('\n');
}

fn op(out: &mut String, o: &Op) {
    match o {
        Op::Input { name } => {
            out.push_str("input ");
            string(out, name);
        }
        Op::Output { name, value } => {
            out.push_str("output ");
            string(out, name);
            let _ = write!(out, " %{}", value.name);
        }
        Op::OutputLib { name, deps } => {
            out.push_str("output ");
            string(out, name);
            if !deps.is_empty() {
                out.push(' ');
                list(out, deps);
            }
        }
        Op::Const { hex } => {
            let _ = write!(out, "const 0x{hex}");
        }
        Op::Dontcare => out.push_str("dontcare"),
        Op::List { op, args } => {
            let _ = write!(out, "{} ", op.name());
            list(out, args);
        }
        Op::Unary { op, arg } => {
            let _ = write!(out, "{} %{}", op.name(), arg.name);
        }
        Op::Icmp { pred, a, b } => {
            let _ = write!(out, "icmp {} %{}, %{}", pred.name(), a.name, b.name);
        }
        Op::Slice { arg, lo } => {
            let _ = write!(out, "slice %{}, {lo}", arg.name);
        }
        Op::Replicate { arg, count } => {
            let _ = write!(out, "replicate %{}, {count}", arg.name);
        }
        Op::Mux { sel, t, f } => {
            let _ = write!(out, "mux %{}, %{}, %{}", sel.name, t.name, f.name);
        }
        Op::OnehotMux { args } => {
            out.push_str("onehot_mux ");
            list(out, args);
        }
        Op::Tristate { en, data } => {
            let _ = write!(out, "tristate %{}, %{}", en.name, data.name);
        }
        Op::Reg {
            name,
            clk,
            d,
            en,
            rst,
        } => {
            out.push_str("reg ");
            string(out, name);
            let _ = write!(out, " %{}, %{}", clk.name, d.name);
            if let Some(e) = en {
                let _ = write!(out, " en %{}", e.name);
            }
            if let Some(r) = rst {
                let kind = match r.kind {
                    ResetKind::Sync => "sync",
                    ResetKind::Async => "async",
                };
                let _ = write!(out, " rst {kind} %{}, %{}", r.signal.name, r.value.name);
            }
        }
        Op::Latch { name, en, d } => {
            out.push_str("latch ");
            string(out, name);
            let _ = write!(out, " %{}, %{}", en.name, d.name);
        }
        Op::ClockGate { name, clk, en, te } => {
            out.push_str("clock_gate ");
            string(out, name);
            let _ = write!(out, " %{}, %{}, %{}", clk.name, en.name, te.name);
        }
        Op::Inst {
            callee, name, args, ..
        } => {
            out.push_str("inst ");
            string(out, callee);
            out.push(' ');
            string(out, name);
            out.push_str(" (");
            list(out, args);
            out.push(')');
        }
    }
}
