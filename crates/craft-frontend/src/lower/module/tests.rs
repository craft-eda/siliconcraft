//! Tests of the module lowering: drivers, names, ports and instances.
//!
//! Each test builds an exchange, lowers it with `lower` and compares the Word IR text with the
//! expected text, evaluates the module with the test interpreter, or checks the diagnostics.

#![allow(
    clippy::too_many_lines,
    clippy::many_single_char_names,
    reason = "one test per rule, with operands a, b and c"
)]

use craft_api::diag::{Diagnostic, Location, Severity};
use craft_db::Design;
use craft_word::{OpKind, Report, VerifyOptions};

use super::super::eval::{Built, Dc, OPTS, eval};
use super::super::{BlackBox, Lowered, lower, lower_black_boxes};
use crate::cells::{CellPort, Cells, Dir, Standing};
use crate::codes::{
    RTL0202, RTL0203, RTL0216, RTL0217, RTL0222, RTL0225, RTL0226, RTL0227, RTL0229, RTL0230,
    RTL0232, RTL0233, RTL0253, RTL0254, RTL0266, RTL0267, RTL0269, RTL0270, RTL0271, RTL0278,
    RTL0284, WIDTH_RULE,
};
use crate::exchange::build::{ExBuilder, ModBuilder, span};
use crate::exchange::model::{BinOp, ConvKind, Exchange, Expr, Span, UnaryOp, VarKind};

fn lowered(ex: &Exchange) -> Lowered {
    lower(ex, &OPTS, None).unwrap_or_else(|d| panic!("lowering failed: {d:#?}"))
}

fn errors(ex: &Exchange) -> Vec<Diagnostic> {
    match lower(ex, &OPTS, None) {
        Ok(l) => panic!("lowering worked:\n{}", text(&l)),
        Err(d) => d,
    }
}

/// The text of the Word IR with the source locations of the ops cut off.
fn text(l: &Lowered) -> String {
    let mut out = String::new();
    for line in with_locs(l).lines() {
        out.push_str(line.split_once(" loc \"").map_or(line, |(head, _)| head));
        out.push('\n');
    }
    out
}

/// The text of the Word IR as it is printed.
fn with_locs(l: &Lowered) -> String {
    craft_word::print(&l.ir, &Design::new())
}

/// Asserts that the verifier finds nothing in the lowered IR.
fn assert_clean(l: &Lowered) {
    let r = verify(l);
    assert!(r.diags.is_empty(), "{:?}", r.diags);
}

fn verify(l: &Lowered) -> Report {
    craft_word::verify(
        &l.ir,
        &Design::new().dp_regions,
        &VerifyOptions::structural(0),
    )
}

/// The first top module as a built module for the interpreter.
fn built(l: &Lowered) -> Built {
    Built {
        ir: l.ir.clone(),
        m: l.tops[0],
        reads: Vec::new(),
        diags: Vec::new(),
    }
}

fn run(l: &Lowered, ins: &[(&str, u128)]) -> std::collections::BTreeMap<String, u128> {
    eval(&built(l), ins, Dc::Zero)
}

/// The diagnostics of a code.
fn of<'d>(diags: &'d [Diagnostic], code: &craft_api::diag::Code) -> Vec<&'d Diagnostic> {
    diags.iter().filter(|d| d.code() == *code).collect()
}

/// A span of `test.sv` that the test can find in a message.
fn at(start: u32, end: u32) -> Span {
    Span {
        file: 0,
        start,
        end,
    }
}

/// `v[i]` for a variable `v` of `w` bits.
fn bit(m: &mut ModBuilder<'_>, v: u32, w: u32, i: u32, four: bool) -> u32 {
    let base = m.refv(v);
    let it = m.bits(32, false, false);
    let index = m.konst(it, &format!("{i:x}"));
    let ty = m.bits(1, false, four);
    m.expr(Expr::Index {
        base,
        index,
        left: i32::try_from(w - 1).unwrap(),
        right: 0,
        elem: 1,
        ty,
        span: span(),
    })
}

/// `v[hi:lo]` for a variable `v` of `w` bits.
fn part(m: &mut ModBuilder<'_>, v: u32, w: u32, hi: u32, lo: u32) -> u32 {
    let base = m.refv(v);
    let ty = m.bits(hi - lo + 1, false, false);
    m.expr(Expr::Range {
        base,
        msb: i64::from(hi),
        lsb: i64::from(lo),
        left: i32::try_from(w - 1).unwrap(),
        right: 0,
        elem: 1,
        ty,
        span: span(),
    })
}

fn set_assign_span(ex: &mut Exchange, module: usize, assign: usize, s: Span) {
    ex.modules[module].assigns[assign].span = s;
}

#[test]
fn per_bit_chain_has_no_false_cycle() {
    // c[0] = cin; c[i+1] = c[i] ^ a[i]: every bit of `c` has its own driver, so `c` as a whole
    // is not in a cycle.
    let mut b = ExBuilder::new();
    let t8 = b.bits(8, false, false);
    let t9 = b.bits(9, false, false);
    let t1 = b.bits(1, false, false);
    let mut m = b.module("t");
    let a = m.input("a", t8);
    let cin = m.input("cin", t1);
    let y = m.output("y", t9);
    let c = m.var("c", VarKind::Wire, t9);
    let lhs = bit(&mut m, c, 9, 0, false);
    let rhs = m.refv(cin);
    m.assign(lhs, rhs);
    for i in 0..8 {
        let lhs = bit(&mut m, c, 9, i + 1, false);
        let (p, q) = (bit(&mut m, c, 9, i, false), bit(&mut m, a, 8, i, false));
        let rhs = m.binary(BinOp::Xor, p, q);
        m.assign(lhs, rhs);
    }
    let (ly, rc) = (m.refv(y), m.refv(c));
    m.assign(ly, rc);
    m.done();
    let l = lowered(&b.finish(&[0]));
    let r = verify(&l);
    assert!(r.diags.is_empty(), "{:?}", r.diags);
    // The reference: a ripple of xors.
    for (a, cin) in [(0b0000_0110u128, 1u128), (0xa5, 0), (0xff, 1), (0, 0)] {
        let mut c = cin;
        for i in 0..8 {
            let prev = (c >> i) & 1;
            c |= (prev ^ ((a >> i) & 1)) << (i + 1);
        }
        assert_eq!(
            run(&l, &[("a", a), ("cin", cin)])["y"],
            c,
            "a={a:#x} cin={cin}"
        );
    }
}

#[test]
fn part_selects_of_one_variable_read_each_other() {
    // s[3:0] = a; s[7:4] = s[3:0] ^ b: one assignment reads the part that the other drives.
    let mut b = ExBuilder::new();
    let t4 = b.bits(4, false, false);
    let t8 = b.bits(8, false, false);
    let mut m = b.module("t");
    let a = m.input("a", t4);
    let bb = m.input("b", t4);
    let y = m.output("y", t8);
    let s = m.var("s", VarKind::Wire, t8);
    let (lo, ra) = (part(&mut m, s, 8, 3, 0), m.refv(a));
    m.assign(lo, ra);
    let hi = part(&mut m, s, 8, 7, 4);
    let (rd, rb) = (part(&mut m, s, 8, 3, 0), m.refv(bb));
    let x = m.binary(BinOp::Xor, rd, rb);
    m.assign(hi, x);
    let (ly, rs) = (m.refv(y), m.refv(s));
    m.assign(ly, rs);
    m.done();
    let l = lowered(&b.finish(&[0]));
    assert_eq!(l.diags, Vec::new());
    assert_clean(&l);
    assert_eq!(
        text(&l),
        "sc.word 1\nmodule \"t\" {\n  %0 = input \"a\" : i4\n  %1 = input \"b\" : i4\n  \
         %2 = xor %0, %1 : i4\n  %3 = concat %2, %0 : i8\n  output \"y\" %3\n}\n"
    );
    assert_eq!(run(&l, &[("a", 0x5), ("b", 0x3)])["y"], 0x65);
}

#[test]
fn overlapping_drivers_is_rtl0202() {
    // assign y[3:0] = a; assign y[2] = b.
    let mut b = ExBuilder::new();
    let t4 = b.bits(4, false, false);
    let t1 = b.bits(1, false, false);
    let mut m = b.module("t");
    let a = m.input("a", t4);
    let bb = m.input("b", t1);
    let y = m.output("y", t4);
    let (l0, r0) = (part(&mut m, y, 4, 3, 0), m.refv(a));
    m.assign(l0, r0);
    let (l1, r1) = (bit(&mut m, y, 4, 2, false), m.refv(bb));
    m.assign(l1, r1);
    m.done();
    let mut ex = b.finish(&[0]);
    set_assign_span(&mut ex, 0, 0, at(10, 20));
    set_assign_span(&mut ex, 0, 1, at(30, 40));
    let d = errors(&ex);
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0].code(), RTL0202);
    assert_eq!(d[0].severity(), Severity::Error);
    assert_eq!(
        d[0].message,
        "bits [2:2] of `y` have more than one driver: the continuous assignment at \
         test.sv:10..20 and the continuous assignment at test.sv:30..40"
    );
    let loc = |s, e| Location::Span {
        file: "test.sv".into(),
        start: s,
        end: e,
    };
    assert_eq!(d[0].locations, vec![loc(10, 20), loc(30, 40)]);
    assert_eq!(
        d[0].payload["drivers"],
        serde_json::json!(["assign", "assign"])
    );
}

#[test]
fn input_port_and_whole_variable_drivers_overlap() {
    // An assignment to an input port, and a whole variable that a later bit write overlaps.
    let mut b = ExBuilder::new();
    let t4 = b.bits(4, false, false);
    let t1 = b.bits(1, false, false);
    let mut m = b.module("t");
    let a = m.input("a", t4);
    let bb = m.input("b", t1);
    let (la, rb) = (m.refv(a), m.refv(bb));
    let rb4 = {
        let t4 = m.bits(4, false, false);
        m.expr(Expr::Conv {
            kind: ConvKind::Resize,
            a: rb,
            ty: t4,
            span: span(),
        })
    };
    m.assign(la, rb4);
    m.done();
    let mut ex = b.finish(&[0]);
    set_assign_span(&mut ex, 0, 0, at(5, 9));
    let d = errors(&ex);
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0].code(), RTL0202);
    assert!(
        d[0].message.starts_with(
            "bits [3:0] of `a` have more than one driver: the input port `a` at test.sv:0..0 and \
             the continuous assignment at test.sv:5..9"
        ),
        "{}",
        d[0].message
    );
    assert_eq!(
        d[0].payload["drivers"],
        serde_json::json!(["port", "assign"])
    );

    // A whole-variable write and a bit write.
    let mut b = ExBuilder::new();
    let t4 = b.bits(4, false, false);
    let t1 = b.bits(1, false, false);
    let mut m = b.module("t");
    let a = m.input("a", t4);
    let bb = m.input("b", t1);
    let y = m.output("y", t4);
    let (ly, ra) = (m.refv(y), m.refv(a));
    m.assign(ly, ra);
    let (l1, rb) = (bit(&mut m, y, 4, 3, false), m.refv(bb));
    m.assign(l1, rb);
    m.done();
    let d = errors(&b.finish(&[0]));
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0].code(), RTL0202);
    assert!(
        d[0].message
            .starts_with("bits [3:3] of `y` have more than one driver"),
        "{}",
        d[0].message
    );
}

/// `module t` with the inputs `ins` (name, bits) and outputs `outs`, and a `wire`/`variable`
/// per `vars` entry; `f` adds the assignments from the variables in order inputs, outputs,
/// vars.
fn simple(
    ins: &[(&str, u32)],
    outs: &[(&str, u32)],
    vars: &[(&str, u32)],
    f: impl FnOnce(&mut ModBuilder<'_>, &[u32]),
) -> Exchange {
    let mut b = ExBuilder::new();
    let tys: Vec<u32> = ins
        .iter()
        .chain(outs)
        .chain(vars)
        .map(|(_, w)| b.bits(*w, false, false))
        .collect();
    let mut m = b.module("t");
    let mut all = Vec::new();
    for (i, (n, _)) in ins.iter().enumerate() {
        all.push(m.input(n, tys[i]));
    }
    for (i, (n, _)) in outs.iter().enumerate() {
        all.push(m.output(n, tys[ins.len() + i]));
    }
    for (i, (n, _)) in vars.iter().enumerate() {
        all.push(m.var(n, VarKind::Wire, tys[ins.len() + outs.len() + i]));
    }
    f(&mut m, &all);
    m.done();
    b.finish(&[0])
}

/// `assign lhs = rhs` for two variables.
fn copy(m: &mut ModBuilder<'_>, lhs: u32, rhs: u32) {
    let (l, r) = (m.refv(lhs), m.refv(rhs));
    m.assign(l, r);
}

#[test]
fn undriven_read_by_type() {
    // A four-state variable reads as undef, a two-state one as 0, and one with an initial
    // value as that value; each gives one RTL0203 warning.
    let mut b = ExBuilder::new();
    let l4 = b.bits(4, false, true);
    let b4 = b.bits(4, false, false);
    let mut m = b.module("t");
    let y4 = m.output("y4", l4);
    let y2 = m.output("y2", b4);
    let yi = m.output("yi", b4);
    let u4 = m.var("u4", VarKind::Variable, l4);
    let u2 = m.var("u2", VarKind::Variable, b4);
    let ui = m.var("ui", VarKind::Variable, b4);
    let five = m.konst(b4, "5");
    m.set_init(ui, five);
    copy(&mut m, y4, u4);
    copy(&mut m, y2, u2);
    copy(&mut m, yi, ui);
    m.done();
    let mut ex = b.finish(&[0]);
    // The reads are at distinct places.
    for (i, (s, e)) in [(1, 2), (3, 4), (5, 6)].into_iter().enumerate() {
        let rhs = ex.modules[0].assigns[i].rhs as usize;
        if let Expr::Ref { span, .. } = &mut ex.modules[0].exprs[rhs] {
            *span = at(s, e);
        }
    }
    let l = lowered(&ex);
    assert_eq!(
        text(&l),
        "sc.word 1\nmodule \"t\" {\n  %0 = undef : i4\n  %1 = const 0x0 : i4\n  \
         %2 = const 0x5 : i4\n  output \"y4\" %0\n  output \"y2\" %1\n  output \"yi\" %2\n}\n"
    );
    let w: Vec<&Diagnostic> = of(&l.diags, &RTL0203);
    assert_eq!(w.len(), 3, "{:#?}", l.diags);
    assert!(w.iter().all(|d| d.severity() == Severity::Warning));
    assert_eq!(
        w[0].message,
        "bits [3:0] of `u4` are read and never driven; they read as don't care, as x is \
         (IEEE 1800-2023 6.8, Table 6-7)"
    );
    assert_eq!(
        w[1].message,
        "bits [3:0] of `u2` are read and never driven; they read as 0 \
         (IEEE 1800-2023 6.8, Table 6-7)"
    );
    assert_eq!(
        w[2].message,
        "bits [3:0] of `ui` are read and never driven; they read as the initial value of \
         the variable (IEEE 1800-2023 6.8)"
    );
    // The location is the first read.
    let loc = |s, e| {
        vec![Location::Span {
            file: "test.sv".into(),
            start: s,
            end: e,
        }]
    };
    assert_eq!(w[0].locations, loc(1, 2));
    assert_eq!(w[1].locations, loc(3, 4));
    assert_eq!(w[2].locations, loc(5, 6));
    assert_eq!(w[0].payload["variable"], "u4");
    assert_eq!(w[0].payload["ranges"], serde_json::json!([[0, 4]]));
    // No unknown value reaches a two-state conversion here.
    assert_eq!(of(&l.diags, &RTL0225).len(), 0);
    let out = run(&l, &[]);
    assert_eq!((out["y2"], out["yi"]), (0, 5));
}

#[test]
fn undriven_reads_name_each_range_once_per_variable() {
    // Two reads of one variable, and a driven part in the middle: the undriven ranges are
    // listed in one warning.
    let mut ex = simple(&[("a", 2)], &[("y", 8)], &[("v", 8)], |m, v| {
        let (a, y, vv) = (v[0], v[1], v[2]);
        let lhs = part(m, vv, 8, 3, 2);
        let rhs = m.refv(a);
        m.assign(lhs, rhs);
        copy(m, y, vv);
    });
    ex.modules[0].vars[2].kind = VarKind::Variable;
    let l = lowered(&ex);
    let w = of(&l.diags, &RTL0203);
    assert_eq!(w.len(), 1, "{:#?}", l.diags);
    assert_eq!(
        w[0].message,
        "bits [1:0], [7:4] of `v` are read and never driven; they read as 0 \
         (IEEE 1800-2023 6.8, Table 6-7)"
    );
    assert_eq!(
        text(&l),
        "sc.word 1\nmodule \"t\" {\n  %0 = input \"a\" : i2\n  %1 = const 0x0 : i2\n  \
         %2 = const 0x0 : i4\n  %3 = concat %2, %0, %1 : i8\n  output \"y\" %3\n}\n"
    );
}

#[test]
fn placeholder_chain_resolves() {
    // assign a = b; assign c = a; with b an input, in either source order.
    for swapped in [false, true] {
        let ex = simple(&[("b", 8)], &[("c", 8)], &[("a", 8)], |m, v| {
            let (b, c, a) = (v[0], v[1], v[2]);
            if swapped {
                copy(m, c, a);
                copy(m, a, b);
            } else {
                copy(m, a, b);
                copy(m, c, a);
            }
        });
        let l = lowered(&ex);
        assert_eq!(l.diags, Vec::new(), "swapped={swapped}");
        assert_eq!(
            text(&l),
            "sc.word 1\nmodule \"t\" {\n  %0 = input \"b\" : i8\n  output \"c\" %0\n}\n",
            "swapped={swapped}"
        );
        assert_eq!(run(&l, &[("b", 0x5a)])["c"], 0x5a);
    }
}

#[test]
fn placeholders_are_dead_after_resolve() {
    let ex = simple(&[("b", 8)], &[("c", 8)], &[("a", 8)], |m, v| {
        copy(m, v[2], v[0]);
        copy(m, v[1], v[2]);
    });
    let l = lowered(&ex);
    let m = l.tops[0];
    // The placeholders were made (killed ops keep their rows) and none is alive.
    assert!(l.ir.op_count() > 2, "no placeholder was made");
    let live: Vec<OpKind> =
        l.ir.ops_of(m)
            .into_iter()
            .map(|o| l.ir.op_kind(o))
            .collect();
    assert_eq!(live, [OpKind::Input, OpKind::Output]);
    let dead: usize = (0..l.ir.op_count())
        .map(craft_word::OpId::new)
        .filter(|o| !l.ir.is_alive(*o))
        .count();
    assert_eq!(dead, 3, "one placeholder per read of a, b and c");
    let r = verify(&l);
    assert!(r.diags.is_empty(), "{:?}", r.diags);
}

#[test]
fn assign_only_loop_is_rtl0217() {
    // assign a = b; assign b = a;
    let ex = simple(&[], &[], &[("a", 8), ("b", 8)], |m, v| {
        copy(m, v[0], v[1]);
        copy(m, v[1], v[0]);
    });
    let mut ex = ex;
    set_assign_span(&mut ex, 0, 0, at(10, 20));
    set_assign_span(&mut ex, 0, 1, at(30, 40));
    let d = errors(&ex);
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0].code(), RTL0217);
    assert_eq!(d[0].severity(), Severity::Error);
    assert_eq!(
        d[0].message,
        "assignments drive `b`, `a` from each other and no logic is between them"
    );
    assert_eq!(d[0].payload["variables"], serde_json::json!(["b", "a"]));
    assert_eq!(d[0].locations.len(), 2);

    // A longer loop through three variables names all three.
    let ex = simple(&[], &[], &[("a", 8), ("b", 8), ("c", 8)], |m, v| {
        copy(m, v[0], v[1]);
        copy(m, v[1], v[2]);
        copy(m, v[2], v[0]);
    });
    let d = errors(&ex);
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0].code(), RTL0217);
    assert_eq!(d[0].payload["variables"].as_array().unwrap().len(), 3);
}

#[test]
fn combinational_loop_reaches_verifier() {
    // assign a = b ^ c; assign b = a: the xor is in the loop, so lowering keeps it and the
    // verifier reports it.
    let ex = simple(&[("c", 8)], &[("y", 8)], &[("a", 8), ("b", 8)], |m, v| {
        let (c, y, a, b) = (v[0], v[1], v[2], v[3]);
        let la = m.refv(a);
        let (rb, rc) = (m.refv(b), m.refv(c));
        let x = m.binary(BinOp::Xor, rb, rc);
        m.assign(la, x);
        copy(m, b, a);
        copy(m, y, a);
    });
    let l = lowered(&ex);
    let r = verify(&l);
    let cycles: Vec<&Diagnostic> = r
        .diags
        .iter()
        .filter(|d| d.code().as_str() == "WRD0104")
        .collect();
    assert_eq!(cycles.len(), 1, "{:?}", r.diags);
    assert!(
        cycles[0].message.starts_with("combinational cycle in t: "),
        "{}",
        cycles[0].message
    );
    // Nothing else is wrong with the IR.
    assert_eq!(r.diags.len(), 1, "{:?}", r.diags);
}

#[test]
fn resolve_is_linear() {
    // A chain of 100 000 assignments `w[i] = w[i-1]`: a quadratic resolve does not finish,
    // and a recursive one overflows the stack.
    let n = 100_000u32;
    let mut b = ExBuilder::new();
    let t = b.bits(8, false, false);
    let mut m = b.module("t");
    let x = m.input("x", t);
    let y = m.output("y", t);
    let mut prev = x;
    for i in 0..n {
        let w = m.var(&format!("w{i}"), VarKind::Wire, t);
        copy(&mut m, w, prev);
        prev = w;
    }
    copy(&mut m, y, prev);
    m.done();
    let l = lowered(&b.finish(&[0]));
    assert_eq!(
        text(&l),
        "sc.word 1\nmodule \"t\" {\n  %0 = input \"x\" : i8\n  output \"y\" %0\n}\n"
    );
    assert!(l.ir.op_count() > n, "one placeholder per variable");
}

/// A module `name` with the inputs `a` and `b` and the output `y = a + b`, all `w` bits.
fn adder(b: &mut ExBuilder, name: &str, w: u32) -> u32 {
    let t = b.bits(w, false, false);
    let mut m = b.module(name);
    let a = m.input("a", t);
    let bb = m.input("b", t);
    let y = m.output("y", t);
    let (ly, ra, rb) = (m.refv(y), m.refv(a), m.refv(bb));
    let s = m.binary(BinOp::Add, ra, rb);
    m.assign(ly, s);
    m.done()
}

/// Adds an instance of `callee` (an adder of `w` bits) to `m`, driven by the inputs `a`, `b`
/// and driving the output `y`.
fn use_adder(m: &mut ModBuilder<'_>, name: &str, callee: u32, vars: (u32, u32, u32)) {
    let (ra, rb, ry) = (m.refv(vars.0), m.refv(vars.1), m.refv(vars.2));
    m.inst(name, callee, &[Some(ra), Some(rb), Some(ry)]);
}

fn module_names(l: &Lowered) -> Vec<String> {
    l.ir.modules()
        .into_iter()
        .map(|m| l.ir.module_name(m).to_owned())
        .collect()
}

#[test]
fn one_variant_per_parameter_values() {
    // Two instances share the module of `W = 8`; the instance of `W = 16` is `adder_1`.
    let mut b = ExBuilder::new();
    let m8 = adder(&mut b, "adder", 8);
    let m16 = adder(&mut b, "adder", 16);
    let t8 = b.bits(8, false, false);
    let t16 = b.bits(16, false, false);
    let mut top = b.module("top");
    let (a, bb) = (top.input("a", t8), top.input("b", t8));
    let (c, d) = (top.input("c", t16), top.input("d", t16));
    let (y0, y1) = (top.output("y0", t8), top.output("y1", t8));
    let y2 = top.output("y2", t16);
    use_adder(&mut top, "u0", m8, (a, bb, y0));
    use_adder(&mut top, "u1", m8, (a, bb, y1));
    use_adder(&mut top, "u2", m16, (c, d, y2));
    top.done();
    let l = lowered(&b.finish(&[2]));
    assert_eq!(module_names(&l), ["adder", "adder_1", "top"]);
    // The later parameter set is a copy of the definition by a copy link, not by its name.
    assert_eq!(
        l.parameter_sets,
        [("adder_1".to_owned(), "adder".to_owned())]
    );
    let t = text(&l);
    assert!(t.contains("inst \"adder\" \"u0\" (%0, %1) : i8"), "{t}");
    assert!(t.contains("inst \"adder\" \"u1\" (%0, %1) : i8"), "{t}");
    assert!(t.contains("inst \"adder_1\" \"u2\" (%2, %3) : i16"), "{t}");
    let r = verify(&l);
    assert!(r.diags.is_empty(), "{:?}", r.diags);
    // `tops` names the Word module of the top module.
    assert_eq!(l.tops.len(), 1);
    assert_eq!(l.ir.module_name(l.tops[0]), "top");
}

#[test]
fn variant_name_skips_user_module() {
    // A module that the user named `adder_1` makes the second specialisation `adder_2`.
    let mut b = ExBuilder::new();
    let m8 = adder(&mut b, "adder", 8);
    let m16 = adder(&mut b, "adder", 16);
    let user = adder(&mut b, "adder_1", 8);
    let t8 = b.bits(8, false, false);
    let t16 = b.bits(16, false, false);
    let mut top = b.module("top");
    let (a, bb) = (top.input("a", t8), top.input("b", t8));
    let (c, d) = (top.input("c", t16), top.input("d", t16));
    let (y0, y1, y2) = (
        top.output("y0", t8),
        top.output("y1", t8),
        top.output("y2", t16),
    );
    use_adder(&mut top, "u0", m8, (a, bb, y0));
    use_adder(&mut top, "u1", user, (a, bb, y1));
    use_adder(&mut top, "u2", m16, (c, d, y2));
    top.done();
    let l = lowered(&b.finish(&[3]));
    assert_eq!(module_names(&l), ["adder", "adder_2", "adder_1", "top"]);
    let t = text(&l);
    assert!(t.contains("inst \"adder_1\" \"u1\""), "{t}");
    assert!(t.contains("inst \"adder_2\" \"u2\""), "{t}");
    assert_clean(&l);
}

#[test]
fn shared_callee_built_first() {
    // top instantiates A and B, and B instantiates A.
    let mut b = ExBuilder::new();
    let t = b.bits(8, false, false);
    let mut a = b.module("A");
    let (x, y) = (a.input("x", t), a.output("y", t));
    copy(&mut a, y, x);
    let ma = a.done();
    let mut bm = b.module("B");
    let (x, y) = (bm.input("x", t), bm.output("y", t));
    let (rx, ry) = (bm.refv(x), bm.refv(y));
    bm.inst("a", ma, &[Some(rx), Some(ry)]);
    let mb = bm.done();
    let mut top = b.module("top");
    let (x, p, q) = (top.input("x", t), top.output("p", t), top.output("q", t));
    let (rx, rp) = (top.refv(x), top.refv(p));
    top.inst("a", ma, &[Some(rx), Some(rp)]);
    let (rx, rq) = (top.refv(x), top.refv(q));
    top.inst("b", mb, &[Some(rx), Some(rq)]);
    top.done();
    let l = lowered(&b.finish(&[2]));
    assert_eq!(module_names(&l), ["A", "B", "top"]);
    let r = verify(&l);
    assert!(r.diags.is_empty(), "{:?}", r.diags);
    assert!(!r.diags.iter().any(|d| d.code().as_str() == "WRD0106"));
}

#[test]
fn variant_names_are_stable() {
    let mut b = ExBuilder::new();
    let m8 = adder(&mut b, "adder", 8);
    let m16 = adder(&mut b, "adder", 16);
    let t8 = b.bits(8, false, false);
    let t16 = b.bits(16, false, false);
    let mut top = b.module("top");
    let (a, bb, y0) = (top.input("a", t8), top.input("b", t8), top.output("y0", t8));
    let (c, d, y1) = (
        top.input("c", t16),
        top.input("d", t16),
        top.output("y1", t16),
    );
    use_adder(&mut top, "u0", m8, (a, bb, y0));
    use_adder(&mut top, "u1", m16, (c, d, y1));
    top.done();
    let ex = b.finish(&[2]);
    let (one, two) = (lowered(&ex), lowered(&ex.clone()));
    assert_eq!(with_locs(&one), with_locs(&two));
    assert_eq!(one.diags, two.diags);
    assert_eq!(module_names(&one), ["adder", "adder_1", "top"]);
}

#[test]
fn array_and_struct_ports_are_split() {
    // input logic [7:0] a [2]; input s_t s (fields x: 4 bits, y: 8 bits); input b;
    // output logic [7:0] o [2]; output y = b.
    let mut b = ExBuilder::new();
    let t8 = b.bits(8, false, true);
    let t4 = b.bits(4, false, true);
    let t1 = b.bits(1, false, true);
    let arr = b.array(t8, 0, 1);
    let st = b.struct_type(&[("x", t4), ("y", t8)]);
    let mut m = b.module("t");
    m.input("a", arr);
    m.input("s", st);
    let bb = m.input("b", t1);
    let o = m.output("o", arr);
    let y = m.output("y", t1);
    let _ = o;
    copy(&mut m, y, bb);
    m.done();
    let l = lowered(&b.finish(&[0]));
    assert_eq!(
        text(&l),
        "sc.word 1\nmodule \"t\" {\n  %0 = input \"a[0]\" : i8\n  %1 = input \"a[1]\" : i8\n  \
         %2 = input \"s.x\" : i4\n  %3 = input \"s.y\" : i8\n  %4 = input \"b\" : i1\n  \
         %5 = undef : i8\n  output \"o[0]\" %5\n  %6 = undef : i8\n  output \"o[1]\" %6\n  \
         output \"y\" %4\n}\n"
    );
    // The output array is never driven: one warning that names both elements.
    let w = of(&l.diags, &RTL0203);
    assert_eq!(w.len(), 1, "{:#?}", l.diags);
    assert_eq!(
        w[0].message,
        "bits [7:0], [15:8] of `o` are read and never driven; they read as z, which is a \
         don't care here (IEEE 1800-2023 6.6)"
    );
    assert_clean(&l);
}

#[test]
fn open_ports_warn_once() {
    let mut b = ExBuilder::new();
    let t8 = b.bits(8, false, false);
    let arr = b.array(t8, 0, 1);
    let mut leaf = b.module("leaf");
    leaf.input("a", arr);
    let y = leaf.output("y", t8);
    let z = leaf.konst(t8, "1");
    let ly = leaf.refv(y);
    leaf.assign(ly, z);
    let ml = leaf.done();
    // An open array input: two don't-care arguments and one warning.
    let mut top = b.module("top");
    let o = top.output("o", t8);
    let ro = top.refv(o);
    top.inst("u", ml, &[None, Some(ro)]);
    top.done();
    let ex = b.finish(&[1]);
    let l = lowered(&ex);
    let w = of(&l.diags, &RTL0216);
    assert_eq!(w.len(), 1, "{:#?}", l.diags);
    assert_eq!(
        w[0].message,
        "input port `a` of instance `u` of `leaf` is not connected; it is a don't-care"
    );
    assert!(
        text(&l).contains("inst \"leaf\" \"u\" (%0, %1) : i8"),
        "{}",
        text(&l)
    );
}

#[test]
fn unconnected_input_is_rtl0216() {
    // leaf: inputs a, b; output y = a. top connects only a.
    let mut b = ExBuilder::new();
    let t8 = b.bits(8, false, false);
    let mut leaf = b.module("leaf");
    let (a, bb, y) = (
        leaf.input("a", t8),
        leaf.input("b", t8),
        leaf.output("y", t8),
    );
    let _ = bb;
    copy(&mut leaf, y, a);
    let ml = leaf.done();
    let mut top = b.module("top");
    let (x, o) = (top.input("x", t8), top.output("o", t8));
    let (rx, ro) = (top.refv(x), top.refv(o));
    top.inst("u0", ml, &[Some(rx), None, Some(ro)]);
    top.done();
    let mut ex = b.finish(&[1]);
    ex.modules[1].insts[0].span = at(7, 19);
    let l = lowered(&ex);
    let w = of(&l.diags, &RTL0216);
    assert_eq!(w.len(), 1, "{:#?}", l.diags);
    assert_eq!(w[0].severity(), Severity::Warning);
    assert_eq!(
        w[0].message,
        "input port `b` of instance `u0` of `leaf` is not connected; it is a don't-care"
    );
    assert_eq!(
        w[0].locations,
        vec![Location::Span {
            file: "test.sv".into(),
            start: 7,
            end: 19
        }]
    );
    assert_eq!(w[0].payload["port"], "b");
    assert_eq!(
        text(&l),
        "sc.word 1\nmodule \"leaf\" {\n  %0 = input \"a\" : i8\n  %1 = input \"b\" : i8\n  \
         output \"y\" %0\n}\nmodule \"top\" {\n  %0 = input \"x\" : i8\n  %1 = undef : i8\n  \
         %2 = inst \"leaf\" \"u0\" (%0, %1) : i8\n  output \"o\" %2\n}\n"
    );
    assert_clean(&l);
}

/// An open input port that is a variable reads the default initial value of its type (IEEE
/// 1800-2023 23.3.3.2, Table 6-7 and 7.2.2): each port of `leaf` gets the operand and the codes
/// listed for its type.
#[test]
fn unconnected_variable_input_reads_its_default() {
    let mut b = ExBuilder::new();
    let two = b.bits(2, false, false);
    let four = b.bits(2, false, true);
    let two_array = b.array(two, 0, 1);
    let mixed = b.struct_type_init(&[("f", four, None), ("t", two, None)]);
    let initial = b.struct_type_init(&[("i", two, Some(("2", "0", "0"))), ("t", two, None)]);
    let types = [
        ("net", two),
        ("two", two),
        ("four", four),
        ("array", two_array),
        ("mixed", mixed),
        ("initial", initial),
    ];
    let mut leaf = b.module("leaf");
    for (name, ty) in types {
        leaf.input(name, ty);
    }
    let y = leaf.output("y", two);
    let one = leaf.konst(two, "1");
    let ly = leaf.refv(y);
    leaf.assign(ly, one);
    let ml = leaf.done();
    let mut top = b.module("top");
    let o = top.output("o", two);
    let ro = top.refv(o);
    top.inst("u", ml, &[None, None, None, None, None, None, Some(ro)]);
    top.done();
    let mut ex = b.finish(&[1]);
    let ports = ex.modules[0].ports.clone();
    for port in &ports[1..types.len()] {
        ex.modules[0].vars[port.var as usize].kind = VarKind::Variable;
    }
    let l = lowered(&ex);
    let found: Vec<(&str, &str)> = l
        .diags
        .iter()
        .filter(|d| [RTL0216, RTL0284].iter().any(|c| c == d.code()))
        .map(|d| (d.code().as_str(), d.message.as_str()))
        .collect();
    let text_of = |port: &str, what: &str| {
        format!("input port `{port}` of instance `u` of `leaf` is not connected; {what}")
    };
    let free = "it is a don't-care";
    let default = "it reads the default value of its type";
    let expected = [
        ("RTL0216", text_of("four", free)),
        (
            "RTL0216",
            text_of("mixed", "its four-state bits are a don't-care"),
        ),
        ("RTL0216", text_of("net", free)),
        ("RTL0284", text_of("array", default)),
        ("RTL0284", text_of("initial", default)),
        ("RTL0284", text_of("mixed", default)),
        ("RTL0284", text_of("two", default)),
    ];
    let expected: Vec<(&str, &str)> = expected.iter().map(|(c, m)| (*c, m.as_str())).collect();
    assert_eq!(found, expected);
    // Each leaf of a port is one operand: `mixed` is x and 0, `initial` is 2 and 0.
    let text = text(&l);
    let top = text.split_once("module \"top\" {\n").unwrap().1;
    assert_eq!(
        top,
        "  %0 = undef : i2\n  %1 = const 0x0 : i2\n  %2 = undef : i2\n  %3 = const 0x0 : i4\n  \
         %4 = extract %3, 0 : i2\n  %5 = extract %3, 2 : i2\n  %6 = const 0x0 : i2\n  \
         %7 = undef : i2\n  %8 = concat %6, %7 : i4\n  %9 = extract %8, 0 : i2\n  \
         %10 = extract %8, 2 : i2\n  %11 = const 0x0 : i2\n  %12 = const 0x2 : i2\n  \
         %13 = concat %11, %12 : i4\n  %14 = extract %13, 0 : i2\n  \
         %15 = extract %13, 2 : i2\n  %16 = inst \"leaf\" \"u\" (%0, %1, %2, %4, %5, %9, %10, \
         %14, %15) : i2\n  output \"o\" %16\n}\n"
    );
    assert_clean(&l);
}

#[test]
fn concat_left_side_targets() {
    // assign {a, b[3:0]} = x; with oa = a and ob = b[3:0].
    let mut b = ExBuilder::new();
    let t8 = b.bits(8, false, false);
    let t4 = b.bits(4, false, false);
    let mut m = b.module("t");
    let x = m.input("x", t8);
    let oa = m.output("oa", t4);
    let ob = m.output("ob", t4);
    let a = m.var("a", VarKind::Wire, t4);
    let bv = m.var("b", VarKind::Wire, t8);
    let ra = m.refv(a);
    let pb = part(&mut m, bv, 8, 3, 0);
    let lhs = m.expr(Expr::Concat {
        items: vec![ra, pb],
        ty: t8,
        span: span(),
    });
    let rx = m.refv(x);
    m.assign(lhs, rx);
    copy(&mut m, oa, a);
    let (lob, rb) = (m.refv(ob), part(&mut m, bv, 8, 3, 0));
    m.assign(lob, rb);
    m.done();
    let l = lowered(&b.finish(&[0]));
    assert_eq!(l.diags, Vec::new());
    assert_eq!(
        text(&l),
        "sc.word 1\nmodule \"t\" {\n  %0 = input \"x\" : i8\n  %1 = extract %0, 4 : i4\n  \
         %2 = extract %0, 0 : i4\n  output \"oa\" %1\n  output \"ob\" %2\n}\n"
    );
    assert_eq!(
        run(&l, &[("x", 0xa5)])
            .values()
            .copied()
            .collect::<Vec<_>>(),
        [0xa, 0x5]
    );
}

// ----- library cells -----

use craft_core::geom::Point;
use craft_core::id::{FootprintId, LibCellId, SiteId};
use craft_db::library::{
    ArcKind, ClockGate, DelayKind, FnVar, Footprint, Function, GateEdge, GateTest, Library, Master,
    MasterClass, MasterPin, Nldm, PinDirection, PinUse, Sense, SeqKind, Sequential, Site,
    SiteClass, Symmetry, TimingArc,
};
use craft_db::{LibSet, LoadedLib};

fn pin(name: &str, direction: PinDirection, use_: PinUse) -> MasterPin {
    MasterPin {
        must_join_ports: Vec::new(),
        via_in_pin_only: false,
        name: name.to_owned(),
        direction,
        use_,
        cap_ff: 0.0,
        rise_cap_ff: None,
        fall_cap_ff: None,
        max_transition_ps: None,
        max_cap_ff: None,
        max_fanout: None,
        fanout_load: None,
        function: None,
        three_state: None,
        thresholds: craft_db::library::PinThresholds::default(),
        shapes: Vec::new(),
        pad: None,
        antenna: craft_db::library::PinAntenna::default(),
        internal: Vec::new(),
        supply: None,
        related: craft_db::library::RelatedPins::default(),
        power_down: None,
        low_power: craft_db::library::PinLowPower::default(),
        pulse: craft_db::library::PinPulse::default(),
    }
}

/// A library set with one clock-gating cell `ICG`: the pins `CLK`, `GATE`, `GCLK` and the
/// supply pins, sorted by name, and a cell `TIE` with one output.
fn icg_set() -> LibSet {
    use PinDirection::{Inout, Input, Internal, Output};
    use PinUse::{Clock, Ground, Power, Signal};
    let cells = [
        (
            "ADC2",
            vec![
                pin("A[0]", Input, Signal),
                pin("A[1]", Input, Signal),
                pin("Q", Output, Signal),
            ],
        ),
        (
            "ADCC",
            vec![pin("A", Input, Signal), pin("Q", Output, Signal)],
        ),
        (
            "DRVC",
            vec![pin("A", Input, Signal), pin("Y", Output, Signal)],
        ),
        (
            "ICG",
            vec![
                pin("CLK", Input, Clock),
                pin("GATE", Input, Signal),
                pin("GCLK", Output, Signal),
                pin("IQ", Internal, Signal),
                pin("VGND", Inout, Ground),
                pin("VPWR", Inout, Power),
            ],
        ),
        (
            "LAT",
            vec![
                pin("CLK", Input, Clock),
                pin("D", Input, Signal),
                pin("Q", Output, Signal),
            ],
        ),
        (
            "MEM",
            vec![
                pin("A[0]", Input, Signal),
                pin("A[1]", Input, Signal),
                pin("CLK", Input, Clock),
                pin("Q[0]", Output, Signal),
                pin("Q[1]", Output, Signal),
                pin("REQ", Input, Signal),
            ],
        ),
        (
            "MEMX",
            vec![
                pin("A[0]", Input, Signal),
                pin("A[1]", Input, Signal),
                pin("CLK", Input, Clock),
                pin("Q[0]", Output, Signal),
                pin("Q[1]", Output, Signal),
                pin("REQ", Input, Signal),
                pin("WE", Input, Signal),
            ],
        ),
        (
            "MIX",
            vec![
                pin("A", Input, Signal),
                pin("B", Input, Signal),
                pin("Y", Output, Signal),
            ],
        ),
        (
            "NGT",
            vec![
                pin("CLK", Input, Clock),
                pin("EN", Input, Signal),
                pin("GCLK", Output, Signal),
            ],
        ),
        // A pad cell: a signal input and a bidirectional pad pin, and a driver cell.
        (
            "PADC",
            vec![pin("I", Input, Signal), pin("PAD", Inout, Signal)],
        ),
        (
            "PADI",
            vec![pin("I", Input, Signal), pin("PAD", Input, Signal)],
        ),
        (
            "PADV",
            vec![
                pin("I", Input, Signal),
                pin("PAD[0]", Inout, Signal),
                pin("PAD[1]", Inout, Signal),
            ],
        ),
        (
            "REG2",
            vec![
                pin("D[0]", Input, Signal),
                pin("D[1]", Input, Signal),
                pin("Q", Output, Signal),
            ],
        ),
        ("TIE", vec![pin("HI", Output, Signal)]),
    ];
    let masters: Vec<Master> = cells
        .into_iter()
        .map(|(name, pins)| Master {
            fixed_mask: false,
            mask_shift: Vec::new(),
            name: name.to_owned(),
            class: MasterClass::Core,
            size: Point { x: 460, y: 2720 },
            site: Some(SiteId::new(0)),
            symmetry: Symmetry::default(),
            area_um2: None,
            dont_use: false,
            special: Vec::new(),
            has_liberty: false,
            liberty_footprint: None,
            vt_class: None,
            estimated: false,
            buses: Vec::new(),
            pins,
            obstructions: vec![],
            seq: None,
            arcs: vec![],
            family: None,
            footprint: FootprintId::new(0),
            io: None,
            frame: craft_db::library::MasterFrame::default(),
            leakage_nw: None,
            leakage_states: Vec::new(),
            low_power: craft_db::library::MasterLowPower::default(),
        })
        .collect();
    let mut masters = masters;
    // `MIX`: `A` reaches `Y` through logic, `B` only through a clock-to-output arc.
    let arc = |from, kind| TimingArc {
        from,
        to: 2,
        kind,
        sense: Sense::Non,
        when: None,
        tables: Nldm::default().into(),
        fit: None,
        sdf: None,
    };
    if let Some(mix) = masters.iter_mut().find(|m| m.name == "MIX") {
        mix.arcs = vec![arc(0, ArcKind::Combinational), arc(1, ArcKind::RisingEdge)];
    }
    // `LAT`: a latch that stores `D` (pin 1) when `CLK` (pin 0) is high. `D` reaches `Q` through
    // the storage, `CLK` also through a combinational arc, as in a clock gate.
    if let Some(lat) = masters.iter_mut().find(|m| m.name == "LAT") {
        let pins = |p| Function::TruthTable {
            vars: vec![FnVar::Pin(p)],
            bits: 0b10,
        };
        lat.seq = Some(Sequential {
            kind: SeqKind::Latch,
            clocked_on: Some(pins(0)),
            next_state: Some(pins(1)),
            clear: None,
            preset: None,
            clocked_on_also: None,
            clear_preset_var1: None,
            clear_preset_var2: None,
            clock_gate: None,
            scan: None,
        });
        lat.arcs = vec![
            arc(1, ArcKind::Combinational),
            arc(0, ArcKind::Combinational),
        ];
    }
    // `NGT`: a latch-free clock gate. It has no `ff` or `latch` group, so no storage, and its
    // enable reaches `GCLK` through a combinational arc.
    if let Some(ngt) = masters.iter_mut().find(|m| m.name == "NGT") {
        ngt.seq = Some(Sequential {
            kind: SeqKind::ClockGate,
            clocked_on: None,
            next_state: None,
            clear: None,
            preset: None,
            clocked_on_also: None,
            clear_preset_var1: None,
            clear_preset_var2: None,
            clock_gate: Some(ClockGate {
                latch_based: false,
                edge: GateEdge::Rising,
                test: GateTest::Absent,
                observability: false,
                clock: 0,
                enable: 1,
                out: 2,
                test_pin: None,
                obs_pin: None,
            }),
            scan: None,
        });
        ngt.arcs = vec![
            arc(0, ArcKind::Combinational),
            arc(1, ArcKind::Combinational),
        ];
    }
    let members = (0..masters.len())
        .map(|i| LibCellId::new(u32::try_from(i).unwrap()))
        .collect();
    let library = Library {
        fixed_mask: false,
        mask_shift: Vec::new(),
        rcx_rules: None,
        rc_model: None,
        extra: craft_db::library::LibraryExtra::default(),
        route: craft_db::library::RouteRules::default(),
        name: "cells".to_owned(),
        dbu_per_micron: 1000,
        manufacturing_grid: 5,
        delay: DelayKind::Unit { delay_ps: 1.0 },
        ref_slew: None,
        thresholds: craft_db::library::Thresholds::default(),
        design_rules: craft_db::library::DesignRules::default(),
        wire_loads: craft_db::library::WireLoads::default(),
        nom_voltage_v: None,
        operating_conditions: Vec::new(),
        default_operating_conditions: None,
        source_units: None,
        inputs: vec![],
        layers: vec![],
        sites: vec![Site {
            name: "unit".to_owned(),
            class: SiteClass::Core,
            size: Point { x: 460, y: 2720 },
            symmetry: Symmetry::default(),
        }],
        masters,
        families: vec![],
        footprints: vec![Footprint { members }],
    };
    LibSet::from_libraries(
        "tt",
        vec![LoadedLib {
            path: "cells.sclib".to_owned(),
            digest: [7; 32],
            library: std::sync::Arc::new(library),
        }],
    )
    .unwrap()
}

/// `top` with the inputs `clk` and `en`, the output `gclk`, and one instance of `ICG` named `g`
/// that connects the pins in `pins` order: `CLK`, `GATE` or `GCLK`, or an other name.
fn gate_top(pins: &[&str]) -> Exchange {
    let mut b = ExBuilder::new();
    let t1 = b.bits(1, false, false);
    let mut m = b.module("top");
    let clk = m.input("clk", t1);
    let en = m.input("en", t1);
    let gclk = m.output("gclk", t1);
    let conns: Vec<(&str, Option<u32>)> = pins
        .iter()
        .map(|p| {
            let var = match *p {
                "GATE" => en,
                "GCLK" => gclk,
                _ => clk,
            };
            (*p, Some(m.refv(var)))
        })
        .collect();
    m.inst_library("g", "ICG", &conns);
    m.done();
    b.finish(&[0])
}

fn lower_with(ex: &Exchange, libs: &LibSet) -> Result<Lowered, Vec<Diagnostic>> {
    lower(ex, &OPTS, Some(libs))
}

const ICG_TEXT: &str = "sc.word 1\nlibrary \"ICG\" {\n  %0 = input \"CLK\" : i1\n  \
    %1 = input \"GATE\" : i1\n  %2 = output \"GCLK\" : i1\n}\nmodule \"top\" {\n  \
    %0 = input \"clk\" : i1\n  %1 = input \"en\" : i1\n  %2 = inst \"ICG\" \"g\" (%0, %1) : i1\n  \
    output \"gclk\" %2\n}\n";

#[test]
fn library_instance_lowers_to_a_library_module() {
    let set = icg_set();
    // The cell is a library module with the signal pins of the cell in pin order; the supply
    // pins and the internal pin are no ports.
    for order in [["CLK", "GATE", "GCLK"], ["GCLK", "GATE", "CLK"]] {
        let l = lower_with(&gate_top(&order), &set).unwrap_or_else(|d| panic!("{d:#?}"));
        assert_eq!(text(&l), ICG_TEXT, "{order:?}");
        assert_eq!(l.diags, Vec::new());
        let r = verify(&l);
        assert!(r.diags.is_empty(), "{:?}", r.diags);
        let libs: Vec<bool> = l.ir.modules().iter().map(|m| l.ir.is_library(*m)).collect();
        assert_eq!(libs, [true, false]);
        assert_eq!(l.ir.module_name(l.tops[0]), "top");
    }
}

#[test]
fn two_instances_share_one_library_module() {
    let mut b = ExBuilder::new();
    let t1 = b.bits(1, false, false);
    let mut m = b.module("top");
    let clk = m.input("clk", t1);
    let (o0, o1) = (m.output("o0", t1), m.output("o1", t1));
    for (n, o) in [("g0", o0), ("g1", o1)] {
        let (rc, ro) = (m.refv(clk), m.refv(o));
        m.inst_library(n, "ICG", &[("CLK", Some(rc)), ("GCLK", Some(ro))]);
    }
    m.done();
    let l = lower_with(&b.finish(&[0]), &icg_set()).unwrap();
    assert_eq!(module_names(&l), ["ICG", "top"]);
    // The unconnected `GATE` of each instance warns and is a don't-care.
    let w = of(&l.diags, &RTL0216);
    assert_eq!(w.len(), 2, "{:#?}", l.diags);
    assert_eq!(
        w[0].message,
        "input port `GATE` of instance `g0` of `ICG` is not connected; it is a don't-care"
    );
    assert_eq!(l.ir.modules().len(), 2);
    let t = text(&l);
    assert_eq!(t.matches("inst \"ICG\"").count(), 2, "{t}");
    assert_clean(&l);
}

#[test]
fn undefined_module_that_is_no_cell_is_rtl0226() {
    let ex = gate_top(&["CLK", "GATE", "GCLK"]);
    // No library set is loaded.
    let d = lower(&ex, &OPTS, None).unwrap_err();
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0].code(), RTL0226);
    assert_eq!(d[0].severity(), Severity::Error);
    assert_eq!(
        d[0].message,
        "module `ICG` is instantiated and not defined, and no library set is loaded to take it from"
    );
    // A library set without the cell.
    let mut ex = ex;
    ex.modules[0].insts[0].library_cell = Some("NOPE".to_owned());
    let d = lower_with(&ex, &icg_set()).unwrap_err();
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0].code(), RTL0226);
    assert_eq!(
        d[0].message,
        "module `NOPE` is instantiated and not defined, and it is not a cell of the loaded library set"
    );
}

#[test]
fn library_port_mismatch_is_rtl0227() {
    let set = icg_set();
    let msg = |pins: &[&str]| {
        let d = lower_with(&gate_top(pins), &set).unwrap_err();
        assert_eq!(d.len(), 1, "{d:#?}");
        assert_eq!(d[0].code(), RTL0227, "{d:#?}");
        d[0].message.clone()
    };
    assert_eq!(
        msg(&["CLK", "FOO"]),
        "instance `g` of library cell `ICG` connects `FOO`, which is not a port: \
         the cell has no pin of this name"
    );
    let power = "the pin is not a signal input or output (power, ground, analog, bidirectional or internal)";
    assert_eq!(
        msg(&["CLK", "VPWR"]),
        format!("instance `g` of library cell `ICG` connects `VPWR`, which is not a port: {power}")
    );
    assert_eq!(
        msg(&["IQ"]),
        format!("instance `g` of library cell `ICG` connects `IQ`, which is not a port: {power}")
    );
    assert_eq!(
        msg(&["CLK", "GATE", "CLK"]),
        "instance `g` of library cell `ICG` connects port `CLK` twice"
    );
    // A connection that is not one bit wide is the width rule.
    let mut b = ExBuilder::new();
    let t4 = b.bits(4, false, false);
    let mut m = b.module("top");
    let c = m.input("c", t4);
    let rc = m.refv(c);
    m.inst_library("g", "ICG", &[("CLK", Some(rc))]);
    m.done();
    let d = lower_with(&b.finish(&[0]), &set).unwrap_err();
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0].code(), WIDTH_RULE);
    assert_eq!(
        d[0].message,
        "port `CLK` of instance `g` has 1 bits and its connection has 4"
    );
}

#[test]
fn library_cell_name_is_not_taken_by_a_specialisation() {
    // A library cell named `adder_1` keeps its name; the second `adder` is `adder_2`.
    let mut b = ExBuilder::new();
    let m8 = adder(&mut b, "adder", 8);
    let m16 = adder(&mut b, "adder", 16);
    let t8 = b.bits(8, false, false);
    let t16 = b.bits(16, false, false);
    let t1 = b.bits(1, false, false);
    let mut top = b.module("top");
    let (a, bb, y0) = (top.input("a", t8), top.input("b", t8), top.output("y0", t8));
    let (c, d, y1) = (
        top.input("c", t16),
        top.input("d", t16),
        top.output("y1", t16),
    );
    let h = top.output("h", t1);
    use_adder(&mut top, "u0", m8, (a, bb, y0));
    use_adder(&mut top, "u1", m16, (c, d, y1));
    let rh = top.refv(h);
    top.inst_library("t", "TIE", &[("HI", Some(rh))]);
    top.inst_library("x", "adder_1", &[]);
    top.done();
    let ex = b.finish(&[2]);
    assert_eq!(
        super::super::name::module_names(&ex),
        ["adder", "adder_2", "top"]
    );
}

#[test]
fn instance_array_expanded_per_element() {
    // `leaf u [3] (.a(a), .y(y))`: slang expands the array to three instances `u[0]` to
    // `u[2]`, each connected to its element of the vectors.
    let mut b = ExBuilder::new();
    let t1 = b.bits(1, false, false);
    let t3 = b.bits(3, false, false);
    let mut leaf = b.module("leaf");
    let (a, y) = (leaf.input("a", t1), leaf.output("y", t1));
    let (ly, ra) = (leaf.refv(y), leaf.refv(a));
    let n = leaf.unary(crate::exchange::model::UnaryOp::Not, ra);
    leaf.assign(ly, n);
    let ml = leaf.done();
    let mut top = b.module("top");
    let a = top.input("a", t3);
    let y = top.output("y", t3);
    for i in 0..3 {
        let ca = bit(&mut top, a, 3, i, false);
        let cy = bit(&mut top, y, 3, i, false);
        top.inst(&format!("u[{i}]"), ml, &[Some(ca), Some(cy)]);
    }
    top.done();
    let l = lowered(&b.finish(&[1]));
    assert_eq!(l.diags, Vec::new());
    assert_eq!(
        text(&l),
        "sc.word 1\nmodule \"leaf\" {\n  %0 = input \"a\" : i1\n  %1 = not %0 : i1\n  \
         output \"y\" %1\n}\nmodule \"top\" {\n  %0 = input \"a\" : i3\n  %1 = extract %0, 0 : i1\n  \
         %2 = inst \"leaf\" \"u[0]\" (%1) : i1\n  %3 = extract %0, 1 : i1\n  \
         %4 = inst \"leaf\" \"u[1]\" (%3) : i1\n  %5 = extract %0, 2 : i1\n  \
         %6 = inst \"leaf\" \"u[2]\" (%5) : i1\n  %7 = concat %6, %4, %2 : i3\n  \
         output \"y\" %7\n}\n"
    );
    assert_clean(&l);
}

// ----- errors of the lowering -----

#[test]
fn storage_above_the_word_width_is_rtl0222() {
    let mut b = ExBuilder::new();
    let t8 = b.bits(8, false, false);
    let big = b.array(t8, 0, 1 << 21);
    let mut m = b.module("t");
    m.input("mem", big);
    m.done();
    let d = errors(&b.finish(&[0]));
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0].code(), RTL0222);
    assert_eq!(
        d[0].message,
        "`mem` has 16777224 bits of storage, more than the 16777216 bits of one Word IR value"
    );
}

#[test]
fn widths_must_agree() {
    // An assignment of 4 bits to 8, and a connection of 8 bits to a 4-bit port.
    let mut ex = simple(&[("a", 4)], &[("y", 8)], &[], |m, v| copy(m, v[1], v[0]));
    ex.modules[0].assigns[0].span = at(3, 9);
    let d = errors(&ex);
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0].code(), WIDTH_RULE);
    assert_eq!(
        d[0].message,
        "the assignment gives 4 bits to a target of 8 bits"
    );

    let mut b = ExBuilder::new();
    let t4 = b.bits(4, false, false);
    let t8 = b.bits(8, false, false);
    let mut leaf = b.module("leaf");
    leaf.input("a", t4);
    let ml = leaf.done();
    let mut top = b.module("top");
    let x = top.input("x", t8);
    let rx = top.refv(x);
    top.inst("u", ml, &[Some(rx)]);
    top.done();
    let d = errors(&b.finish(&[1]));
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0].code(), WIDTH_RULE);
    assert_eq!(
        d[0].message,
        "port `a` of instance `u` has 4 bits and its connection has 8"
    );
}

#[test]
fn computed_index_target_is_rtl0229() {
    // assign y[i] = a with a computed i.
    let mut b = ExBuilder::new();
    let t4 = b.bits(4, false, false);
    let t2 = b.bits(2, false, false);
    let t1 = b.bits(1, false, false);
    let mut m = b.module("t");
    let (i, a, y) = (m.input("i", t2), m.input("a", t1), m.output("y", t4));
    let base = m.refv(y);
    let index = m.refv(i);
    let lhs = m.expr(Expr::Index {
        base,
        index,
        left: 3,
        right: 0,
        elem: 1,
        ty: t1,
        span: span(),
    });
    let ra = m.refv(a);
    m.assign(lhs, ra);
    m.done();
    let d = errors(&b.finish(&[0]));
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0].code(), RTL0229);
    assert_eq!(
        d[0].message,
        "the assignment writes `y` at a computed index; the index of a continuous target must be constant"
    );
}

#[test]
fn constant_target_outside_the_variable_drives_nothing() {
    // assign y[5] = a; assign y = b; on a 4-bit y: the first write does nothing (IEEE 1800-2023
    // 7.4.5, 11.5.1), so it is no second driver of `y`.
    let ex = simple(&[("a", 1), ("b", 4)], &[("y", 4)], &[], |m, v| {
        let lhs = bit(m, v[2], 4, 5, false);
        let ra = m.refv(v[0]);
        m.assign(lhs, ra);
        let (ly, rb) = (m.refv(v[2]), m.refv(v[1]));
        m.assign(ly, rb);
    });
    let l = lowered(&ex);
    assert_eq!(l.diags.len(), 1, "{:#?}", l.diags);
    assert_eq!(l.diags[0].code(), RTL0253);
    assert_eq!(
        l.diags[0].message,
        "the assignment writes `y` wholly outside its bits, so it drives nothing (IEEE 1800-2023 7.4.5, 11.5.1)"
    );
    assert_clean(&l);
    for (a, bv) in [(0, 0x5), (1, 0xa), (1, 0x0)] {
        assert_eq!(run(&l, &[("a", a), ("b", bv)])["y"], bv);
    }
}

#[test]
fn constant_target_partly_outside_drives_the_bits_inside() {
    // assign y[5:2] = a; assign y[1:0] = b; on a 4-bit y: bits 3 and 2 get a[1:0], and a[3:2]
    // is dropped (IEEE 1800-2023 11.5.1).
    let ex = simple(&[("a", 4), ("b", 2)], &[("y", 4)], &[], |m, v| {
        let lhs = part(m, v[2], 4, 5, 2);
        let ra = m.refv(v[0]);
        m.assign(lhs, ra);
        let (lo, rb) = (part(m, v[2], 4, 1, 0), m.refv(v[1]));
        m.assign(lo, rb);
    });
    let l = lowered(&ex);
    assert_eq!(l.diags.len(), 1, "{:#?}", l.diags);
    assert_eq!(l.diags[0].code(), RTL0254);
    assert_eq!(
        l.diags[0].message,
        "the assignment writes `y` partly outside its bits; it drives [3:2] of the select only (IEEE 1800-2023 11.5.1)"
    );
    assert_clean(&l);
    for a in 0..16u128 {
        for bv in 0..4u128 {
            let want = ((a & 3) << 2) | bv;
            assert_eq!(run(&l, &[("a", a), ("b", bv)])["y"], want, "a={a} b={bv}");
        }
    }
}

#[test]
fn partly_outside_note_names_the_indices_as_written() {
    // assign y[9:6] = a; on `logic [7:4] y`: the indices inside are [7:6], which are storage
    // bits 3 and 2; the note gives the indices.
    let ex = simple(&[("a", 4)], &[("y", 4)], &[], |m, v| {
        let base = m.refv(v[1]);
        let ty = m.bits(4, false, false);
        let lhs = m.expr(Expr::Range {
            base,
            msb: 9,
            lsb: 6,
            left: 7,
            right: 4,
            elem: 1,
            ty,
            span: span(),
        });
        let ra = m.refv(v[0]);
        m.assign(lhs, ra);
    });
    let l = lowered(&ex);
    let d = of(&l.diags, &RTL0254);
    assert_eq!(d.len(), 1, "{:#?}", l.diags);
    assert_eq!(
        d[0].message,
        "the assignment writes `y` partly outside its bits; it drives [7:6] of the select only (IEEE 1800-2023 11.5.1)"
    );
    assert_eq!(
        d[0].payload,
        serde_json::json!({ "variable": "y", "left": 7, "right": 6 })
    );
    // Bits a[1:0] reach y[7:6], the storage bits 3 and 2.
    assert_eq!(run(&l, &[("a", 0b1110)])["y"] >> 2, 0b10);
}

#[test]
fn output_connection_outside_the_variable_drives_nothing() {
    // u(.o(y[5])) on a 4-bit y, and assign y = b: the connection writes nothing.
    let mut b = ExBuilder::new();
    let (t1, t4) = (b.bits(1, false, false), b.bits(4, false, false));
    let mut c = b.module("c");
    let (ci, co) = (c.input("i", t1), c.output("o", t1));
    let (lo, ri) = (c.refv(co), c.refv(ci));
    c.assign(lo, ri);
    let callee = c.done();
    let mut m = b.module("t");
    let (a, bb, y) = (m.input("a", t1), m.input("b", t4), m.output("y", t4));
    let ra = m.refv(a);
    let target = bit(&mut m, y, 4, 5, false);
    m.inst("u", callee, &[Some(ra), Some(target)]);
    let (ly, rb) = (m.refv(y), m.refv(bb));
    m.assign(ly, rb);
    m.done();
    let l = lowered(&b.finish(&[1]));
    let notes = of(&l.diags, &RTL0253);
    assert_eq!(notes.len(), 1, "{:#?}", l.diags);
    assert_eq!(
        notes[0].message,
        "the connection of port `o` of instance `u` writes `y` wholly outside its bits, so it drives nothing (IEEE 1800-2023 7.4.5, 11.5.1)"
    );
    assert_eq!(run(&l, &[("a", 1), ("b", 0x6)])["y"], 0x6);
}

#[test]
fn initial_value_that_reads_a_variable_is_rtl0230() {
    let mut b = ExBuilder::new();
    let t4 = b.bits(4, false, false);
    let mut m = b.module("t");
    let (a, y) = (m.input("a", t4), m.output("y", t4));
    let v = m.var("v", VarKind::Variable, t4);
    let ra = m.refv(a);
    m.set_init(v, ra);
    copy(&mut m, y, v);
    m.done();
    let d = errors(&b.finish(&[0]));
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0].code(), RTL0230);
    assert_eq!(
        d[0].message,
        "the initial value of `v` reads `a`; an initial value must be constant"
    );
}

#[test]
fn unknown_undriven_read_reaches_a_two_state_conversion() {
    // `bit [3:0] y = 4'(u)` for an undriven `logic [3:0] u`: the value is a don't-care that
    // becomes 0 in the RTL, so the note RTL0225 comes with the warning RTL0203. Three such
    // conversions, in two modules, fold into one note with the count and the first place.
    let mut b = ExBuilder::new();
    let l4 = b.bits(4, false, true);
    let b4 = b.bits(4, false, false);
    let conv = |m: &mut ModBuilder<'_>, u: u32, s: Span| {
        let a = m.expr(Expr::Ref {
            var: u,
            ty: l4,
            span: s,
        });
        m.expr(Expr::Conv {
            kind: ConvKind::Keep,
            a,
            ty: b4,
            span: s,
        })
    };
    let mut m = b.module("t");
    let (y0, y1) = (m.output("y0", b4), m.output("y1", b4));
    let u = m.var("u", VarKind::Variable, l4);
    let c0 = conv(&mut m, u, at(40, 44));
    let ly = m.refv(y0);
    m.assign(ly, c0);
    let c1 = conv(&mut m, u, at(20, 24));
    let ly = m.refv(y1);
    m.assign(ly, c1);
    m.done();
    let mut m = b.module("t2");
    let y = m.output("y", b4);
    let u = m.var("u", VarKind::Variable, l4);
    let c = conv(&mut m, u, at(60, 64));
    let ly = m.refv(y);
    m.assign(ly, c);
    m.done();
    let l = lowered(&b.finish(&[0, 1]));
    let w = of(&l.diags, &RTL0203);
    assert_eq!(w.len(), 2, "{:#?}", l.diags);
    let n = of(&l.diags, &RTL0225);
    assert_eq!(n.len(), 1, "{:#?}", l.diags);
    assert_eq!(n[0].severity(), Severity::Note);
    assert_eq!(
        n[0].message,
        "an unknown value reaches a 2-state conversion and is treated as don't care (3 times)"
    );
    assert_eq!(
        n[0].locations,
        vec![Location::Span {
            file: "test.sv".into(),
            start: 20,
            end: 24
        }]
    );
    assert_eq!(n[0].payload["count"], 3);
}

#[test]
fn driven_four_state_read_is_not_unknown() {
    // The placeholder of a driven variable is an `undef` op until it is resolved, but it is
    // not an unknown value: no note.
    let mut b = ExBuilder::new();
    let l4 = b.bits(4, false, true);
    let b4 = b.bits(4, false, false);
    let mut m = b.module("t");
    let (a, y) = (m.input("a", l4), m.output("y", b4));
    let v = m.var("v", VarKind::Variable, l4);
    copy(&mut m, v, a);
    let rv = m.refv(v);
    let c = m.expr(Expr::Conv {
        kind: ConvKind::Keep,
        a: rv,
        ty: b4,
        span: span(),
    });
    let ly = m.refv(y);
    m.assign(ly, c);
    m.done();
    let l = lowered(&b.finish(&[0]));
    assert_eq!(l.diags, Vec::new());
    assert_eq!(
        text(&l),
        "sc.word 1\nmodule \"t\" {\n  %0 = input \"a\" : i4\n  output \"y\" %0\n}\n"
    );
}

// ----- net declaration assignments, errors and cycles -----

#[test]
fn net_declaration_assignment_is_a_driver() {
    // `wire w = 1'b0; assign w = x;`: two drivers.
    let mut b = ExBuilder::new();
    let t1 = b.bits(1, false, true);
    let mut m = b.module("t");
    let x = m.input("x", t1);
    let y = m.output("y", t1);
    let w = m.var("w", VarKind::Wire, t1);
    let zero = m.konst(t1, "0");
    m.set_init(w, zero);
    copy(&mut m, w, x);
    copy(&mut m, y, w);
    m.done();
    let mut ex = b.finish(&[0]);
    ex.modules[0].vars[2].span = at(3, 12);
    set_assign_span(&mut ex, 0, 0, at(20, 30));
    let d = errors(&ex);
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0].code(), RTL0202);
    assert_eq!(
        d[0].message,
        "bits [0:0] of `w` have more than one driver: the net declaration assignment of `w` at \
         test.sv:3..12 and the continuous assignment at test.sv:20..30"
    );

    // `wire [3:0] w = a;` alone drives `w`, and reading it is no RTL0230 and no RTL0203.
    let mut b = ExBuilder::new();
    let t4 = b.bits(4, false, true);
    let mut m = b.module("t");
    let a = m.input("a", t4);
    let y = m.output("y", t4);
    let w = m.var("w", VarKind::Wire, t4);
    let ra = m.refv(a);
    m.set_init(w, ra);
    copy(&mut m, y, w);
    m.done();
    let l = lowered(&b.finish(&[0]));
    assert_eq!(l.diags, Vec::new());
    assert_eq!(
        text(&l),
        "sc.word 1\nmodule \"t\" {\n  %0 = input \"a\" : i4\n  output \"y\" %0\n}\n"
    );

    // The initial value of a variable (not a net) is a default and not a driver.
    let mut b = ExBuilder::new();
    let t4 = b.bits(4, false, false);
    let mut m = b.module("t");
    let (a, y) = (m.input("a", t4), m.output("y", t4));
    let v = m.var("v", VarKind::Variable, t4);
    let three = m.konst(t4, "3");
    m.set_init(v, three);
    copy(&mut m, v, a);
    copy(&mut m, y, v);
    m.done();
    let l = lowered(&b.finish(&[0]));
    assert_eq!(run(&l, &[("a", 9)])["y"], 9);
}

#[test]
fn undriven_net_reads_as_z() {
    let mut b = ExBuilder::new();
    let t2 = b.bits(2, false, true);
    let mut m = b.module("t");
    let y = m.output("y", t2);
    let w = m.var("w", VarKind::Wire, t2);
    copy(&mut m, y, w);
    m.done();
    let l = lowered(&b.finish(&[0]));
    let w = of(&l.diags, &RTL0203);
    assert_eq!(w.len(), 1, "{:#?}", l.diags);
    assert_eq!(
        w[0].message,
        "bits [1:0] of `w` are read and never driven; they read as z, which is a don't care \
         here (IEEE 1800-2023 6.6)"
    );
    assert_eq!(
        text(&l),
        "sc.word 1\nmodule \"t\" {\n  %0 = undef : i2\n  output \"y\" %0\n}\n"
    );
}

#[test]
fn undriven_ranges_say_what_each_reads_as() {
    // A struct variable with a four-state field and a two-state field, read through its port:
    // the two ranges read differently, and the message says so.
    let mut b = ExBuilder::new();
    let t4 = b.bits(4, false, true);
    let b4 = b.bits(4, false, false);
    let st = b.struct_type(&[("x", t4), ("y", b4)]);
    let mut m = b.module("t");
    m.output("o", st);
    m.done();
    let mut ex = b.finish(&[0]);
    ex.modules[0].vars[0].kind = VarKind::Variable;
    let l = lowered(&ex);
    let w = of(&l.diags, &RTL0203);
    assert_eq!(w.len(), 1, "{:#?}", l.diags);
    assert_eq!(
        w[0].message,
        "bits [3:0], [7:4] of `o` are read and never driven; [3:0] read as don't care, as x \
         is (IEEE 1800-2023 6.8, Table 6-7); [7:4] read as 0 (IEEE 1800-2023 6.8, Table 6-7)"
    );
}

#[test]
fn errors_of_all_modules_are_reported_and_callers_are_skipped() {
    // `bad_pass1` has two drivers on `y[2]`, `bad_pass2` gives 4 bits to an 8-bit target, and
    // `both` has each. `top` instantiates `bad_pass1`, so it is skipped with one note.
    let mut b = ExBuilder::new();
    let t1 = b.bits(1, false, false);
    let t4 = b.bits(4, false, false);
    let t8 = b.bits(8, false, false);
    let mut m = b.module("bad_pass1");
    let (a, c) = (m.input("a", t4), m.input("c", t1));
    let y = m.output("y", t4);
    let (l0, r0) = (part(&mut m, y, 4, 3, 0), m.refv(a));
    m.assign(l0, r0);
    let (l1, r1) = (bit(&mut m, y, 4, 2, false), m.refv(c));
    m.assign(l1, r1);
    let m1 = m.done();
    let mut m = b.module("bad_pass2");
    let (a, y) = (m.input("a", t4), m.output("y", t8));
    copy(&mut m, y, a);
    m.done();
    let mut m = b.module("both");
    let (a, c) = (m.input("a", t4), m.input("c", t1));
    let (y, z) = (m.output("y", t4), m.output("z", t8));
    let (l0, r0) = (part(&mut m, y, 4, 3, 0), m.refv(a));
    m.assign(l0, r0);
    let (l1, r1) = (bit(&mut m, y, 4, 2, false), m.refv(c));
    m.assign(l1, r1);
    copy(&mut m, z, a);
    m.done();
    let mut top = b.module("top");
    let (a, c) = (top.input("a", t4), top.input("c", t1));
    let y = top.output("y", t4);
    let (ra, rc, ry) = (top.refv(a), top.refv(c), top.refv(y));
    top.inst("u", m1, &[Some(ra), Some(rc), Some(ry)]);
    top.done();
    let mut ex = b.finish(&[1, 2, 3]);
    // Every module at its own place, so that the order of the report is the order of the places.
    for (i, md) in ex.modules.iter_mut().enumerate() {
        let base = 100 * (u32::try_from(i).unwrap() + 1);
        md.span = at(base, base + 1);
        for (k, a) in md.assigns.iter_mut().enumerate() {
            let start = base + 10 * (u32::try_from(k).unwrap() + 1);
            a.span = at(start, start + 1);
        }
    }
    let d = errors(&ex);
    let got: Vec<(&str, &str)> = d
        .iter()
        .map(|x| (x.code().as_str(), x.message.as_str()))
        .collect();
    let both = |a: u32, b: u32| {
        format!(
            "bits [2:2] of `y` have more than one driver: the continuous assignment at \
             test.sv:{a}..{} and the continuous assignment at test.sv:{b}..{}",
            a + 1,
            b + 1
        )
    };
    let width = "the assignment gives 4 bits to a target of 8 bits";
    let (first, second) = (both(110, 120), both(310, 320));
    let skip =
        "module `top` is not lowered because module `bad_pass1`, which it instantiates, failed";
    assert_eq!(
        got,
        [
            ("RTL0202", first.as_str()),
            ("RTL0106", width),
            ("RTL0202", second.as_str()),
            ("RTL0106", width),
            ("RTL0231", skip),
        ]
    );
    assert_eq!(d[4].severity(), Severity::Note);
    // The report is the same on every run.
    assert_eq!(errors(&ex), d);
}

#[test]
fn bus_pin_is_rtl0232() {
    let set = icg_set();
    let mut b = ExBuilder::new();
    let t1 = b.bits(1, false, false);
    let mut m = b.module("top");
    let (x, q) = (m.input("x", t1), m.output("q", t1));
    let (rx, rq) = (m.refv(x), m.refv(q));
    m.inst_library("r", "REG2", &[("D", Some(rx)), ("Q", Some(rq))]);
    m.done();
    let d = lower_with(&b.finish(&[0]), &set).unwrap_err();
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0].code(), RTL0232);
    assert_eq!(
        d[0].message,
        "instance `r` of library cell `REG2` connects `D`, which the cell has as the bus of \
         `D[0]`; bus pins are not supported"
    );
    // The bits connect by their names.
    let mut b = ExBuilder::new();
    let t1 = b.bits(1, false, false);
    let mut m = b.module("top");
    let (x, q) = (m.input("x", t1), m.output("q", t1));
    let (r0, r1, rq) = (m.refv(x), m.refv(x), m.refv(q));
    m.inst_library(
        "r",
        "REG2",
        &[("D[0]", Some(r0)), ("D[1]", Some(r1)), ("Q", Some(rq))],
    );
    m.done();
    let l = lower_with(&b.finish(&[0]), &set).unwrap();
    assert!(text(&l).contains("input \"D[0]\" : i1"), "{}", text(&l));
}

/// `y = c` where `c[4:1] = g | (p & c[3:0])` and `c[0] = cin`: a ripple in vector form.
fn ripple(n: u32) -> Exchange {
    ripple_read(n, true)
}

/// A ripple in vector form; `read` says whether the output `y` reads `c`.
fn ripple_read(n: u32, read: bool) -> Exchange {
    let mut b = ExBuilder::new();
    let tn = b.bits(n, false, false);
    let tc = b.bits(n + 1, false, false);
    let t1 = b.bits(1, false, false);
    let mut m = b.module("t");
    let (g, p, cin) = (m.input("g", tn), m.input("p", tn), m.input("cin", t1));
    let y = m.output("y", tc);
    let c = m.var("c", VarKind::Wire, tc);
    let (hi, rg) = (part(&mut m, c, n + 1, n, 1), m.refv(g));
    let (rp, low) = (m.refv(p), part(&mut m, c, n + 1, n - 1, 0));
    let and = m.binary(BinOp::And, rp, low);
    let or = m.binary(BinOp::Or, rg, and);
    m.assign(hi, or);
    let (lc, rcin) = (bit(&mut m, c, n + 1, 0, false), m.refv(cin));
    m.assign(lc, rcin);
    if read {
        copy(&mut m, y, c);
    }
    m.done();
    b.finish(&[0])
}

#[test]
fn vector_form_of_a_ripple_has_no_false_cycle() {
    // The word-level `or` reads bits of `c` that it writes; bit by bit nothing depends on
    // itself, so the lowering rewrites it per bit and the verifier finds no cycle.
    let n = 4;
    let l = lowered(&ripple(n));
    assert_eq!(l.diags, Vec::new());
    assert_clean(&l);
    // Exhaustive: c[0] = cin and c[i+1] = g[i] | (p[i] & c[i]).
    for g in 0..16u128 {
        for p in 0..16u128 {
            for cin in 0..2u128 {
                let mut c = cin;
                for i in 0..n {
                    let bit = ((g >> i) & 1) | (((p >> i) & 1) & ((c >> i) & 1));
                    c |= bit << (i + 1);
                }
                let got = run(&l, &[("g", g), ("p", p), ("cin", cin)])["y"];
                assert_eq!(got, c, "g={g:#x} p={p:#x} cin={cin}");
            }
        }
    }
    // The ops of the cycle were replaced: the module has no 4-bit `or` left.
    let wide =
        l.ir.ops_of(l.tops[0])
            .into_iter()
            .filter(|o| {
                l.ir.op_kind(*o) == OpKind::Or
                    && l.ir
                        .value_width(craft_word::ValueId::new(l.ir.op_results(*o).start))
                        > 1
            })
            .count();
    assert_eq!(wide, 0);
}

#[test]
fn shifted_vector_assignment_has_no_false_cycle() {
    // assign c[7:1] = c[6:0]; assign c[0] = cin: every bit of c is cin.
    let ex = simple(&[("cin", 1)], &[("y", 8)], &[("c", 8)], |m, v| {
        let (cin, y, c) = (v[0], v[1], v[2]);
        let (hi, lo) = (part(m, c, 8, 7, 1), part(m, c, 8, 6, 0));
        m.assign(hi, lo);
        let (l0, r0) = (bit(m, c, 8, 0, false), m.refv(cin));
        m.assign(l0, r0);
        copy(m, y, c);
    });
    let l = lowered(&ex);
    assert_clean(&l);
    assert_eq!(run(&l, &[("cin", 1)])["y"], 0xff);
    assert_eq!(run(&l, &[("cin", 0)])["y"], 0);
}

#[test]
fn a_loop_between_bits_is_still_a_cycle() {
    // a[0] = a[1] ^ x[0]; a[1] = a[0] ^ x[1]: each bit depends on the other, so the
    // rewriting does not remove it and the verifier reports it.
    let ex = simple(&[("x", 2)], &[("y", 2)], &[("a", 2)], |m, v| {
        let (x, y, a) = (v[0], v[1], v[2]);
        let base = m.refv(a);
        let (i1, i0) = (bit(m, a, 2, 1, false), bit(m, a, 2, 0, false));
        let t2 = m.bits(2, false, false);
        let swapped = m.expr(Expr::Concat {
            items: vec![i0, i1],
            ty: t2,
            span: span(),
        });
        let _ = base;
        let rx = m.refv(x);
        let xor = m.binary(BinOp::Xor, swapped, rx);
        let la = m.refv(a);
        m.assign(la, xor);
        copy(m, y, a);
    });
    let l = lowered(&ex);
    let r = verify(&l);
    let cycles = r
        .diags
        .iter()
        .filter(|d| d.code().as_str() == "WRD0104")
        .count();
    assert_eq!(cycles, 1, "{:?}", r.diags);
}

#[test]
fn library_paths_come_from_the_combinational_arcs() {
    // `Y` of `MIX` depends on `A` through a combinational arc and on `B` through a
    // clock-to-output arc only, so a loop from `Y` to `A` is a cycle and one to `B` is not.
    let set = icg_set();
    let build = |feed: &str| {
        let mut b = ExBuilder::new();
        let t1 = b.bits(1, false, false);
        let mut m = b.module("top");
        let x = m.input("x", t1);
        let q = m.output("q", t1);
        let w = m.var("w", VarKind::Wire, t1);
        let (rx, rw, rw2) = (m.refv(x), m.refv(w), m.refv(w));
        let (a, bb) = if feed == "A" { (rw, rx) } else { (rx, rw) };
        m.inst_library(
            "u",
            "MIX",
            &[("A", Some(a)), ("B", Some(bb)), ("Y", Some(rw2))],
        );
        copy(&mut m, q, w);
        m.done();
        lower_with(&b.finish(&[0]), &set).unwrap()
    };
    let through_a = build("A");
    assert!(
        text(&through_a).contains("%2 = output \"Y\" %0 : i1"),
        "{}",
        text(&through_a)
    );
    let codes = |l: &Lowered| -> Vec<String> {
        verify(l)
            .diags
            .iter()
            .map(|d| d.code().as_str().to_owned())
            .collect()
    };
    assert_eq!(codes(&through_a), ["WRD0104"]);
    assert_eq!(codes(&build("B")), Vec::<String>::new());
}

#[test]
fn the_arcs_of_a_cell_follow_its_pins_in_any_order_of_the_ports() {
    // `A` reaches `Y` of `MIX` through logic, `B` does not.
    let set = icg_set();
    let at = Location::Span {
        file: "t.sv".to_owned(),
        start: 0,
        end: 0,
    };
    let of = Standing {
        module: "mix",
        cell: "MIX",
        at: &at,
    };
    let port = |name: &str, dir| CellPort {
        name: name.to_owned(),
        dir,
        width: 1,
    };
    let y = || port("Y", Dir::Out);
    for (ports, inputs, a) in [
        (vec![port("B", Dir::In), y(), port("A", Dir::In)], "BA", 1),
        (vec![y(), port("A", Dir::In), port("B", Dir::In)], "AB", 0),
    ] {
        let mut ir = craft_word::WordIr::new();
        Cells::new(Some(&set))
            .black_box(&mut ir, of, ports)
            .unwrap();
        let (first, second) = inputs.split_at(1);
        assert_eq!(
            craft_word::print(&ir, &Design::new()),
            format!(
                "sc.word 1\nlibrary \"MIX\" {{\n  %0 = input \"{first}\" : i1\n  \
                 %1 = input \"{second}\" : i1\n  %2 = output \"Y\" %{a} : i1\n}}\n"
            )
        );
    }
}

#[test]
fn storage_cell_keeps_its_other_combinational_arcs() {
    // `LAT` stores `D` when `CLK` is high. `D` reaches `Q` through the storage only, so the arc
    // is dropped; `CLK` reaches `Q` through a combinational arc too, as in a clock gate that
    // is written with a latch group, and that path stays.
    let set = icg_set();
    let build = |feed: &str| {
        let mut b = ExBuilder::new();
        let t1 = b.bits(1, false, false);
        let mut m = b.module("top");
        let x = m.input("x", t1);
        let q = m.output("q", t1);
        let w = m.var("w", VarKind::Wire, t1);
        let (rx, rw, rw2) = (m.refv(x), m.refv(w), m.refv(w));
        let (clk, d) = if feed == "CLK" { (rw, rx) } else { (rx, rw) };
        m.inst_library(
            "u",
            "LAT",
            &[("CLK", Some(clk)), ("D", Some(d)), ("Q", Some(rw2))],
        );
        copy(&mut m, q, w);
        m.done();
        lower_with(&b.finish(&[0]), &set).unwrap()
    };
    let through_clk = build("CLK");
    assert!(
        text(&through_clk).contains("%2 = output \"Q\" %0 : i1"),
        "{}",
        text(&through_clk)
    );
    let codes = |l: &Lowered| -> Vec<String> {
        verify(l)
            .diags
            .iter()
            .map(|d| d.code().as_str().to_owned())
            .collect()
    };
    assert_eq!(codes(&through_clk), ["WRD0104"]);
    assert_eq!(codes(&build("D")), Vec::<String>::new());
}

#[test]
fn latch_free_clock_gate_keeps_the_enable_arc() {
    // `NGT` has no storage group, so nothing cuts `EN -> GCLK`. Feeding `GCLK` back into `EN`
    // is a combinational loop; feeding it back into nothing is not.
    let set = icg_set();
    let build = |feed_enable: bool| {
        let mut b = ExBuilder::new();
        let t1 = b.bits(1, false, false);
        let mut m = b.module("top");
        let x = m.input("x", t1);
        let y = m.input("y", t1);
        let q = m.output("q", t1);
        let w = m.var("w", VarKind::Wire, t1);
        let (rx, ry, rw, rw2) = (m.refv(x), m.refv(y), m.refv(w), m.refv(w));
        let en = if feed_enable { rw } else { ry };
        m.inst_library(
            "u",
            "NGT",
            &[("CLK", Some(rx)), ("EN", Some(en)), ("GCLK", Some(rw2))],
        );
        copy(&mut m, q, w);
        m.done();
        lower_with(&b.finish(&[0]), &set).unwrap()
    };
    let codes = |l: &Lowered| -> Vec<String> {
        verify(l)
            .diags
            .iter()
            .map(|d| d.code().as_str().to_owned())
            .collect()
    };
    assert_eq!(codes(&build(true)), ["WRD0104"]);
    assert_eq!(codes(&build(false)), Vec::<String>::new());
}

#[test]
fn unused_vector_ripple_is_dead_and_gives_no_cycle() {
    // Nothing reads `c`, so the cycle of its ops is dead code: it is removed, and the verifier
    // finds nothing.
    let l = lowered(&ripple_read(8, false));
    assert_clean(&l);
    let kinds: Vec<OpKind> =
        l.ir.ops_of(l.tops[0])
            .into_iter()
            .map(|o| l.ir.op_kind(o))
            .collect();
    assert!(!kinds.contains(&OpKind::Or), "{kinds:?}");
    assert!(!kinds.contains(&OpKind::And), "{kinds:?}");
    // The same ripple with its output read still lowers and splits.
    assert_clean(&lowered(&ripple_read(8, true)));
}

#[test]
fn cycle_above_the_limit_is_kept_with_a_note() {
    // 2^21 bits in the set are above the limit of 2^20 one-bit ops: the set stays, the verifier
    // reports the cycle, and the note says why it was not split.
    let l = lowered(&ripple(1 << 21));
    let note = of(&l.diags, &RTL0233);
    assert_eq!(note.len(), 1, "{:#?}", l.diags);
    assert_eq!(note[0].severity(), Severity::Note);
    assert!(
        note[0].message.contains(
            "is not split bit by bit because it is above the limit of 1048576 result bits"
        ),
        "{}",
        note[0].message
    );
    let codes: Vec<String> = verify(&l)
        .diags
        .iter()
        .map(|d| d.code().as_str().to_owned())
        .collect();
    assert_eq!(codes, ["WRD0104"]);
}

/// The variables of a chain: `v` has 5 bits, `x` 4, `sel` 1.
struct Chain {
    v: u32,
    x: u32,
    sel: u32,
}

/// `v[0] = cin; v[4:1] = f(v, x, sel); y = v`.
fn chain(f: impl FnOnce(&mut ModBuilder<'_>, Chain) -> u32) -> Exchange {
    simple(
        &[("x", 4), ("sel", 1), ("cin", 1)],
        &[("y", 5)],
        &[("v", 5)],
        |m, vars| {
            let (x, sel, cin, y, v) = (vars[0], vars[1], vars[2], vars[3], vars[4]);
            let rhs = f(m, Chain { v, x, sel });
            let lhs = part(m, v, 5, 4, 1);
            m.assign(lhs, rhs);
            let (l0, r0) = (bit(m, v, 5, 0, false), m.refv(cin));
            m.assign(l0, r0);
            copy(m, y, v);
        },
    )
}

/// Checks `chain` exhaustively against `step`, which gives bits 1 to 4 from the bits below.
fn check_chain(name: &str, ex: &Exchange, step: impl Fn(&[u128; 5], u128, u128) -> [u128; 4]) {
    let l = lowered(ex);
    assert_eq!(l.diags, Vec::new(), "{name}");
    assert_clean(&l);
    for x in 0..16u128 {
        for sel in 0..2u128 {
            for cin in 0..2u128 {
                let mut bits = [cin, 0, 0, 0, 0];
                let next = step(&bits, x, sel);
                bits[1..].copy_from_slice(&next);
                let want: u128 = bits.iter().enumerate().map(|(i, b)| b << i).sum();
                let got = run(&l, &[("x", x), ("sel", sel), ("cin", cin)])["y"];
                assert_eq!(got, want, "{name}: x={x:#x} sel={sel} cin={cin}");
            }
        }
    }
}

/// The bits of `step` where bit `i + 1` is computed in order, each from the bits below.
fn ripple_bits(
    f: impl Fn(&[u128; 5], usize, u128, u128) -> u128,
) -> impl Fn(&[u128; 5], u128, u128) -> [u128; 4] {
    move |start, x, sel| {
        let mut bits = *start;
        for i in 1..5 {
            bits[i] = f(&bits, i, x, sel);
        }
        [bits[1], bits[2], bits[3], bits[4]]
    }
}

#[test]
fn split_sets_keep_their_values() {
    let low = |m: &mut ModBuilder<'_>, c: &Chain| part(m, c.v, 5, 3, 0);
    // mux: bit i+1 is x[i] when sel, else bit i.
    let ex = chain(|m, c| {
        let (sel, x, v) = (m.refv(c.sel), m.refv(c.x), low(m, &c));
        m.cond(sel, x, v)
    });
    check_chain(
        "mux",
        &ex,
        ripple_bits(|b, i, x, sel| {
            if sel == 1 {
                (x >> (i - 1)) & 1
            } else {
                b[i - 1]
            }
        }),
    );
    // not
    let ex = chain(|m, c| {
        let v = low(m, &c);
        m.unary(UnaryOp::Not, v)
    });
    check_chain("not", &ex, ripple_bits(|b, i, _, _| b[i - 1] ^ 1));
    // xor
    let ex = chain(|m, c| {
        let (v, x) = (low(m, &c), m.refv(c.x));
        m.binary(BinOp::Xor, v, x)
    });
    check_chain(
        "xor",
        &ex,
        ripple_bits(|b, i, x, _| b[i - 1] ^ ((x >> (i - 1)) & 1)),
    );
    // replicate: {v[1:0], v[1:0]} has the bits v0, v1, v0, v1.
    let ex = chain(|m, c| {
        let a = part(m, c.v, 5, 1, 0);
        let t4 = m.bits(4, false, false);
        m.expr(Expr::Repl {
            count: 2,
            a,
            ty: t4,
            span: span(),
        })
    });
    check_chain(
        "replicate",
        &ex,
        ripple_bits(|b, i, _, _| [b[0], b[1], b[0], b[1]][i - 1]),
    );
    // zext: v[2:0] extended to 4 bits has the bits v0, v1, v2, 0.
    let ex = chain(|m, c| {
        let a = part(m, c.v, 5, 2, 0);
        let t4 = m.bits(4, false, false);
        m.expr(Expr::Conv {
            kind: ConvKind::Resize,
            a,
            ty: t4,
            span: span(),
        })
    });
    check_chain(
        "zext",
        &ex,
        ripple_bits(|b, i, _, _| [b[0], b[1], b[2], 0][i - 1]),
    );
    // sext: the same with a signed operand has the bits v0, v1, v2, v2.
    let ex = chain(|m, c| {
        let (base, t3, t4) = (m.refv(c.v), m.bits(3, true, false), m.bits(4, false, false));
        let a = m.expr(Expr::Range {
            base,
            msb: 2,
            lsb: 0,
            left: 4,
            right: 0,
            elem: 1,
            ty: t3,
            span: span(),
        });
        m.expr(Expr::Conv {
            kind: ConvKind::Resize,
            a,
            ty: t4,
            span: span(),
        })
    });
    check_chain(
        "sext",
        &ex,
        ripple_bits(|b, i, _, _| [b[0], b[1], b[2], b[2]][i - 1]),
    );
}

#[test]
fn shifts_by_a_constant_split_like_selects() {
    // v = ((v << 1) | cin) ^ x, and v = (v >> 1) ^ x: each bit depends on the neighbour.
    let build = |shift: BinOp| {
        simple(
            &[("x", 5), ("cin", 1)],
            &[("y", 5)],
            &[("v", 5)],
            |m, vars| {
                let (x, cin, y, v) = (vars[0], vars[1], vars[2], vars[3]);
                let t5 = m.bits(5, false, false);
                let (rv, rx) = (m.refv(v), m.refv(x));
                let one = m.konst(t5, "1");
                let shifted = m.binary(shift, rv, one);
                let rhs = if shift == BinOp::Shl {
                    let rc = m.refv(cin);
                    let wide = m.expr(Expr::Conv {
                        kind: ConvKind::Resize,
                        a: rc,
                        ty: t5,
                        span: span(),
                    });
                    let or = m.binary(BinOp::Or, shifted, wide);
                    m.binary(BinOp::Xor, or, rx)
                } else {
                    m.binary(BinOp::Xor, shifted, rx)
                };
                let lv = m.refv(v);
                m.assign(lv, rhs);
                copy(m, y, v);
            },
        )
    };
    for shift in [BinOp::Shl, BinOp::Shr] {
        let l = lowered(&build(shift));
        assert_clean(&l);
        for x in 0..32u128 {
            for cin in 0..2u128 {
                let mut bits = [0u128; 5];
                if shift == BinOp::Shl {
                    for i in 0..5 {
                        let below = if i == 0 { cin } else { bits[i - 1] };
                        bits[i] = below ^ ((x >> i) & 1);
                    }
                } else {
                    for i in (0..5).rev() {
                        let above = if i == 4 { 0 } else { bits[i + 1] };
                        bits[i] = above ^ ((x >> i) & 1);
                    }
                }
                let want: u128 = bits.iter().enumerate().map(|(i, b)| b << i).sum();
                let got = run(&l, &[("x", x), ("cin", cin)])["y"];
                assert_eq!(got, want, "{shift:?}: x={x:#x} cin={cin}");
            }
        }
    }
}

#[test]
fn arithmetic_shift_by_a_constant_splits_exhaustively() {
    // v[4] = cin; v[3:0] = ((v >>> 2) ^ x)[3:0] with a signed v: bit i takes bit i + 2, and the
    // bits above the top take the sign bit v[4]. The word-level `shrs` reads the bits that it
    // writes, so the cycle is split by bit, with no `shrs` left.
    let mut b = ExBuilder::new();
    let (t1, t4) = (b.bits(1, false, false), b.bits(4, false, false));
    let (t5, t5s) = (b.bits(5, false, false), b.bits(5, true, false));
    let mut m = b.module("t");
    let (x, cin) = (m.input("x", t5), m.input("cin", t1));
    let y = m.output("y", t5);
    let v = m.var("v", VarKind::Wire, t5s);
    let (l4, rc) = (bit(&mut m, v, 5, 4, false), m.refv(cin));
    m.assign(l4, rc);
    let (rv, one) = (m.refv(v), m.konst(t5, "2"));
    let shifted = m.expr(Expr::Binary {
        op: BinOp::Ashr,
        a: rv,
        b: one,
        ty: t5s,
        span: span(),
    });
    let rx = m.refv(x);
    let xored = m.binary(BinOp::Xor, shifted, rx);
    let low = m.expr(Expr::Conv {
        kind: ConvKind::Resize,
        a: xored,
        ty: t4,
        span: span(),
    });
    let lhs = part(&mut m, v, 5, 3, 0);
    m.assign(lhs, low);
    copy(&mut m, y, v);
    m.done();
    let ex = b.finish(&[0]);
    let l = lowered(&ex);
    assert_eq!(l.diags, Vec::new());
    assert_clean(&l);
    let kinds: Vec<OpKind> =
        l.ir.ops_of(l.tops[0])
            .into_iter()
            .map(|o| l.ir.op_kind(o))
            .collect();
    assert!(!kinds.contains(&OpKind::ShrS), "{kinds:?}");
    for x in 0..32u128 {
        for cin in 0..2u128 {
            let mut bits = [0u128; 5];
            bits[4] = cin;
            for i in (0..4).rev() {
                let src = if i + 2 <= 4 { bits[i + 2] } else { bits[4] };
                bits[i] = src ^ ((x >> i) & 1);
            }
            let want: u128 = bits.iter().enumerate().map(|(i, b)| b << i).sum();
            assert_eq!(
                run(&l, &[("x", x), ("cin", cin)])["y"],
                want,
                "x={x:#x} cin={cin}"
            );
        }
    }
}

/// A parent that feeds field `hi` of the output of an instance back into field `hi` of its
/// input, as a struct port does. The callee's field `hi` is the other field (`x[0]`), or
/// with `real` the xor of both, which reads `x[1]` and so closes a loop of bits.
fn field_ring(real: bool) -> Lowered {
    let mut b = ExBuilder::new();
    let t1 = b.bits(1, false, false);
    let t2 = b.bits(2, false, false);
    let mut c = b.module("callee");
    let x = c.input("x", t2);
    let y = c.output("y", t2);
    let lo = bit(&mut c, x, 2, 0, false);
    let hi = if real {
        let h = bit(&mut c, x, 2, 1, false);
        c.binary(BinOp::Xor, lo, h)
    } else {
        lo
    };
    let zero = c.konst(t1, "0");
    let cat = c.expr(Expr::Concat {
        items: vec![hi, zero],
        ty: t2,
        span: span(),
    });
    let ly = c.refv(y);
    c.assign(ly, cat);
    let callee = c.done();
    let mut top = b.module("top");
    let a = top.input("a", t1);
    let o = top.output("o", t2);
    let p = top.var("p", VarKind::Wire, t2);
    let q = top.var("q", VarKind::Wire, t2);
    let (rp, rq) = (top.refv(p), top.refv(q));
    top.inst("u", callee, &[Some(rp), Some(rq)]);
    let q1 = bit(&mut top, q, 2, 1, false);
    let ra = top.refv(a);
    let joined = top.expr(Expr::Concat {
        items: vec![q1, ra],
        ty: t2,
        span: span(),
    });
    let lp = top.refv(p);
    top.assign(lp, joined);
    copy(&mut top, o, q);
    top.done();
    lowered(&b.finish(&[1]))
}

fn cycle_diags(l: &Lowered) -> Vec<String> {
    verify(l)
        .diags
        .iter()
        .filter(|d| d.code().as_str() == "WRD0104")
        .map(|d| d.message.clone())
        .collect()
}

/// `y = mem[i]` with `mem[0] = {y[6:0], din}` and `mem[k] = src[k]` for the other rows of 16:
/// a cycle by width through the read of an array, which no bit of `y` closes.
fn array_read_in_a_width_cycle() -> Exchange {
    let mut b = ExBuilder::new();
    let t8 = b.bits(8, false, false);
    let t1 = b.bits(1, false, false);
    let ti = b.bits(4, false, false);
    let at = b.array(t8, 0, 15);
    let mut m = b.module("t");
    let src = m.input("src", at);
    let din = m.input("din", t1);
    let i = m.input("i", ti);
    let y = m.output("y", t8);
    let mem = m.var("mem", VarKind::Variable, at);
    let row = |m: &mut ModBuilder<'_>, arr: u32, k: u32| {
        let base = m.refv(arr);
        let t32 = m.bits(32, true, false);
        let index = m.konst(t32, &format!("{k:x}"));
        m.expr(Expr::Index {
            base,
            index,
            left: 0,
            right: 15,
            elem: 8,
            ty: t8,
            span: span(),
        })
    };
    for k in 1..16 {
        let (l, r) = (row(&mut m, mem, k), row(&mut m, src, k));
        m.assign(l, r);
    }
    let low = part(&mut m, y, 8, 6, 0);
    let d = m.refv(din);
    let cat = m.expr(Expr::Concat {
        items: vec![low, d],
        ty: t8,
        span: span(),
    });
    let l0 = row(&mut m, mem, 0);
    m.assign(l0, cat);
    let (base, ri) = (m.refv(mem), m.refv(i));
    let read = m.expr(Expr::Index {
        base,
        index: ri,
        left: 0,
        right: 15,
        elem: 8,
        ty: t8,
        span: span(),
    });
    let ly = m.refv(y);
    m.assign(ly, read);
    m.done();
    b.finish(&[0])
}

#[test]
fn an_array_read_in_a_width_cycle_is_split() {
    // `lower::split` cuts `array_get` and `bitcast` bit by bit: bit `j` of the read is the
    // read of the array of the bits `j` of the rows. Without it the cycle is `WRD0104`.
    let ex = array_read_in_a_width_cycle();
    let l = lower(&ex, &OPTS, None).unwrap_or_else(|d| panic!("{d:#?}"));
    assert_eq!(cycle_diags(&l), Vec::<String>::new(), "{}", text(&l));
    assert!(built(&l).count(OpKind::ArrayGet) >= 8, "{}", text(&l));
    let src: Vec<(String, u128)> = (0..16)
        .map(|k: u32| (format!("src[{k}]"), 0x10 + u128::from(k)))
        .collect();
    for i in 0..16u128 {
        for din in 0..2u128 {
            let mut ins = src.clone();
            ins.push(("din".to_owned(), din));
            ins.push(("i".to_owned(), i));
            let ins: Vec<(&str, u128)> = ins.iter().map(|(n, v)| (n.as_str(), *v)).collect();
            // Row 0 reads its own output shifted: bit 0 is `din`, bit `b` is bit `b - 1` of `y`
            // (a bit loop of none, so every bit settles in 8 steps).
            let want = if i == 0 { 0xff * din } else { 0x10 + i };
            assert_eq!(run(&l, &ins)["y"], want, "i {i} din {din}");
        }
    }
}

#[test]
fn fields_of_a_port_through_an_instance_are_no_loop() {
    let l = field_ring(false);
    assert_eq!(cycle_diags(&l), Vec::<String>::new(), "{}", text(&l));
}

#[test]
fn a_field_that_reads_itself_through_an_instance_is_a_loop() {
    let l = field_ring(true);
    let d = cycle_diags(&l);
    assert_eq!(d.len(), 1, "{}", text(&l));
    assert!(d[0].starts_with("combinational cycle in top: "), "{d:?}");
}

#[test]
fn a_variable_start_shiftx_in_a_width_cycle_stays_wrd0104() {
    // A `shiftx` whose start operand is not a literal constant stays opaque in `lower::split`
    // (a variable-start shift or an expression such as `add(zext(const), 1)` left by
    // `Drivers::resolve`), so a word cycle through it stays `WRD0104`.
    let make = |wire_off: bool| -> Lowered {
        let mut b = ExBuilder::new();
        let t1 = b.bits(1, false, false);
        let t2 = b.bits(2, false, false);
        let t4 = b.bits(4, false, false);
        let mut m = b.module("top");
        let din = m.input("din", t1);
        let x0 = m.input("x0", t1);
        let x1 = m.input("x1", t1);
        let s = m.input("s", t1);
        let y = m.output("y", t2);
        let v = m.var("v", VarKind::Wire, t4);
        let off = m.var("off", VarKind::Wire, t1);
        if wire_off {
            let loff = m.refv(off);
            let k1 = m.konst(t1, "1");
            m.assign(loff, k1);
        }
        let y0 = bit(&mut m, y, 2, 0, false);
        let rx0 = m.refv(x0);
        let rx1 = m.refv(x1);
        let rdin = m.refv(din);
        let cat = m.expr(Expr::Concat {
            items: vec![y0, rx0, rx1, rdin],
            ty: t4,
            span: span(),
        });
        let lv = m.refv(v);
        m.assign(lv, cat);
        let rv = m.refv(v);
        let start = if wire_off { m.refv(off) } else { m.refv(s) };
        let read = m.expr(Expr::Part {
            base: rv,
            start,
            width: 2,
            dir: crate::exchange::model::PartDir::Up,
            left: 3,
            right: 0,
            elem: 1,
            ty: t2,
            span: span(),
        });
        let ly = m.refv(y);
        m.assign(ly, read);
        m.done();
        lowered(&b.finish(&[0]))
    };
    let d1 = cycle_diags(&make(true));
    assert_eq!(d1.len(), 1);
    assert!(d1[0].starts_with("combinational cycle in top: "), "{d1:?}");
    let d2 = cycle_diags(&make(false));
    assert_eq!(d2.len(), 1);
    assert!(d2[0].starts_with("combinational cycle in top: "), "{d2:?}");
}

#[test]
fn an_array_inject_in_a_width_cycle_splits_and_real_loops_stay_wrd0104() {
    // `arr[0] = {bv, in0}; arr[1] = 2'b00; arr[s] = {arr[0][0], 1'b1};` with `bv = arr[1][0]` is
    // acyclic by bit; `arr[s] = {bv, 1'b1}` with `bv = arr[1][1]` is a real bit cycle (`WRD0104`).
    let make = |real_loop: bool| -> Lowered {
        let mut b = ExBuilder::new();
        let t1 = b.bits(1, false, false);
        let t2 = b.bits(2, false, false);
        let at = b.array(t2, 1, 0);
        let mut m = b.module("top");
        let s = m.input("s", t1);
        let in0 = m.input("in0", t1);
        let y = m.output("y", t2);
        let arr = m.var("arr", VarKind::Variable, at);
        let bv = m.var("bv", VarKind::Wire, t1);
        let t32 = m.bits(32, true, false);
        let elem = |m: &mut ModBuilder<'_>, idx: u32| {
            let base = m.refv(arr);
            m.expr(Expr::Index {
                base,
                index: idx,
                left: 1,
                right: 0,
                elem: 2,
                ty: t2,
                span: span(),
            })
        };
        let rbv = m.refv(bv);
        let rin0 = m.refv(in0);
        let r0 = m.expr(Expr::Concat {
            items: vec![rbv, rin0],
            ty: t2,
            span: span(),
        });
        let k0_a = m.konst(t32, "0");
        let lhs0 = elem(&mut m, k0_a);
        let w0 = m.stmt_assign(lhs0, r0, false);
        let k1_a = m.konst(t32, "1");
        let lhs1 = elem(&mut m, k1_a);
        let z2 = m.konst(t2, "0");
        let w1 = m.stmt_assign(lhs1, z2, false);
        let k0_b = m.konst(t32, "0");
        let arr0 = elem(&mut m, k0_b);
        let k0_c = m.konst(t32, "0");
        let arr0_0 = m.expr(Expr::Index {
            base: arr0,
            index: k0_c,
            left: 1,
            right: 0,
            elem: 1,
            ty: t1,
            span: span(),
        });
        let hi_val = if real_loop { m.refv(bv) } else { arr0_0 };
        let one1 = m.konst(t1, "1");
        let rs_val = m.expr(Expr::Concat {
            items: vec![hi_val, one1],
            ty: t2,
            span: span(),
        });
        let rs = m.refv(s);
        let lhss = elem(&mut m, rs);
        let ws = m.stmt_assign(lhss, rs_val, false);
        let body = m.stmt_block(&[w0, w1, ws]);
        m.proc_comb(body);
        let k1_b = m.konst(t32, "1");
        let arr1 = elem(&mut m, k1_b);
        let b_idx = m.konst(t32, if real_loop { "1" } else { "0" });
        let arr1_b = m.expr(Expr::Index {
            base: arr1,
            index: b_idx,
            left: 1,
            right: 0,
            elem: 1,
            ty: t1,
            span: span(),
        });
        let lbv = m.refv(bv);
        m.assign(lbv, arr1_b);
        let k0_d = m.konst(t32, "0");
        let arr0_out = elem(&mut m, k0_d);
        let ly = m.refv(y);
        m.assign(ly, arr0_out);
        m.done();
        lowered(&b.finish(&[0]))
    };
    let acyclic = make(false);
    assert_eq!(
        cycle_diags(&acyclic),
        Vec::<String>::new(),
        "{}",
        text(&acyclic)
    );
    for (s, in0) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
        // When s == 0: arr[1][0] = 0 => bv = 0; arr[0] = {in0, 1} => (in0 << 1) | 1.
        // When s == 1: arr[1][0] = 1 => bv = 1; arr[0] = {1, in0} => 2 | in0.
        let want = if s == 0 { (in0 << 1) | 1 } else { 2 | in0 };
        assert_eq!(run(&acyclic, &[("s", s), ("in0", in0)])["y"], want);
    }
    let cyclic = make(true);
    let d = cycle_diags(&cyclic);
    assert_eq!(d.len(), 1, "{}", text(&cyclic));
    assert!(d[0].starts_with("combinational cycle in top: "), "{d:?}");
}

#[test]
fn a_partial_element_write_in_a_width_cycle_keeps_unwritten_field_acyclic() {
    // `arr[0] = {bv, in0}; arr[1] = {x1, 1'b0}; arr[s][0] = 1'b1;` with `bv = arr[1][1]`:
    // `stmt::write_elem` emits `array_inject(arr, s, {array_get(arr, s)[1], 1'b1})`, where
    // lane 1 is unchanged (`unchanged_lane`) so `arr[1][1]` stays independent of `arr[0][1]` = `bv`.
    let make = |real_loop: bool| -> Lowered {
        let mut b = ExBuilder::new();
        let t1 = b.bits(1, false, false);
        let t2 = b.bits(2, false, false);
        let at = b.array(t2, 1, 0);
        let mut m = b.module("top");
        let s = m.input("s", t1);
        let in0 = m.input("in0", t1);
        let x1 = m.input("x1", t1);
        let y = m.output("y", t2);
        let arr = m.var("arr", VarKind::Variable, at);
        let bv = m.var("bv", VarKind::Wire, t1);
        let t32 = m.bits(32, true, false);
        let elem = |m: &mut ModBuilder<'_>, idx: u32| {
            let base = m.refv(arr);
            m.expr(Expr::Index {
                base,
                index: idx,
                left: 1,
                right: 0,
                elem: 2,
                ty: t2,
                span: span(),
            })
        };
        let rbv = m.refv(bv);
        let rin0 = m.refv(in0);
        let r0 = m.expr(Expr::Concat {
            items: vec![rbv, rin0],
            ty: t2,
            span: span(),
        });
        let k0_a = m.konst(t32, "0");
        let lhs0 = elem(&mut m, k0_a);
        let w0 = m.stmt_assign(lhs0, r0, false);
        let rx1 = m.refv(x1);
        let z1 = m.konst(t1, "0");
        let r1 = m.expr(Expr::Concat {
            items: vec![rx1, z1],
            ty: t2,
            span: span(),
        });
        let k1_a = m.konst(t32, "1");
        let lhs1 = elem(&mut m, k1_a);
        let w1 = m.stmt_assign(lhs1, r1, false);
        let rs = m.refv(s);
        let arr_s = elem(&mut m, rs);
        let k0_bit = m.konst(t32, "0");
        let lhss_lo = m.expr(Expr::Index {
            base: arr_s,
            index: k0_bit,
            left: 1,
            right: 0,
            elem: 1,
            ty: t1,
            span: span(),
        });
        let rhs_lo = if real_loop {
            m.refv(bv)
        } else {
            m.konst(t1, "1")
        };
        let ws = m.stmt_assign(lhss_lo, rhs_lo, false);
        let body = m.stmt_block(&[w0, w1, ws]);
        m.proc_comb(body);
        let k1_b = m.konst(t32, "1");
        let arr1 = elem(&mut m, k1_b);
        let b_idx = m.konst(t32, if real_loop { "0" } else { "1" });
        let arr1_b = m.expr(Expr::Index {
            base: arr1,
            index: b_idx,
            left: 1,
            right: 0,
            elem: 1,
            ty: t1,
            span: span(),
        });
        let lbv = m.refv(bv);
        m.assign(lbv, arr1_b);
        let k0_out = m.konst(t32, "0");
        let arr0_out = elem(&mut m, k0_out);
        let ly = m.refv(y);
        m.assign(ly, arr0_out);
        m.done();
        lowered(&b.finish(&[0]))
    };
    let acyclic = make(false);
    assert_eq!(
        cycle_diags(&acyclic),
        Vec::<String>::new(),
        "{}",
        text(&acyclic)
    );
    for (s, in0, x1) in [(0, 0, 0), (0, 1, 1), (1, 0, 1), (1, 1, 0)] {
        let want_lo = if s == 0 { 1 } else { in0 };
        let want = (x1 << 1) | want_lo;
        assert_eq!(
            run(&acyclic, &[("s", s), ("in0", in0), ("x1", x1)])["y"],
            want
        );
    }
    let cyclic = make(true);
    let d = cycle_diags(&cyclic);
    assert_eq!(d.len(), 1, "{}", text(&cyclic));
    assert!(d[0].starts_with("combinational cycle in top: "), "{d:?}");
}

/// `v = {v[from] + x[0], x[1]}`: a cycle by width through an `add`, which is not a bitwise op.
/// With `from` 0 bit 1 of `v` reads bit 0, which `x` drives, so no bit depends on itself; with
/// `from` 1 bit 1 reads itself.
fn through_add(from: u32) -> Lowered {
    let ex = simple(&[("x", 2)], &[("y", 2)], &[("v", 2)], |m, vars| {
        let (x, y, v) = (vars[0], vars[1], vars[2]);
        let vb = bit(m, v, 2, from, false);
        let x0 = bit(m, x, 2, 0, false);
        let sum = m.binary(BinOp::Add, vb, x0);
        let x1 = bit(m, x, 2, 1, false);
        let t2 = m.bits(2, false, false);
        let cat = m.expr(Expr::Concat {
            items: vec![sum, x1],
            ty: t2,
            span: span(),
        });
        let lv = m.refv(v);
        m.assign(lv, cat);
        copy(m, y, v);
    });
    lowered(&ex)
}

#[test]
fn a_cycle_by_width_through_an_add_is_split() {
    let l = through_add(0);
    assert_eq!(cycle_diags(&l), Vec::<String>::new(), "{}", text(&l));
    // The add stays and the value is joined from one-bit pieces.
    assert!(text(&l).contains("= add "), "{}", text(&l));
    // v = {v[0] + x[0], x[1]}, so y[1] = x[1] ^ x[0] and y[0] = x[1]; all inputs.
    for x in 0..4u128 {
        let (x0, x1) = (x & 1, x >> 1);
        let want = ((x1 ^ x0) << 1) | x1;
        assert_eq!(run(&l, &[("x", x)])["y"], want, "x = {x}");
    }
}

#[test]
fn an_operand_outside_the_set_is_not_sliced_bit_by_bit() {
    // v = {sh[0], x[1]} and sh = w + v[0]: the add stays in the cycle, and its wide operand
    // `w` comes from outside the set, so no bit of it is sliced.
    let ex = simple(
        &[("x", 2), ("w", 4096)],
        &[("y", 2)],
        &[("v", 2), ("sh", 4096)],
        |m, vars| {
            let (x, w, y, v, sh) = (vars[0], vars[1], vars[2], vars[3], vars[4]);
            let v0 = bit(m, v, 2, 0, false);
            let rw = m.refv(w);
            let wide = m.bits(4096, false, false);
            let v0w = m.expr(Expr::Conv {
                kind: ConvKind::Resize,
                a: v0,
                ty: wide,
                span: span(),
            });
            let sum = m.binary(BinOp::Add, rw, v0w);
            let lsh = m.refv(sh);
            m.assign(lsh, sum);
            let s0 = bit(m, sh, 4096, 0, false);
            let x1 = bit(m, x, 2, 1, false);
            let t2 = m.bits(2, false, false);
            let cat = m.expr(Expr::Concat {
                items: vec![s0, x1],
                ty: t2,
                span: span(),
            });
            let lv = m.refv(v);
            m.assign(lv, cat);
            copy(m, y, v);
        },
    );
    let l = lowered(&ex);
    assert_eq!(cycle_diags(&l), Vec::<String>::new(), "{}", text(&l));
    let top = l.tops[0];
    let sliced_w =
        l.ir.ops_of(top)
            .into_iter()
            .filter(|o| l.ir.op_kind(*o) == OpKind::Extract)
            .filter(|o| {
                let src = l.ir.value_op(l.ir.op_args(*o)[0]);
                l.ir.op_kind(src) == OpKind::Input && l.ir.value_width(l.ir.op_args(*o)[0]) == 4096
            })
            .count();
    assert_eq!(sliced_w, 0, "bits of the wide operand were sliced");
}

#[test]
fn a_bit_that_reaches_itself_through_an_add_is_a_loop() {
    let l = through_add(1);
    assert_eq!(cycle_diags(&l).len(), 1, "{}", text(&l));
}

#[test]
fn a_path_through_one_instance_several_times_settles_in_the_harness() {
    // The callee shifts its input left by one: y = {x[2], x[1], x[0], 0}. The parent feeds the
    // outputs back, w = {y[3], y[2], y[1], a}, so a travels through the instance four times and
    // the result is {a, a, a, 0}. The word graph has a cycle through the instance and no bit
    // does.
    let mut b = ExBuilder::new();
    let (t1, t4) = (b.bits(1, false, false), b.bits(4, false, false));
    let mut c = b.module("shift");
    let x = c.input("x", t4);
    let y = c.output("y", t4);
    let xs: Vec<u32> = (0..3).rev().map(|i| bit(&mut c, x, 4, i, false)).collect();
    let zero = c.konst(t1, "0");
    let cat = c.expr(Expr::Concat {
        items: vec![xs[0], xs[1], xs[2], zero],
        ty: t4,
        span: span(),
    });
    let ly = c.refv(y);
    c.assign(ly, cat);
    let callee = c.done();
    let mut top = b.module("top");
    let a = top.input("a", t1);
    let o = top.output("o", t4);
    let w = top.var("w", VarKind::Wire, t4);
    let yv = top.var("yv", VarKind::Wire, t4);
    let (rw, ryv) = (top.refv(w), top.refv(yv));
    top.inst("u", callee, &[Some(rw), Some(ryv)]);
    let ys: Vec<u32> = (1..4)
        .rev()
        .map(|i| bit(&mut top, yv, 4, i, false))
        .collect();
    let ra = top.refv(a);
    let joined = top.expr(Expr::Concat {
        items: vec![ys[0], ys[1], ys[2], ra],
        ty: t4,
        span: span(),
    });
    let lw = top.refv(w);
    top.assign(lw, joined);
    copy(&mut top, o, yv);
    top.done();
    let l = lowered(&b.finish(&[1]));
    assert_eq!(cycle_diags(&l), Vec::<String>::new(), "{}", text(&l));
    assert_eq!(run(&l, &[("a", 0)])["o"], 0);
    assert_eq!(run(&l, &[("a", 1)])["o"], 0b1110);
}

mod konst;
mod wires;

// ---- black boxes ------------------------------------------------------------------------------

/// A memory module `mem` (empty, as a black box is written) with the ports `A` (2 bits), `CLK`,
/// `REQ` and `Q` (2 bits) and the parameter `N`, once per value of `ns`; then `top`, which
/// instantiates each and drives its own outputs `q<k>` from them.
fn mem_top(ns: &[&str]) -> Exchange {
    let mut b = ExBuilder::new();
    let t1 = b.bits(1, false, false);
    let t2 = b.bits(2, false, false);
    for _ in ns {
        let mut m = b.module("mem");
        m.input("A", t2);
        m.input("CLK", t1);
        m.input("REQ", t1);
        m.output("Q", t2);
        m.done();
    }
    let mut m = b.module("top");
    let (a, clk, req) = (m.input("a", t2), m.input("clk", t1), m.input("req", t1));
    for k in 0..ns.len() {
        let q = m.output(&format!("q{k}"), t2);
        let (ra, rc, rr, rq) = (m.refv(a), m.refv(clk), m.refv(req), m.refv(q));
        m.inst(
            &format!("u{k}"),
            u32::try_from(k).unwrap(),
            &[Some(ra), Some(rc), Some(rr), Some(rq)],
        );
    }
    m.done();
    let mut ex = b.finish(&[u32::try_from(ns.len()).unwrap()]);
    for (k, n) in ns.iter().enumerate() {
        ex.modules[k].params = vec![
            crate::exchange::model::ParamValue {
                name: "N".to_owned(),
                value: (*n).to_owned(),
            },
            crate::exchange::model::ParamValue {
                name: "Key".to_owned(),
                value: "\"none\"".to_owned(),
            },
        ];
    }
    ex
}

/// An entry that lists `params` and leaves out `ignore`.
fn bbi(module: &str, params: &[(&str, &str)], ignore: &[&str], cell: &str) -> BlackBox {
    BlackBox {
        module: module.to_owned(),
        parameters: params
            .iter()
            .map(|(n, v)| ((*n).to_owned(), (*v).to_owned()))
            .collect(),
        ignore: ignore.iter().map(|n| (*n).to_owned()).collect(),
        cell: cell.to_owned(),
    }
}

/// An entry that lists `params` and leaves out `Key`, the non-functional parameter of `mem`.
fn bb(module: &str, params: &[(&str, &str)], cell: &str) -> BlackBox {
    bbi(module, params, &["Key"], cell)
}

/// An entry that matches every module of `mem`.
fn bb_any(cell: &str) -> BlackBox {
    bbi("mem", &[], &["N", "Key"], cell)
}

fn lower_bb(ex: &Exchange, bbs: &[BlackBox]) -> Result<Lowered, Vec<Diagnostic>> {
    lower_black_boxes(ex, &OPTS, Some(&icg_set()), bbs, &|| Ok(()))
}

const MEM_TEXT: &str = "sc.word 1\nlibrary \"MEM\" {\n  %0 = input \"A\" : i2\n  \
    %1 = input \"CLK\" : i1\n  %2 = input \"REQ\" : i1\n  %3 = output \"Q\" : i2\n}\n\
    module \"top\" {\n  %0 = input \"a\" : i2\n  %1 = input \"clk\" : i1\n  \
    %2 = input \"req\" : i1\n  %3 = inst \"MEM\" \"u0\" (%0, %1, %2) : i2\n  \
    %4 = inst \"MEM\" \"u1\" (%0, %1, %2) : i2\n  output \"q0\" %3\n  output \"q1\" %4\n}\n";

#[test]
fn a_black_box_is_an_instance_of_its_cell() {
    // Two modules of `mem` match the entry (it lists `N` and leaves out `Key`, so `Key` may be
    // anything): both are the library module `MEM` with the ports of the RTL, each of its width,
    // and no Word module of `mem` is made.
    let ex = mem_top(&["4", "4"]);
    let l = lower_bb(&ex, &[bb("mem", &[("N", "4")], "MEM")]).unwrap_or_else(|d| panic!("{d:#?}"));
    assert_eq!(text(&l), MEM_TEXT);
    assert_eq!(l.diags, Vec::new());
    assert_clean(&l);
    // Without the entry the module has no body and is bound to nothing: RTL0278.
    let d = errors(&ex);
    let e = of(&d, &RTL0278);
    // One error per module, each instantiated once; the two have one place and one text.
    assert_eq!(e.len(), 1, "{d:#?}");
    assert_eq!(e[0].severity(), Severity::Error);
    assert_eq!(
        e[0].message,
        "module `mem` has ports and no body, so none of its outputs is driven, and it is instantiated 1 time(s); bind it to a library cell or declare it a macro (a `black_boxes` entry of `elaborate`)"
    );
}

#[test]
fn a_bodyless_module_with_no_output_is_not_rtl0278() {
    let mut b = ExBuilder::new();
    let t1 = b.bits(1, false, false);
    let mut m = b.module("leaf");
    m.input("a", t1);
    m.done();
    let mut m = b.module("top");
    let a = m.input("a", t1);
    let ra = m.refv(a);
    m.inst("u", 0, &[Some(ra)]);
    m.done();
    let l = lowered(&b.finish(&[1]));
    assert!(of(&l.diags, &RTL0278).is_empty(), "{:#?}", l.diags);
}

#[test]
fn a_bodyless_module_that_nothing_instantiates_is_not_rtl0278() {
    let ex = simple(&[("a", 1)], &[("o", 1)], &[], |_, _| {});
    let l = lowered(&ex);
    assert!(of(&l.diags, &RTL0278).is_empty(), "{:#?}", l.diags);
}

/// `mem_top` with a construct that no Word IR holds (`ref port`, a record of the table
/// that is an error) inside the definition of every `mem`.
fn mem_top_with_construct(ns: &[&str]) -> Exchange {
    use crate::exchange::model::{ConstructUse, Span};
    let mut ex = mem_top(ns);
    for m in &mut ex.modules[..ns.len()] {
        m.span = Span {
            file: 0,
            start: 100,
            end: 200,
        };
    }
    ex.constructs.push(ConstructUse {
        context: "hierarchy".to_owned(),
        name: "ref port".to_owned(),
        span: Span {
            file: 0,
            start: 120,
            end: 130,
        },
    });
    ex
}

#[test]
fn a_construct_in_the_body_of_a_black_box_is_no_error_and_stays_one_without() {
    let ex = mem_top_with_construct(&["4", "4"]);
    // Without black boxes the module is lowered, so its construct is an error.
    let e = lower_bb(&ex, &[]).unwrap_err();
    assert!(e.iter().all(|d| d.code().as_str() == "RTL0302"), "{e:?}");
    assert!(
        e[0].message.contains("`ref port` in `hierarchy`"),
        "{}",
        e[0].message
    );
    // As a black box its body is not part of the design: no error, and the cell is used.
    let l = lower_bb(&ex, &[bb("mem", &[("N", "4")], "MEM")]).unwrap_or_else(|d| panic!("{d:#?}"));
    assert_eq!(text(&l), MEM_TEXT);
}

#[test]
fn a_definition_with_a_set_that_is_lowered_keeps_its_constructs() {
    // `mem` with N = 4 is a black box and `mem` with N = 8 is not: the records of the definition
    // belong to the set that is lowered too, so they are errors (before the RTL0266 of the
    // set that no entry matches).
    let ex = mem_top_with_construct(&["4", "8"]);
    let e = lower_bb(&ex, &[bb("mem", &[("N", "4")], "MEM")]).unwrap_err();
    assert_eq!(e[0].code().as_str(), "RTL0302", "{e:?}");
    // A record outside the black box is an error as before.
    let mut out = mem_top_with_construct(&["4"]);
    out.constructs[0].span.start = 300;
    out.constructs[0].span.end = 310;
    let e = lower_bb(&out, &[bb("mem", &[("N", "4")], "MEM")]).unwrap_err();
    assert_eq!(e[0].code().as_str(), "RTL0302", "{e:?}");
}

#[test]
fn a_black_box_without_a_matching_entry_is_rtl0266() {
    let ex = mem_top(&["4", "8"]);
    let d = lower_bb(&ex, &[bb("mem", &[("N", "4")], "MEM")]).unwrap_err();
    let got: Vec<(&str, &str)> = d
        .iter()
        .map(|x| (x.code().as_str(), x.message.as_str()))
        .collect();
    assert_eq!(
        got,
        [
            (
                "RTL0231",
                "module `top` is not lowered because module `mem`, which it instantiates, failed"
            ),
            (
                "RTL0266",
                "module `mem` is a black box, but no black-box entry matches its parameters: \
                 N=8, Key=\"none\""
            ),
        ]
    );
}

#[test]
fn an_entry_that_matches_nothing_is_rtl0268() {
    let ex = mem_top(&["4"]);
    let l = lower_bb(
        &ex,
        &[
            bb("mem", &[("N", "4")], "MEM"),
            bb("mem", &[("N", "16")], "MEM"),
            bb("other", &[], "MEM"),
        ],
    )
    .unwrap_or_else(|d| panic!("{d:#?}"));
    let got: Vec<(&str, Severity, &str)> = l
        .diags
        .iter()
        .map(|x| (x.code().as_str(), x.severity(), x.message.as_str()))
        .collect();
    assert_eq!(
        got,
        [
            (
                "RTL0268",
                Severity::Warning,
                "black-box entry `mem` (N=16) for cell `MEM` matches no module of the design"
            ),
            (
                "RTL0268",
                Severity::Warning,
                "black-box entry `other` (no parameters) for cell `MEM` matches no module of the design"
            ),
        ]
    );
}

#[test]
fn a_port_that_does_not_fit_the_cell_is_rtl0267() {
    let cases: [(&str, &str); 4] = [
        // `REG2` has `D[0]` and `D[1]`, no `A`.
        (
            "REG2",
            "black box `mem` as cell `REG2`: port `A` needs the pin `A[0]`, which the cell lacks",
        ),
        (
            "NOPE",
            "black box `mem` as cell `NOPE`: the loaded library set has no such cell",
        ),
        // `MIX` has the inputs `A` and `B` and the output `Y`: `A` of two bits needs `A[0]`.
        (
            "MIX",
            "black box `mem` as cell `MIX`: port `A` needs the pin `A[0]`, which the cell lacks",
        ),
        // `ICG` has the pin `CLK`, but `A` comes first.
        (
            "ICG",
            "black box `mem` as cell `ICG`: port `A` needs the pin `A[0]`, which the cell lacks",
        ),
    ];
    for (cell, want) in cases {
        let d = lower_bb(&mem_top(&["4"]), &[bb_any(cell)]).unwrap_err();
        let d = of(&d, &RTL0267);
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].message, want);
    }
    // A cell input that no port reaches: `MEMX` is `MEM` with one more input `WE`.
    let d = lower_bb(&mem_top(&["4"]), &[bb_any("MEMX")]).unwrap_err();
    let d = of(&d, &RTL0267);
    assert_eq!(d.len(), 1);
    assert_eq!(
        d[0].message,
        "black box `mem` as cell `MEMX`: the signal input pin `WE` of the cell is reached by no port"
    );
    // An output port on an input pin.
    let mut ex = mem_top(&["4"]);
    ex.modules[0].ports[2].dir = crate::exchange::model::PortDir::Out;
    let d = lower_bb(&ex, &[bb_any("MEM")]).unwrap_err();
    let d = of(&d, &RTL0267);
    assert_eq!(d.len(), 1);
    assert_eq!(
        d[0].message,
        "black box `mem` as cell `MEM`: the pin `REQ` of port `REQ` is not a signal output of the cell"
    );
}

/// The modules `first` and `second`, each with its ports (name, width, whether an output), and
/// `top`, which instantiates each with every port on a signal of its own: an input `<k><port>`
/// or an output `<k><port>` of `top`.
fn two_orders(modules: [&[(&str, u32, bool)]; 2]) -> Exchange {
    let mut b = ExBuilder::new();
    let types = [b.bits(1, false, false), b.bits(2, false, false)];
    let ty = |width: u32| types[usize::from(width == 2)];
    for (name, ports) in ["c", "d"].iter().zip(modules) {
        let mut m = b.module(name);
        for &(port, width, is_output) in ports {
            if is_output {
                m.output(port, ty(width));
            } else {
                m.input(port, ty(width));
            }
        }
        m.done();
    }
    let mut m = b.module("top");
    for (k, ports) in (0u32..).zip(modules) {
        let conns: Vec<Option<u32>> = ports
            .iter()
            .map(|&(port, width, is_output)| {
                let name = format!("{k}{port}");
                let var = if is_output {
                    m.output(&name, ty(width))
                } else {
                    m.input(&name, ty(width))
                };
                Some(m.refv(var))
            })
            .collect();
        m.inst(&format!("u{k}"), k, &conns);
    }
    m.done();
    b.finish(&[2])
}

fn lower_two(ex: &Exchange) -> String {
    let bbs = ["c", "d"].map(|n| bbi(n, &[], &[], "MEM"));
    text(&lower_bb(ex, &bbs).unwrap_or_else(|d| panic!("{d:#?}")))
}

#[test]
fn two_black_boxes_list_the_ports_of_a_cell_in_another_order() {
    // Each instance connects the pins of its names, and `Q`, which one leaves out, is open on it.
    let all: &[_] = &[
        ("Q", 2, true),
        ("REQ", 1, false),
        ("A", 2, false),
        ("CLK", 1, false),
    ];
    let few: &[_] = &[("CLK", 1, false), ("A", 2, false), ("REQ", 1, false)];
    assert_eq!(
        lower_two(&two_orders([few, all])),
        "sc.word 1\nlibrary \"MEM\" {\n  %0 = input \"CLK\" : i1\n  %1 = input \"A\" : i2\n  %2 = input \"REQ\" : i1\n  %3 = output \"Q\" : i2\n}\nmodule \"top\" {\n  %0 = input \"0CLK\" : i1\n  %1 = input \"0A\" : i2\n  %2 = input \"0REQ\" : i1\n  %3 = input \"1REQ\" : i1\n  %4 = input \"1A\" : i2\n  %5 = input \"1CLK\" : i1\n  %6 = inst \"MEM\" \"u0\" (%0, %1, %2) : i2\n  %7 = inst \"MEM\" \"u1\" (%5, %4, %3) : i2\n  output \"1Q\" %7\n}\n"
    );
    assert_eq!(
        lower_two(&two_orders([all, few])),
        "sc.word 1\nlibrary \"MEM\" {\n  %0 = input \"REQ\" : i1\n  %1 = input \"A\" : i2\n  %2 = input \"CLK\" : i1\n  %3 = output \"Q\" : i2\n}\nmodule \"top\" {\n  %0 = input \"0REQ\" : i1\n  %1 = input \"0A\" : i2\n  %2 = input \"0CLK\" : i1\n  %3 = input \"1CLK\" : i1\n  %4 = input \"1A\" : i2\n  %5 = input \"1REQ\" : i1\n  %6 = inst \"MEM\" \"u0\" (%0, %1, %2) : i2\n  %7 = inst \"MEM\" \"u1\" (%5, %4, %3) : i2\n  output \"0Q\" %6\n}\n"
    );
}

#[test]
fn two_black_boxes_that_do_not_agree_on_a_cell_are_rtl0267() {
    let first: &[_] = &[
        ("A", 2, false),
        ("CLK", 1, false),
        ("REQ", 1, false),
        ("Q", 2, true),
    ];
    let second: &[_] = &[
        ("A", 2, false),
        ("CLK", 1, false),
        ("REQ", 1, false),
        ("Q", 1, true),
    ];
    let bbs = ["c", "d"].map(|n| bbi(n, &[], &[], "MEM"));
    let d = lower_bb(&two_orders([first, second]), &bbs).unwrap_err();
    let d = of(&d, &RTL0267);
    assert_eq!(d.len(), 1);
    assert_eq!(
        d[0].message,
        "black box `d` as cell `MEM`: port `Q` has 1 bit(s), and 2 bit(s) where another module \
         or an instance names this cell"
    );
}

#[test]
fn a_black_box_top_is_rtl0269_and_two_cells_are_rtl0270() {
    let mut ex = mem_top(&["4"]);
    ex.top = vec![0, 1];
    let d = lower_bb(&ex, &[bb_any("MEM")]).unwrap_err();
    let d = of(&d, &RTL0269);
    assert_eq!(d.len(), 1);
    assert_eq!(
        d[0].message,
        "module `mem` is a black box and a top module, so no instance of it can be a cell"
    );
    let d = lower_bb(
        &mem_top(&["4"]),
        &[bb("mem", &[("N", "4")], "MEM"), bb_any("MEMX")],
    )
    .unwrap_err();
    let d = of(&d, &RTL0270);
    assert_eq!(d.len(), 1);
    assert_eq!(
        d[0].message,
        "module `mem` (N=4, Key=\"none\") matches black-box entries of the cells `MEM`, `MEMX`"
    );
    // Two entries of the same cell are no conflict.
    let l = lower_bb(
        &mem_top(&["4"]),
        &[
            bb("mem", &[("N", "4")], "MEM"),
            bbi("mem", &[("Key", "\"none\"")], &["N"], "MEM"),
        ],
    );
    assert!(l.is_ok(), "{l:#?}");
}

#[test]
fn an_entry_matches_every_parameter_it_does_not_leave_out() {
    let ex = mem_top(&["4"]);
    let rtl0266 = |d: &[Diagnostic]| of(d, &RTL0266).len();
    // `Key` is neither listed nor left out: no match, whatever `N` is.
    let d = lower_bb(&ex, &[bbi("mem", &[("N", "4")], &[], "MEM")]).unwrap_err();
    assert_eq!(rtl0266(&d), 1, "{d:#?}");
    // Listing it, or leaving it out by name, matches.
    let all = bbi("mem", &[("N", "4"), ("Key", "\"none\"")], &[], "MEM");
    assert!(lower_bb(&ex, &[all]).is_ok());
    assert!(lower_bb(&ex, &[bb("mem", &[("N", "4")], "MEM")]).is_ok());
    // A listed value that differs, or a parameter that the module does not have, does not.
    let other = bbi("mem", &[("N", "4"), ("Key", "\"fast\"")], &[], "MEM");
    assert_eq!(rtl0266(&lower_bb(&ex, &[other]).unwrap_err()), 1);
    let extra = bb("mem", &[("N", "4"), ("Latency", "1")], "MEM");
    assert_eq!(rtl0266(&lower_bb(&ex, &[extra]).unwrap_err()), 1);
}

/// `mem_top` with the type of port `port` of `mem` declared with the packed dimensions `dims`.
fn mem_with_range(port: usize, dims: &[[i32; 2]]) -> Exchange {
    let mut ex = mem_top(&["4"]);
    let var = ex.modules[0].ports[port].var as usize;
    let crate::exchange::model::Type::Bits { width, .. } =
        ex.types[ex.modules[0].vars[var].ty as usize].clone()
    else {
        panic!("a packed port");
    };
    ex.types.push(crate::exchange::model::Type::Bits {
        width,
        signed: false,
        four_state: false,
        packed: dims.to_vec(),
    });
    ex.modules[0].vars[var].ty = u32::try_from(ex.types.len() - 1).unwrap();
    ex
}

#[test]
fn a_black_box_port_must_run_down_to_bit_0() {
    // `[1:0]`, one dimension of one element above it, and no declared range bind bit k of the
    // port to pin `p[k]`.
    for dims in [&[[1, 0]][..], &[[0, 0], [1, 0]][..], &[][..]] {
        let l = lower_bb(&mem_with_range(3, dims), &[bb_any("MEM")]);
        assert!(l.is_ok(), "{dims:?}: {l:#?}");
    }
    // `[0:1]` would bind `Q[1]` to `Q[0]`, `[2:1]` every bit one place down: both refused.
    for (dims, text) in [([[0, 1]], "[0:1]"), ([[2, 1]], "[2:1]")] {
        let d = lower_bb(&mem_with_range(3, &dims), &[bb_any("MEM")]).unwrap_err();
        let d = of(&d, &RTL0271);
        assert_eq!(d.len(), 1, "{dims:?}");
        assert_eq!(
            d[0].message,
            format!(
                "black box `mem` as cell `MEM`: port `Q` is declared {text}; the bits bind to the pins `Q[k]` only when every packed range runs down to 0 and the width is a whole number of the elements of the ranges"
            )
        );
    }
    // Three elements cannot make 2 bits: the same rule gives the same text.
    let d = lower_bb(&mem_with_range(3, &[[2, 0]]), &[bb_any("MEM")]).unwrap_err();
    let d = of(&d, &RTL0271);
    assert!(
        d[0].message
            .ends_with("only when every packed range runs down to 0 and the width is a whole number of the elements of the ranges"),
        "{}",
        d[0].message
    );
}

#[test]
fn a_black_box_port_of_a_packed_array_of_wider_elements_binds_by_flat_bit() {
    // `struct_t [0:0] q` with a 2-bit packed struct: the range holds one element and the type 2
    // bits, so the ranges do not make up the width, and bit k is still flat bit k and pin `Q[k]`.
    let l = lower_bb(&mem_with_range(3, &[[0, 0]]), &[bb_any("MEM")]);
    assert!(l.is_ok(), "{l:#?}");
    // Three elements cannot make 2 bits: refused.
    let d = lower_bb(&mem_with_range(3, &[[2, 0]]), &[bb_any("MEM")]).unwrap_err();
    assert_eq!(of(&d, &RTL0271).len(), 1, "{d:#?}");
}

/// `mem_top` with port `Q` of `mem` given the type `wrap(t)`, where `t` is `logic [0:1]` or
/// `logic [1:0]` and `wrap` makes an unpacked type of one leaf around it.
fn mem_with_unpacked(
    dims: [i32; 2],
    wrap: impl Fn(u32) -> crate::exchange::model::Type,
) -> Exchange {
    use crate::exchange::model::Type;
    let mut ex = mem_top(&["4"]);
    ex.types.push(Type::Bits {
        width: 2,
        signed: false,
        four_state: true,
        packed: vec![dims],
    });
    let inner = u32::try_from(ex.types.len() - 1).unwrap();
    ex.types.push(wrap(inner));
    let var = ex.modules[0].ports[3].var as usize;
    ex.modules[0].vars[var].ty = u32::try_from(ex.types.len() - 1).unwrap();
    ex
}

#[test]
fn a_black_box_port_of_an_unpacked_type_is_refused_even_with_one_leaf() {
    use crate::exchange::model::{Field, Type};
    // `output logic [0:3] q [1]` and a struct of one field have one leaf each, but no packed
    // bit order of the port: even `[1:0]` inside is refused, so `[0:1]` cannot bind reversed.
    let array = |elem| Type::Array {
        elem,
        left: 0,
        right: 0,
    };
    let record = |ty| Type::Struct {
        fields: vec![Field {
            name: "f".to_owned(),
            ty,
            init: None,
        }],
    };
    for dims in [[0, 1], [1, 0]] {
        for (kind, ex) in [
            ("an unpacked array", mem_with_unpacked(dims, array)),
            ("an unpacked struct", mem_with_unpacked(dims, record)),
        ] {
            let d = lower_bb(&ex, &[bb_any("MEM")]).unwrap_err();
            let d = of(&d, &RTL0271);
            assert_eq!(d.len(), 1, "{kind} {dims:?}");
            assert_eq!(
                d[0].message,
                format!(
                    "black box `mem` as cell `MEM`: port `Q` is {kind}, which has no packed bit order to bind to the pins `Q[k]`"
                )
            );
        }
    }
}

/// A module that only a black box instantiates is not in the design either: its constructs are
/// no error, while the same module under a top that is lowered would be one.
#[test]
fn a_construct_in_a_module_that_only_a_black_box_instantiates_is_no_error() {
    use crate::exchange::model::{ConstructUse, Span};
    let mut ex = mem_top(&["4"]);
    // `mem` (module 0) instantiates a helper module that is appended after `top`.
    let mut b = ExBuilder::new();
    let t1 = b.bits(1, false, false);
    let mut m = b.module("helper");
    m.input("x", t1);
    m.done();
    let helper = b.finish(&[0]).modules.remove(0);
    ex.modules.push(helper);
    let hi = u32::try_from(ex.modules.len() - 1).unwrap();
    let proto = ex.modules[1].insts[0].clone();
    ex.modules[0].insts.push(crate::exchange::model::Inst {
        name: "h".to_owned(),
        module: Some(hi),
        conns: vec![None],
        ..proto
    });
    ex.modules[hi as usize].span = Span {
        file: 0,
        start: 300,
        end: 400,
    };
    ex.constructs.push(ConstructUse {
        context: "hierarchy".to_owned(),
        name: "ref port".to_owned(),
        span: Span {
            file: 0,
            start: 310,
            end: 320,
        },
    });
    // Reached through the black box only: no error.
    assert!(lower_bb(&ex, &[bb("mem", &[("N", "4")], "MEM")]).is_ok());
    // Without the black box the helper is reached and its construct is an error.
    let e = lower_bb(&ex, &[]).unwrap_err();
    assert_eq!(e[0].code().as_str(), "RTL0302", "{e:?}");
}

#[test]
fn a_one_bit_port_with_a_declared_range_keeps_the_mark_and_a_scalar_does_not() {
    // `logic [0:0] a`, `logic s`, `output logic [0:0] y`, `output logic z`: the range of a
    // port is part of its shape, so a netlist names the bit `a[0]`, and a scalar stays `s`.
    let mut b = ExBuilder::new();
    let scalar = b.bits(1, false, true);
    let ranged = b.bits_declared(1, false, true, &[[0, 0]]);
    let mut m = b.module("top");
    let a = m.input("a", ranged);
    let s = m.input("s", scalar);
    let y = m.output("y", ranged);
    let z = m.output("z", scalar);
    let (ly, ra) = (m.refv(y), m.refv(a));
    m.assign(ly, ra);
    let (lz, rs) = (m.refv(z), m.refv(s));
    m.assign(lz, rs);
    m.done();
    let l = lowered(&b.finish(&[0]));
    let marked: Vec<(String, bool)> =
        l.ir.ops_of(l.tops[0])
            .into_iter()
            .filter(|o| matches!(l.ir.op_kind(*o), OpKind::Input | OpKind::Output))
            .map(|o| {
                let name = l.ir.str(craft_word::StrId::new(l.ir.op_attr(o)[0]));
                (name.to_owned(), l.ir.port_is_vector(o))
            })
            .collect();
    assert_eq!(
        marked,
        [
            ("a".to_owned(), true),
            ("s".to_owned(), false),
            ("y".to_owned(), true),
            ("z".to_owned(), false)
        ]
    );
    let t = text(&l);
    assert!(t.contains("input \"a\" vector : i1"), "{t}");
    assert!(t.contains("output \"y\" vector "), "{t}");
    assert!(t.contains("input \"s\" : i1"), "{t}");
    let r = verify(&l);
    assert!(r.diags.is_empty(), "{:?}", r.diags);
}
