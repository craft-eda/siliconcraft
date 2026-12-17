//! Tests of the lowering of procedures and statements.
//!
//! Each test builds an exchange, lowers it with `lower`, and compares the Word IR text,
//! evaluates the module with the test interpreter (exhaustively at small widths), or checks the
//! diagnostics.

#![allow(
    clippy::too_many_lines,
    clippy::many_single_char_names,
    clippy::type_complexity,
    reason = "one test per rule, with operands a, b and c"
)]

use std::collections::BTreeMap;

use sc_api::diag::{Diagnostic, Severity};
use sc_db::Design;
use sc_word::{OpKind, Report, VerifyOptions};

use super::super::eval::{Built, Dc, OPTS, Storage, eval_state, signed};
use super::super::{LowerOptions, Lowered, lower};
use crate::codes::{
    JUMP_OUTSIDE, RTL0202, RTL0204, RTL0205, RTL0206, RTL0207, RTL0208, RTL0209, RTL0210, RTL0211,
    RTL0215, RTL0218, RTL0219, RTL0220, RTL0234, RTL0235, RTL0236, RTL0237, RTL0238, RTL0239,
    RTL0240, RTL0241, RTL0242, RTL0243, RTL0244, RTL0262, RTL0301,
};
use crate::exchange::build::{ExBuilder, ModBuilder, span};
use crate::exchange::model::{
    BinOp, CaseItem, CaseKind, Check, Edge, Exchange, Expr, InsideItem, PortDir, ProcKind, Stmt,
    Timing, UnaryOp, VarKind,
};

mod case_merge;
mod loop_writes;
mod reset;
mod shared;

fn lowered(ex: &Exchange) -> Lowered {
    lowered_with(ex, &OPTS)
}

fn lowered_with(ex: &Exchange, opts: &LowerOptions) -> Lowered {
    lower(ex, opts, None).unwrap_or_else(|d| panic!("lowering failed: {d:#?}"))
}

fn errors(ex: &Exchange) -> Vec<Diagnostic> {
    errors_with(ex, &OPTS)
}

fn errors_with(ex: &Exchange, opts: &LowerOptions) -> Vec<Diagnostic> {
    match lower(ex, opts, None) {
        Ok(l) => panic!("lowering worked:\n{}", text(&l)),
        Err(d) => d,
    }
}

/// The only error of a failing lowering.
fn one_error(ex: &Exchange) -> Diagnostic {
    let d = errors(ex);
    let errs: Vec<&Diagnostic> = d
        .iter()
        .filter(|d| d.severity() == Severity::Error)
        .collect();
    assert_eq!(errs.len(), 1, "{d:#?}");
    errs[0].clone()
}

/// The text of the Word IR with the source locations of the ops cut off.
fn text(l: &Lowered) -> String {
    let mut out = String::new();
    for line in sc_word::print(&l.ir, &Design::new()).lines() {
        out.push_str(line.split_once(" loc \"").map_or(line, |(head, _)| head));
        out.push('\n');
    }
    out
}

fn verify(l: &Lowered) -> Report {
    sc_word::verify(
        &l.ir,
        &Design::new().dp_regions,
        &VerifyOptions::structural(0),
    )
}

/// Asserts that the verifier finds nothing in the lowered IR.
fn assert_clean(l: &Lowered) {
    let r = verify(l);
    assert!(r.diags.is_empty(), "{:?}", r.diags);
}

fn built(l: &Lowered) -> Built {
    Built {
        ir: l.ir.clone(),
        m: l.tops[0],
        reads: Vec::new(),
        diags: Vec::new(),
    }
}

/// The inputs of the top module, each 0 unless `ins` gives it a value.
fn full_inputs(l: &Lowered, ins: &[(&str, u128)]) -> Vec<(String, u128)> {
    l.ir.ops_of(l.tops[0])
        .into_iter()
        .filter(|o| l.ir.op_kind(*o) == OpKind::Input)
        .map(|o| {
            let name = l.ir.str(sc_word::StrId::new(l.ir.op_attr(o)[0])).to_owned();
            let v = ins.iter().find(|(n, _)| *n == name).map_or(0, |(_, v)| *v);
            (name, v)
        })
        .collect()
}

fn run(l: &Lowered, ins: &[(&str, u128)]) -> BTreeMap<String, u128> {
    run_state(l, ins, &Storage::new()).0
}

/// One cycle: the outputs, and the state after the clock edge.
fn run_state(
    l: &Lowered,
    ins: &[(&str, u128)],
    state: &Storage,
) -> (BTreeMap<String, u128>, Storage) {
    let full = full_inputs(l, ins);
    let refs: Vec<(&str, u128)> = full.iter().map(|(n, v)| (n.as_str(), *v)).collect();
    eval_state(&built(l), &refs, Dc::Zero, state)
}

/// The storage ops (registers or latches) of the top module, in ID order.
fn storage(l: &Lowered, kind: OpKind) -> Vec<u32> {
    l.ir.ops_of(l.tops[0])
        .into_iter()
        .filter(|o| l.ir.op_kind(*o) == kind)
        .map(sc_word::OpId::raw)
        .collect()
}

/// The diagnostics of a code.
fn of<'d>(diags: &'d [Diagnostic], code: &sc_api::diag::Code) -> Vec<&'d Diagnostic> {
    diags.iter().filter(|d| d.code() == *code).collect()
}

fn kinds(l: &Lowered) -> Vec<OpKind> {
    l.ir.ops_of(l.tops[0])
        .into_iter()
        .map(|o| l.ir.op_kind(o))
        .collect()
}

fn count(l: &Lowered, kind: OpKind) -> usize {
    kinds(l).into_iter().filter(|k| *k == kind).count()
}

// ----- builders -----

/// `var = rhs;` as a statement.
fn asg(m: &mut ModBuilder<'_>, var: u32, rhs: u32) -> u32 {
    let l = m.refv(var);
    m.stmt_assign(l, rhs, false)
}

/// `var <= rhs;` as a statement.
fn nba(m: &mut ModBuilder<'_>, var: u32, rhs: u32) -> u32 {
    let l = m.refv(var);
    m.stmt_assign(l, rhs, true)
}

fn rd(m: &mut ModBuilder<'_>, var: u32) -> u32 {
    m.refv(var)
}

/// A constant of `w` bits.
fn kw(m: &mut ModBuilder<'_>, w: u32, hex: &str) -> u32 {
    let t = m.bits(w, false, false);
    m.konst(t, hex)
}

/// `a == b`.
fn eq(m: &mut ModBuilder<'_>, a: u32, b: u32) -> u32 {
    m.binary(BinOp::Eq, a, b)
}

/// `v[i]` for a constant `i`, a bit of a variable of `w` bits.
fn bit(m: &mut ModBuilder<'_>, v: u32, w: u32, i: u32) -> u32 {
    let base = m.refv(v);
    let it = m.bits(32, false, false);
    let index = m.konst(it, &format!("{i:x}"));
    let ty = m.bits(1, false, false);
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

/// `v[idx]` with a computed index: a bit select of a variable of `w` bits.
fn bit_at(m: &mut ModBuilder<'_>, v: u32, w: u32, idx: u32) -> u32 {
    let base = m.refv(v);
    let ty = m.bits(1, false, false);
    m.expr(Expr::Index {
        base,
        index: idx,
        left: i32::try_from(w - 1).unwrap(),
        right: 0,
        elem: 1,
        ty,
        span: span(),
    })
}

fn stmt_case(
    m: &mut ModBuilder<'_>,
    kind: CaseKind,
    check: Check,
    sel: u32,
    items: &[(&[u32], u32)],
    default: Option<u32>,
) -> u32 {
    m.stmt(Stmt::Case {
        kind,
        check,
        sel,
        items: items
            .iter()
            .map(|(matches, body)| CaseItem {
                matches: matches.to_vec(),
                ranges: vec![],
                body: *body,
            })
            .collect(),
        default,
        span: span(),
    })
}

/// `var++` as a statement-level expression: `var += 1`.
fn inc(m: &mut ModBuilder<'_>, var: u32, w: u32) -> u32 {
    let lhs = m.refv(var);
    let rhs = kw(m, w, "1");
    let ty = m.ty_of(lhs);
    m.expr(Expr::Assign {
        lhs,
        rhs,
        nonblocking: false,
        op: Some(BinOp::Add),
        ty,
        span: span(),
    })
}

fn local(m: &mut ModBuilder<'_>, var: u32) -> u32 {
    m.stmt(Stmt::Local {
        var,
        init: None,
        span: span(),
    })
}

fn local_init(m: &mut ModBuilder<'_>, var: u32, init: u32) -> u32 {
    m.stmt(Stmt::Local {
        var,
        init: Some(init),
        span: span(),
    })
}

/// `for (i = 0; i < n; i++) body` over an `w`-bit local `i`.
fn for_loop(m: &mut ModBuilder<'_>, i: u32, w: u32, n: &str, body: u32) -> u32 {
    let zero = kw(m, w, "0");
    let init = asg(m, i, zero);
    let (ri, kn) = (m.refv(i), kw(m, w, n));
    let cond = m.binary(BinOp::Lt, ri, kn);
    let step = inc(m, i, w);
    m.stmt(Stmt::For {
        init: vec![init],
        cond: Some(cond),
        step: vec![step],
        body,
        span: span(),
    })
}

// ----- selections -----

#[test]
fn if_else_priority_mux() {
    // always_comb if (c) y = a; else y = b;
    let mut b = ExBuilder::new();
    let (t4, t1) = (b.bits(4, false, false), b.bits(1, false, false));
    let mut m = b.module("t");
    let (a, bb, c) = (m.input("a", t4), m.input("b", t4), m.input("c", t1));
    let y = m.output("y", t4);
    let (ra, rb, rc) = (rd(&mut m, a), rd(&mut m, bb), rd(&mut m, c));
    let (then_, else_) = (asg(&mut m, y, ra), asg(&mut m, y, rb));
    let body = m.stmt_if(rc, then_, Some(else_));
    m.proc_comb(body);
    m.done();
    let l = lowered(&b.finish(&[0]));
    assert_eq!(l.diags, Vec::new());
    assert_clean(&l);
    assert_eq!(
        text(&l),
        "sc.word 1\nmodule \"t\" {\n  %0 = input \"a\" : i4\n  %1 = input \"b\" : i4\n  \
         %2 = input \"c\" : i1\n  %3 = mux %2, %0, %1 : i4\n  output \"y\" %3\n}\n"
    );
    for (a, bb, c) in [(3u128, 9u128, 1u128), (3, 9, 0), (15, 0, 1), (0, 15, 0)] {
        let want = if c == 1 { a } else { bb };
        assert_eq!(run(&l, &[("a", a), ("b", bb), ("c", c)])["y"], want);
    }
}

/// A module `t` with 4-bit inputs `a`, `b`, `c`, `d`, a 2-bit input `s`, a 1-bit input `en` and the
/// 4-bit output `y`, and the body that `f` builds, in an `always_comb`.
fn comb_module(f: impl FnOnce(&mut ModBuilder<'_>, &[u32]) -> u32) -> Exchange {
    let mut b = ExBuilder::new();
    let (t4, t2, t1) = (
        b.bits(4, false, false),
        b.bits(2, false, false),
        b.bits(1, false, false),
    );
    let mut m = b.module("t");
    let a = m.input("a", t4);
    let bb = m.input("b", t4);
    let c = m.input("c", t4);
    let d = m.input("d", t4);
    let s = m.input("s", t2);
    let en = m.input("en", t1);
    let y = m.output("y", t4);
    let body = f(&mut m, &[a, bb, c, d, s, en, y]);
    m.proc_comb(body);
    m.done();
    b.finish(&[0])
}

#[test]
fn case_first_match_wins() {
    // case (s) 0, 1: y = a; 1, 2: y = b; default: y = c;
    let ex = comb_module(|m, v| {
        let (a, b, c, s, y) = (v[0], v[1], v[2], v[4], v[6]);
        let sel = rd(m, s);
        let (k0, k1, k1b, k2) = (kw(m, 2, "0"), kw(m, 2, "1"), kw(m, 2, "1"), kw(m, 2, "2"));
        let (ra, rb, rc) = (rd(m, a), rd(m, b), rd(m, c));
        let (sa, sb, sc) = (asg(m, y, ra), asg(m, y, rb), asg(m, y, rc));
        stmt_case(
            m,
            CaseKind::Case,
            Check::None,
            sel,
            &[(&[k0, k1], sa), (&[k1b, k2], sb)],
            Some(sc),
        )
    });
    let l = lowered(&ex);
    assert_eq!(l.diags, Vec::new());
    assert_clean(&l);
    for s in 0..4u128 {
        for (a, b, c) in [(1u128, 2u128, 3u128), (5, 9, 14), (15, 0, 7)] {
            let want = match s {
                0 | 1 => a,
                2 => b,
                _ => c,
            };
            let got = run(&l, &[("s", s), ("a", a), ("b", b), ("c", c)])["y"];
            assert_eq!(got, want, "s={s}");
        }
    }
    // Item 2 is overlapped by item 1 for s = 1, so the hit of `b` still tests s == 2: three
    // entries, one `onehot_mux` of the hits.
    assert_eq!(count(&l, OpKind::Mux), 0, "{}", text(&l));
    assert_eq!(count(&l, OpKind::OnehotMux), 1, "{}", text(&l));
    assert_eq!(count(&l, OpKind::And), 0, "{}", text(&l));
}

/// `case*` over a 4-bit selector `s` (the input `a`) with the items `(value, x, z)` giving `a`,
/// `b`, and a default of `c`; the reference says which item an input matches.
fn wildcard_case(kind: CaseKind, items: &[(&str, &str, &str)]) -> Exchange {
    comb_module(|m, v| {
        let (a, b, c, d, y) = (v[0], v[1], v[2], v[3], v[6]);
        let sel = rd(m, a);
        let t4 = m.bits(4, false, true);
        let consts: Vec<u32> = items
            .iter()
            .map(|(val, x, z)| m.xconst(t4, val, x, z))
            .collect();
        let (rb, rc, rdd) = (rd(m, b), rd(m, c), rd(m, d));
        let (s0, s1, sdef) = (asg(m, y, rb), asg(m, y, rc), asg(m, y, rdd));
        stmt_case(
            m,
            kind,
            Check::None,
            sel,
            &[(&consts[0..1], s0), (&consts[1..2], s1)],
            Some(sdef),
        )
    })
}

/// Which of two `(value, x, z)` items an input matches in a `case` of `kind`, as a `case` of the
/// language says: the number of the first item that matches, or 2 for none.
fn matches(kind: CaseKind, items: &[(u32, u32, u32)], a: u32) -> usize {
    for (k, (val, x, z)) in items.iter().enumerate() {
        let wild = match kind {
            CaseKind::Case => 0,
            CaseKind::Casez => *z,
            CaseKind::Casex | CaseKind::Inside => x | z,
        };
        let bad = match kind {
            CaseKind::Case => x | z != 0,
            CaseKind::Casez => *x != 0,
            _ => false,
        };
        let diff = (a ^ val) & !wild & 15;
        if !bad && diff == 0 {
            return k;
        }
    }
    2
}

fn check_wildcards(kind: CaseKind, items: [(&str, &str, &str); 2]) {
    let ex = wildcard_case(kind, &items);
    let l = lowered(&ex);
    assert_eq!(l.diags, Vec::new());
    assert_clean(&l);
    let hex = |s: &str| u32::from_str_radix(s, 16).unwrap();
    let nums: Vec<(u32, u32, u32)> = items
        .iter()
        .map(|(v, x, z)| (hex(v), hex(x), hex(z)))
        .collect();
    for a in 0..16u32 {
        let (b, c, d) = (3u128, 6u128, 12u128);
        let want = [b, c, d][matches(kind, &nums, a)];
        let got = run(&l, &[("a", u128::from(a)), ("b", b), ("c", c), ("d", d)])["y"];
        assert_eq!(got, want, "{kind:?} a={a:#06b}");
    }
}

#[test]
fn casez_wildcards_mask_compare() {
    // casez (a) 4'b1??0: y = b; 4'b01?1: y = c; default y = d. The ? are z bits.
    check_wildcards(CaseKind::Casez, [("8", "0", "6"), ("5", "0", "2")]);
    // A z bit is a wildcard only in casez, and an x bit is not: an item with an x bit never
    // matches a two-state selector.
    check_wildcards(CaseKind::Casez, [("8", "2", "4"), ("5", "0", "0")]);
}

#[test]
fn casex_x_items() {
    // casex (a) 4'b1x0x: y = b; 4'bzz11: y = c; default y = d. Both x and z are wildcards.
    check_wildcards(CaseKind::Casex, [("8", "5", "0"), ("3", "0", "c")]);
    check_wildcards(CaseKind::Inside, [("8", "5", "0"), ("3", "0", "c")]);
}

#[test]
fn plain_case_x_item_never_matches() {
    // case (a) 4'b10x0: y = b; default y = d. 12.5: the item has an x bit, which a two-state
    // selector never has, so the item never matches and y is d.
    let ex = wildcard_case(CaseKind::Case, &[("8", "2", "0"), ("5", "0", "0")]);
    let l = lowered(&ex);
    assert_eq!(l.diags, Vec::new());
    assert_clean(&l);
    // The first item is dropped; the second is an ordinary compare.
    for a in 0..16u128 {
        let want = if a == 5 { 6 } else { 12 };
        assert_eq!(
            run(&l, &[("a", a), ("b", 3), ("c", 6), ("d", 12)])["y"],
            want,
            "a={a}"
        );
    }
    assert_eq!(count(&l, OpKind::Icmp), 1, "{}", text(&l));
    // A z bit in a plain case item never matches either.
    let ex = wildcard_case(CaseKind::Case, &[("8", "0", "2"), ("5", "0", "0")]);
    let l = lowered(&ex);
    assert_eq!(count(&l, OpKind::Icmp), 1, "{}", text(&l));
    // An item with an x bit in casez never matches.
    let ex = wildcard_case(CaseKind::Casez, &[("8", "2", "0"), ("5", "0", "0")]);
    let l = lowered(&ex);
    assert_eq!(count(&l, OpKind::Icmp), 1, "{}", text(&l));
}

#[test]
fn constant_item_against_a_constant_selector_is_decided_while_lowering() {
    // for (i = 0; i < 4; i++) casez (i) 2'b1z: y[i] = 1; 2'b0x: y[i] = 0; default: y[i] = b[i];
    // Both sides are constants in every iteration: the z item is a wildcard (i = 2 and 3 match),
    // the x item never matches, and no compare is made.
    let ex = comb_module(|m, v| {
        let (b, y) = (v[1], v[6]);
        let i = local_var(m, "i", 4);
        let mut all = zero(m, &[y], 4);
        let ri = rd(m, i);
        let t2 = m.bits(2, false, true);
        let (wild, never) = (m.xconst(t2, "2", "0", "1"), m.xconst(t2, "0", "1", "0"));
        let (ri1, one) = (rd(m, i), kw(m, 1, "1"));
        let l1 = bit_at(m, y, 4, ri1);
        let s_wild = m.stmt_assign(l1, one, false);
        let (ri2, zero_bit) = (rd(m, i), kw(m, 1, "0"));
        let l2 = bit_at(m, y, 4, ri2);
        let s_never = m.stmt_assign(l2, zero_bit, false);
        let (ri3, ri4) = (rd(m, i), rd(m, i));
        let l3 = bit_at(m, y, 4, ri3);
        let rb = bit_at(m, b, 4, ri4);
        let s_def = m.stmt_assign(l3, rb, false);
        let sel = {
            let ty = m.bits(2, false, false);
            m.expr(Expr::Conv {
                kind: crate::exchange::model::ConvKind::Resize,
                a: ri,
                ty,
                span: span(),
            })
        };
        let case = stmt_case(
            m,
            CaseKind::Casez,
            Check::None,
            sel,
            &[(&[wild], s_wild), (&[never], s_never)],
            Some(s_def),
        );
        all.push(for_loop(m, i, 4, "4", case));
        m.stmt_block(&all)
    });
    let l = lowered(&ex);
    assert_eq!(l.diags, Vec::new());
    assert_clean(&l);
    assert_eq!(count(&l, OpKind::Icmp), 0, "{}", text(&l));
    for b in 0..16u128 {
        // Bits 2 and 3 are set by the wildcard item; bits 0 and 1 follow b.
        assert_eq!(run(&l, &[("b", b)])["y"], 0b1100 | (b & 0b11), "b={b}");
    }
}

/// `case (s)` over four 2-bit items with the checks of the language, each giving `a`, `b`, `c`,
/// `d` to `y`.
fn four_way(kind: CaseKind, check: Check, default: bool) -> Exchange {
    comb_module(|m, v| {
        let (a, b, c, d, s, y) = (v[0], v[1], v[2], v[3], v[4], v[6]);
        let sel = rd(m, s);
        let keys: Vec<u32> = ["0", "1", "2", "3"].iter().map(|k| kw(m, 2, k)).collect();
        let vals = [a, b, c, d];
        let mut bodies = Vec::new();
        for x in vals {
            let r = rd(m, x);
            bodies.push(asg(m, y, r));
        }
        let default = if default {
            let z = kw(m, 4, "f");
            Some(asg(m, y, z))
        } else {
            None
        };
        let items: Vec<(&[u32], u32)> = (0..4).map(|k| (&keys[k..=k], bodies[k])).collect();
        stmt_case(m, kind, check, sel, &items, default)
    })
}

#[test]
fn a_unique_case_is_no_array_read_whatever_the_marks_say() {
    // A unique case is the `onehot_mux` of its hits, which is no array read.
    let opts = crate::lower::eval::OPTS;
    let ex = four_way(CaseKind::Case, Check::Unique, false);
    let l = crate::lower::lower(&ex, &opts, None).unwrap();
    let reads: Vec<_> =
        l.ir.ops_of(l.tops[0])
            .into_iter()
            .filter(|o| l.ir.op_kind(*o) == OpKind::OnehotMux)
            .collect();
    assert_eq!(reads.len(), 1, "{}", text(&l));
    assert!(!l.ir.is_array_read(reads[0]));
}

#[test]
fn unique_case_over_every_value_is_one_proved_onehot_mux() {
    // unique case over all four values: one `onehot_mux` whose select is the four compares of
    // `s` with the four constants, so the verifier proves it one-hot and notes nothing.
    let l = lowered(&four_way(CaseKind::Case, Check::Unique, false));
    assert_eq!(l.diags, Vec::new());
    assert_eq!(count(&l, OpKind::OnehotMux), 1, "{}", text(&l));
    assert_eq!(count(&l, OpKind::Mux), 0, "{}", text(&l));
    let report = verify(&l);
    assert_eq!(report.diags, Vec::new());
    assert_eq!(report.assumed.len(), 0);
    for s in 0..4u128 {
        let got = run(&l, &[("s", s), ("a", 1), ("b", 2), ("c", 4), ("d", 8)])["y"];
        assert_eq!(got, 1 << s, "s={s}");
    }
    // With a default and items that cover every value, the default is no path: the same op.
    let l = lowered(&four_way(CaseKind::Case, Check::Unique, true));
    assert_eq!(count(&l, OpKind::OnehotMux), 1, "{}", text(&l));
    assert_eq!(l.diags, Vec::new());
    for s in 0..4u128 {
        let got = run(&l, &[("s", s), ("a", 1), ("b", 2), ("c", 4), ("d", 8)])["y"];
        assert_eq!(got, 1 << s, "s={s}");
    }
}

/// `unique case (s)` over the first three of the 2-bit items of [`four_way`], giving `a`, `b`
/// and `c` to `y`, and `y = 15` as the default when `default` is set.
fn three_way_unique(default: bool) -> Exchange {
    comb_module(|m, v| {
        let (a, b, c, s, y) = (v[0], v[1], v[2], v[4], v[6]);
        let sel = rd(m, s);
        let keys: Vec<u32> = ["0", "1", "2"].iter().map(|k| kw(m, 2, k)).collect();
        let mut bodies = Vec::new();
        for x in [a, b, c] {
            let r = rd(m, x);
            bodies.push(asg(m, y, r));
        }
        let default = if default {
            let z = kw(m, 4, "f");
            Some(asg(m, y, z))
        } else {
            None
        };
        let items: Vec<(&[u32], u32)> = (0..3).map(|k| (&keys[k..=k], bodies[k])).collect();
        stmt_case(m, CaseKind::Case, Check::Unique, sel, &items, default)
    })
}

/// The output `y` of the module with every don't-care bit read as 0 and as 1.
fn y_both_ways(l: &Lowered, ins: &[(&str, u128)]) -> (u128, u128) {
    let full = full_inputs(l, ins);
    let refs: Vec<(&str, u128)> = full.iter().map(|(n, v)| (n.as_str(), *v)).collect();
    let at = |dc| eval_state(&built(l), &refs, dc, &Storage::new()).0["y"];
    (at(Dc::Zero), at(Dc::Ones))
}

#[test]
fn unique_case_without_a_default_gives_undef_where_no_item_matches() {
    // The select has one bit for each item and no entry for the paths that match none, so it
    // is not one-hot there and the op gives `undef`; the verifier assumes it (WRD0110).
    let l = lowered(&three_way_unique(false));
    assert_eq!(l.diags, Vec::new());
    assert_eq!(count(&l, OpKind::OnehotMux), 1, "{}", text(&l));
    let report = verify(&l);
    let notes: Vec<_> = report
        .diags
        .iter()
        .filter(|d| d.code().as_str() == "WRD0110")
        .collect();
    assert_eq!(notes.len(), 1, "{:?}", report.diags);
    assert_eq!(notes[0].severity(), Severity::Note);
    assert_eq!(report.assumed.len(), 1);
    let ins = [("a", 1), ("b", 2), ("c", 4)];
    for s in 0..3u128 {
        let mut v = ins.to_vec();
        v.push(("s", s));
        assert_eq!(y_both_ways(&l, &v), (1 << s, 1 << s), "s={s}");
    }
    let mut v = ins.to_vec();
    v.push(("s", 3));
    let (zero, ones) = y_both_ways(&l, &v);
    assert_ne!(zero, ones, "no item matches, so y is undef");
}

#[test]
fn unique_case_with_a_default_takes_it_where_no_item_matches() {
    // The default is one more entry, hit where no item hits: one `onehot_mux` of four entries,
    // and every value of `s` has a defined result.
    let l = lowered(&three_way_unique(true));
    assert_eq!(l.diags, Vec::new());
    assert_eq!(count(&l, OpKind::OnehotMux), 1, "{}", text(&l));
    let ins = [("a", 1), ("b", 2), ("c", 4)];
    for s in 0..4u128 {
        let mut v = ins.to_vec();
        v.push(("s", s));
        let want = if s < 3 { 1 << s } else { 15 };
        assert_eq!(y_both_ways(&l, &v), (want, want), "s={s}");
    }
}

#[test]
fn unique0_case_without_a_match_keeps_the_old_value() {
    // unique0 case (s) 0: y = a; 1: y = b; no default: when no item matches y keeps its value,
    // so it is a latch whose enable is the match, and the select has a third entry.
    let ex = comb_module(|m, v| {
        let (a, b, s, y) = (v[0], v[1], v[4], v[6]);
        let sel = rd(m, s);
        let (k0, k1) = (kw(m, 2, "0"), kw(m, 2, "1"));
        let (ra, rb) = (rd(m, a), rd(m, b));
        let (s0, s1) = (asg(m, y, ra), asg(m, y, rb));
        stmt_case(
            m,
            CaseKind::Case,
            Check::Unique0,
            sel,
            &[(&[k0], s0), (&[k1], s1)],
            None,
        )
    });
    let l = lowered(&ex);
    assert_eq!(count(&l, OpKind::OnehotMux), 2, "{}", text(&l));
    assert_eq!(count(&l, OpKind::Latch), 1, "{}", text(&l));
    assert_eq!(of(&l.diags, &RTL0204).len(), 1);
    let latch = storage(&l, OpKind::Latch);
    let mut state = Storage::new();
    state.insert(latch[0], 9);
    for s in 0..4u128 {
        let (out, _) = run_state(&l, &[("s", s), ("a", 3), ("b", 5)], &state);
        let want = match s {
            0 => 3,
            1 => 5,
            _ => 9,
        };
        assert_eq!(out["y"], want, "s={s}");
    }
}

#[test]
fn priority_case_with_distinct_labels_merges_by_hits() {
    // priority case: first match wins. The four items cover every value of the two-state
    // selector, so the last item is the else: the labels are distinct constants, so the four
    // values are one `onehot_mux` of the hits, with no mux and no and.
    let l = lowered(&four_way(CaseKind::Case, Check::Priority, true));
    assert_eq!(l.diags, Vec::new());
    assert_eq!(count(&l, OpKind::OnehotMux), 1, "{}", text(&l));
    assert_eq!(count(&l, OpKind::Mux), 0, "{}", text(&l));
    assert_eq!(count(&l, OpKind::And), 0, "{}", text(&l));
    assert_clean(&l);
    for s in 0..4u128 {
        let got = run(&l, &[("s", s), ("a", 1), ("b", 2), ("c", 4), ("d", 8)])["y"];
        assert_eq!(got, 1 << s, "s={s}");
    }
}

/// `if (en) y = a; else if (s == 1) y = b; else y = c;` with the check on the first `if`.
fn if_chain(check: Check) -> Exchange {
    comb_module(|m, v| {
        let (a, b, c, s, en, y) = (v[0], v[1], v[2], v[4], v[5], v[6]);
        let (ra, rb, rc) = (rd(m, a), rd(m, b), rd(m, c));
        let (sa, sb, sc) = (asg(m, y, ra), asg(m, y, rb), asg(m, y, rc));
        let (rs, k1) = (rd(m, s), kw(m, 2, "1"));
        let c2 = eq(m, rs, k1);
        let inner = m.stmt_if(c2, sb, Some(sc));
        let c1 = rd(m, en);
        m.stmt(Stmt::If {
            cond: c1,
            then_: sa,
            else_: Some(inner),
            check,
            span: span(),
        })
    })
}

#[test]
fn unique_if_is_onehot_mux() {
    // unique if (en) ... else if (s == 1) ... else ...: three entries, one onehot_mux.
    let l = lowered(&if_chain(Check::Unique));
    assert_eq!(l.diags, Vec::new());
    assert_eq!(count(&l, OpKind::OnehotMux), 1, "{}", text(&l));
    // The paths where en and s == 1 are both true violate unique: the select has two bits set
    // and y is undef (the owner rule), with no `and` of the later condition with the earlier's
    // negation.
    assert_eq!(count(&l, OpKind::And), 0, "{}", text(&l));
    let (zero, ones) = y_both_ways(&l, &[("en", 1), ("s", 1), ("a", 3), ("b", 5), ("c", 7)]);
    assert_ne!(zero, ones, "an overlap of unique conditions is undef");
    // The others are as the chain says.
    for en in 0..2u128 {
        for s in 0..4u128 {
            if en == 1 && s == 1 {
                continue;
            }
            let got = run(&l, &[("en", en), ("s", s), ("a", 3), ("b", 5), ("c", 7)])["y"];
            let want = if en == 1 {
                3
            } else if s == 1 {
                5
            } else {
                7
            };
            assert_eq!(got, want, "en={en} s={s}");
        }
    }
    // priority if and a plain chain are mux chains.
    for check in [Check::Priority, Check::None] {
        let l = lowered(&if_chain(check));
        assert_eq!(count(&l, OpKind::OnehotMux), 0, "{check:?}");
        assert_eq!(count(&l, OpKind::Mux), 2, "{check:?}");
        for en in 0..2u128 {
            for s in 0..4u128 {
                let got = run(&l, &[("en", en), ("s", s), ("a", 3), ("b", 5), ("c", 7)])["y"];
                let want = if en == 1 {
                    3
                } else if s == 1 {
                    5
                } else {
                    7
                };
                assert_eq!(got, want, "{check:?} en={en} s={s}");
            }
        }
    }
}

#[test]
fn blocking_then_read_sees_new_value() {
    // always_comb begin t = a; y = t + 1; end: y reads the new value of the module variable t.
    let mut b = ExBuilder::new();
    let t4 = b.bits(4, false, false);
    let mut m = b.module("t");
    let a = m.input("a", t4);
    let y = m.output("y", t4);
    let t = m.var("t", VarKind::Variable, t4);
    let ra = rd(&mut m, a);
    let s0 = asg(&mut m, t, ra);
    let (rt, one) = (rd(&mut m, t), kw(&mut m, 4, "1"));
    let sum = m.binary(BinOp::Add, rt, one);
    let s1 = asg(&mut m, y, sum);
    let body = m.stmt_block(&[s0, s1]);
    m.proc_comb(body);
    m.done();
    let l = lowered(&b.finish(&[0]));
    assert_eq!(l.diags, Vec::new());
    assert_clean(&l);
    assert_eq!(
        text(&l),
        "sc.word 1\nmodule \"t\" {\n  %0 = input \"a\" : i4\n  %1 = const 0x1 : i4\n  \
         %2 = add %0, %1 : i4\n  output \"y\" %2\n}\n"
    );
    for a in 0..16u128 {
        assert_eq!(run(&l, &[("a", a)])["y"], (a + 1) & 15);
    }
}

#[test]
fn nonblocking_reads_old_value() {
    // always_ff @(posedge clk) begin p <= q; q <= p; end: two registers, cross-connected.
    let mut b = ExBuilder::new();
    let (t4, t1) = (b.bits(4, false, false), b.bits(1, false, false));
    let mut m = b.module("t");
    let clk = m.input("clk", t1);
    let p = m.output("p", t4);
    let q = m.output("q", t4);
    let (rq, rp) = (rd(&mut m, q), rd(&mut m, p));
    let (s0, s1) = (nba(&mut m, p, rq), nba(&mut m, q, rp));
    let body = m.stmt_block(&[s0, s1]);
    let ck = rd(&mut m, clk);
    m.proc_ff(Edge::Pos, ck, body);
    m.done();
    let l = lowered(&b.finish(&[0]));
    assert_eq!(l.diags, Vec::new());
    assert_clean(&l);
    assert_eq!(count(&l, OpKind::Reg), 2);
    assert_eq!(
        text(&l),
        "sc.word 1\nmodule \"t\" {\n  %0 = input \"clk\" : i1\n  %1 = reg \"p[3:0]\" %0, %2 : i4\n  \
         %2 = reg \"q[3:0]\" %0, %1 : i4\n  output \"p\" %1\n  output \"q\" %2\n}\n"
    );
    let regs = storage(&l, OpKind::Reg);
    let mut state = Storage::new();
    state.insert(regs[0], 3);
    state.insert(regs[1], 9);
    let (out, next) = run_state(&l, &[], &state);
    assert_eq!((out["p"], out["q"]), (3, 9));
    assert_eq!((next[&regs[0]], next[&regs[1]]), (9, 3));
}

// ----- latches -----

/// `if (en) y = a;` in a procedure of `kind`.
fn incomplete(kind: ProcKind) -> Exchange {
    let mut b = ExBuilder::new();
    let (t4, t1) = (b.bits(4, false, false), b.bits(1, false, false));
    let mut m = b.module("t");
    let (a, en) = (m.input("a", t4), m.input("en", t1));
    let y = m.output("y", t4);
    let (ra, ren) = (rd(&mut m, a), rd(&mut m, en));
    let s = asg(&mut m, y, ra);
    let body = m.stmt_if(ren, s, None);
    m.proc_with(kind, Timing::Implicit, body);
    m.done();
    b.finish(&[0])
}

#[test]
fn incomplete_comb_is_latch_rtl0204() {
    let l = lowered(&incomplete(ProcKind::AlwaysComb));
    let w = of(&l.diags, &RTL0204);
    assert_eq!(w.len(), 1, "{:#?}", l.diags);
    assert_eq!(w[0].severity(), Severity::Warning);
    assert_eq!(
        w[0].message,
        "this combinational procedure does not assign bits [3:0] of `y` on every path, so they become a latch"
    );
    assert_eq!(w[0].payload["variable"], "y");
    assert_eq!(
        text(&l),
        "sc.word 1\nmodule \"t\" {\n  %0 = input \"a\" : i4\n  %1 = input \"en\" : i1\n  \
         %2 = latch \"y[3:0]\" %1, %0 : i4\n  output \"y\" %2\n}\n"
    );
    assert_clean(&l);
    let latch = storage(&l, OpKind::Latch);
    let mut state = Storage::new();
    state.insert(latch[0], 7);
    for en in 0..2u128 {
        for a in 0..16u128 {
            let (out, _) = run_state(&l, &[("a", a), ("en", en)], &state);
            assert_eq!(out["y"], if en == 1 { a } else { 7 }, "en={en} a={a}");
        }
    }
    // An `always` with an implicit list is the same.
    let l = lowered(&incomplete(ProcKind::Always));
    assert_eq!(of(&l.diags, &RTL0204).len(), 1);
}

#[test]
fn always_latch_no_warning() {
    let l = lowered(&incomplete(ProcKind::AlwaysLatch));
    assert_eq!(l.diags, Vec::new());
    assert_eq!(count(&l, OpKind::Latch), 1);
    // A range that every path assigns is plain logic in an always_latch.
    let ex = comb_module(|m, v| {
        let (a, b, en, y) = (v[0], v[1], v[5], v[6]);
        let (ra, rb, ren) = (rd(m, a), rd(m, b), rd(m, en));
        let (s0, s1) = (asg(m, y, ra), asg(m, y, rb));
        m.stmt_if(ren, s0, Some(s1))
    });
    let mut ex = ex;
    ex.modules[0].procs[0].kind = ProcKind::AlwaysLatch;
    let l = lowered(&ex);
    assert_eq!(l.diags, Vec::new());
    assert_eq!(count(&l, OpKind::Latch), 0);
    assert_eq!(count(&l, OpKind::Mux), 1);
}

#[test]
fn sensitivity_list_missing_is_rtl0208() {
    // always @(a) y = a & b;
    let build = |listed: &[&str]| {
        let mut b = ExBuilder::new();
        let t4 = b.bits(4, false, false);
        let mut m = b.module("t");
        let (a, bb) = (m.input("a", t4), m.input("b", t4));
        let y = m.output("y", t4);
        let (ra, rb) = (rd(&mut m, a), rd(&mut m, bb));
        let and = m.binary(BinOp::And, ra, rb);
        let body = asg(&mut m, y, and);
        let events: Vec<(Edge, u32)> = listed
            .iter()
            .map(|n| {
                let v = if *n == "a" { a } else { bb };
                (Edge::Any, rd(&mut m, v))
            })
            .collect();
        m.proc_events(ProcKind::Always, &events, body);
        m.done();
        b.finish(&[0])
    };
    let l = lowered(&build(&["a"]));
    let w = of(&l.diags, &RTL0208);
    assert_eq!(w.len(), 1, "{:#?}", l.diags);
    assert_eq!(w[0].severity(), Severity::Warning);
    assert_eq!(
        w[0].message,
        "the event list of this `always` does not name `b`, which the body reads; it is lowered as combinational logic"
    );
    assert_eq!(w[0].payload["missing"], serde_json::json!(["b"]));
    // The logic is the body, whatever the list says.
    assert_eq!(run(&l, &[("a", 12), ("b", 10)])["y"], 8);
    // A complete list has no warning.
    let l = lowered(&build(&["a", "b"]));
    assert_eq!(l.diags, Vec::new());
}

// ----- registers -----

/// Variables of a register module: 1-bit inputs `clk`, `rst`, `rst_n`, `en`, 4-bit input `d`,
/// 8-bit input `dw`, the 4-bit output `q`, and the outputs that the test names.
struct Ff {
    clk: u32,
    rst: u32,
    rst_n: u32,
    en: u32,
    d: u32,
    dw: u32,
    q: u32,
    extra: Vec<u32>,
}

fn ff_module(f: impl FnOnce(&mut ModBuilder<'_>, &Ff)) -> Exchange {
    ff_module_with(&[], f)
}

/// A register module with more outputs, `(name, width)`, in `Ff::extra`.
fn ff_module_with(extra: &[(&str, u32)], f: impl FnOnce(&mut ModBuilder<'_>, &Ff)) -> Exchange {
    let mut b = ExBuilder::new();
    let (t1, t4, t8) = (
        b.bits(1, false, false),
        b.bits(4, false, false),
        b.bits(8, false, false),
    );
    let types: Vec<u32> = extra
        .iter()
        .map(|(_, w)| b.bits(*w, false, false))
        .collect();
    let mut m = b.module("t");
    let mut v = Ff {
        clk: m.input("clk", t1),
        rst: m.input("rst", t1),
        rst_n: m.input("rst_n", t1),
        en: m.input("en", t1),
        d: m.input("d", t4),
        dw: m.input("dw", t8),
        q: 0,
        extra: Vec::new(),
    };
    v.q = m.output("q", t4);
    for ((n, _), t) in extra.iter().zip(types) {
        v.extra.push(m.output(n, t));
    }
    f(&mut m, &v);
    m.done();
    b.finish(&[0])
}

/// `always_ff @(posedge clk or <edge> <rst>) if (<cond>) <reset> else <next>`.
fn async_ff(
    edge: Edge,
    rst_is_n: bool,
    cond: impl FnOnce(&mut ModBuilder<'_>, u32) -> u32,
    reset: impl FnOnce(&mut ModBuilder<'_>, &Ff) -> u32,
    next: impl FnOnce(&mut ModBuilder<'_>, &Ff) -> u32,
) -> Exchange {
    ff_module(|m, v| {
        let sig = if rst_is_n { v.rst_n } else { v.rst };
        let c = cond(m, sig);
        let (r, n) = (reset(m, v), next(m, v));
        let body = m.stmt_if(c, r, Some(n));
        let (ck, rs) = (rd(m, v.clk), rd(m, sig));
        m.proc_events(ProcKind::AlwaysFf, &[(Edge::Pos, ck), (edge, rs)], body);
    })
}

fn not_of(m: &mut ModBuilder<'_>, v: u32) -> u32 {
    let r = rd(m, v);
    m.unary(UnaryOp::Lnot, r)
}

fn plain_of(m: &mut ModBuilder<'_>, v: u32) -> u32 {
    rd(m, v)
}

fn q_reset_zero(m: &mut ModBuilder<'_>, v: &Ff) -> u32 {
    let z = kw(m, 4, "0");
    nba(m, v.q, z)
}

fn q_next_d(m: &mut ModBuilder<'_>, v: &Ff) -> u32 {
    let r = rd(m, v.d);
    nba(m, v.q, r)
}

#[test]
fn async_reset_active_low() {
    // always_ff @(posedge clk or negedge rst_n) if (!rst_n) q <= 0; else q <= d;
    let ex = async_ff(Edge::Neg, true, not_of, q_reset_zero, q_next_d);
    let l = lowered(&ex);
    assert_eq!(l.diags, Vec::new());
    assert_clean(&l);
    assert_eq!(
        text(&l),
        "sc.word 1\nmodule \"t\" {\n  %0 = input \"clk\" : i1\n  %1 = input \"rst\" : i1\n  \
         %2 = input \"rst_n\" : i1\n  %3 = input \"en\" : i1\n  %4 = input \"d\" : i4\n  \
         %5 = input \"dw\" : i8\n  %6 = const 0x0 : i4\n  %7 = not %2 : i1\n  \
         %8 = reg \"q[3:0]\" %0, %4 rst async %7, %6 : i4\n  output \"q\" %8\n}\n"
    );

    // The reset is asynchronous: the output shows the reset value at once, and the edge keeps it.
    let regs = storage(&l, OpKind::Reg);
    assert_eq!(regs.len(), 1);
    for q in [0u128, 7, 15] {
        let mut state = Storage::new();
        state.insert(regs[0], q);
        for d in [0u128, 5, 15] {
            let (out, next) = run_state(&l, &[("rst_n", 1), ("d", d)], &state);
            assert_eq!((out["q"], next[&regs[0]]), (q, d), "run q={q} d={d}");
            let (out, next) = run_state(&l, &[("rst_n", 0), ("d", d)], &state);
            assert_eq!((out["q"], next[&regs[0]]), (0, 0), "reset q={q} d={d}");
        }
    }
}

#[test]
fn async_reset_active_high() {
    // always_ff @(posedge clk or posedge rst) if (rst) q <= 0; else q <= d;
    let ex = async_ff(Edge::Pos, false, plain_of, q_reset_zero, q_next_d);
    let l = lowered(&ex);
    assert_eq!(l.diags, Vec::new());
    assert_clean(&l);
    // The reset signal is `rst` itself: no `not`.
    assert_eq!(count(&l, OpKind::Not), 0, "{}", text(&l));
    assert_eq!(
        text(&l),
        "sc.word 1\nmodule \"t\" {\n  %0 = input \"clk\" : i1\n  %1 = input \"rst\" : i1\n  \
         %2 = input \"rst_n\" : i1\n  %3 = input \"en\" : i1\n  %4 = input \"d\" : i4\n  \
         %5 = input \"dw\" : i8\n  %6 = const 0x0 : i4\n  \
         %7 = reg \"q[3:0]\" %0, %4 rst async %1, %6 : i4\n  output \"q\" %7\n}\n"
    );
    // `rst == 1` is the same test.
    let ex = async_ff(
        Edge::Pos,
        false,
        |m, v| {
            let (r, one) = (rd(m, v), kw(m, 1, "1"));
            eq(m, r, one)
        },
        q_reset_zero,
        q_next_d,
    );
    assert_eq!(count(&lowered(&ex), OpKind::Reg), 1);
    // `rst_n == 0` is `!rst_n`.
    let ex = async_ff(
        Edge::Neg,
        true,
        |m, v| {
            let (r, zero) = (rd(m, v), kw(m, 1, "0"));
            eq(m, r, zero)
        },
        q_reset_zero,
        q_next_d,
    );
    assert_eq!(count(&lowered(&ex), OpKind::Not), 1);
}

#[test]
fn partial_reset_branch_holds() {
    // always_ff @(posedge clk or negedge rst_n)
    //   if (!rst_n) q <= 0; else begin q <= d; q2 <= q; end
    // q2 has no reset: it holds while the reset is active, d = mux(rst_active, q2, q).
    let ex = ff_module_with(&[("q2", 4)], |m, v| {
        let c = not_of(m, v.rst_n);
        let r = q_reset_zero(m, v);
        let (s0, rq) = (q_next_d(m, v), rd(m, v.q));
        let s1 = nba(m, v.extra[0], rq);
        let e = m.stmt_block(&[s0, s1]);
        let body = m.stmt_if(c, r, Some(e));
        let (ck, rn) = (rd(m, v.clk), rd(m, v.rst_n));
        m.proc_events(
            ProcKind::AlwaysFf,
            &[(Edge::Pos, ck), (Edge::Neg, rn)],
            body,
        );
    });
    let l = lowered(&ex);
    assert_eq!(l.diags, Vec::new());
    assert_clean(&l);
    assert_eq!(count(&l, OpKind::Reg), 2);
    assert_eq!(count(&l, OpKind::Mux), 1, "{}", text(&l));
    let t = text(&l);
    assert_eq!(t.matches("rst async").count(), 1, "{t}");
    let regs = storage(&l, OpKind::Reg);
    // regs[0] is q (reset), regs[1] is q2.
    let mut state = Storage::new();
    state.insert(regs[0], 3);
    state.insert(regs[1], 5);
    let (_, next) = run_state(&l, &[("rst_n", 0), ("d", 9)], &state);
    assert_eq!((next[&regs[0]], next[&regs[1]]), (0, 5), "held while reset");
    let (_, next) = run_state(&l, &[("rst_n", 1), ("d", 9)], &state);
    assert_eq!((next[&regs[0]], next[&regs[1]]), (9, 3), "q2 takes q");
}

#[test]
fn partial_range_reset() {
    // if (!rst_n) qw[3:0] <= 0; else qw <= dw; two registers, one with reset; the upper half
    // holds while the reset is active.
    let ex = ff_module_with(&[("qw", 8)], |m, v| {
        let c = not_of(m, v.rst_n);
        let (qw, dw) = (v.extra[0], v.dw);
        let lo = part(m, qw, 8, 3, 0);
        let z = kw(m, 4, "0");
        let r = m.stmt_assign(lo, z, true);
        let rdw = rd(m, dw);
        let n = nba(m, qw, rdw);
        let body = m.stmt_if(c, r, Some(n));
        let (ck, rn) = (rd(m, v.clk), rd(m, v.rst_n));
        m.proc_events(
            ProcKind::AlwaysFf,
            &[(Edge::Pos, ck), (Edge::Neg, rn)],
            body,
        );
        // `q` is unused here; drive it so that it has a driver.
        let (z4, rq) = (kw(m, 4, "0"), rd(m, v.q));
        m.assign(rq, z4);
    });
    let l = lowered(&ex);
    assert_clean(&l);
    assert_eq!(count(&l, OpKind::Reg), 2, "{}", text(&l));
    assert_eq!(text(&l).matches("rst async").count(), 1);
    let regs = storage(&l, OpKind::Reg);
    let mut state = Storage::new();
    // The low register is first (bits 3 to 0).
    state.insert(regs[0], 0x5);
    state.insert(regs[1], 0xa);
    let (out, next) = run_state(&l, &[("rst_n", 0), ("dw", 0x3c)], &state);
    assert_eq!(out["qw"], 0xa0, "the low half shows its reset value");
    assert_eq!((next[&regs[0]], next[&regs[1]]), (0, 0xa));
    let (out, next) = run_state(&l, &[("rst_n", 1), ("dw", 0x3c)], &state);
    assert_eq!(out["qw"], 0xa5);
    assert_eq!((next[&regs[0]], next[&regs[1]]), (0xc, 0x3));
}

#[test]
fn reset_polarity_mismatch_is_rtl0220() {
    // negedge rst_n tested as `if (rst_n)`.
    let ex = async_ff(Edge::Neg, true, plain_of, q_reset_zero, q_next_d);
    let d = one_error(&ex);
    assert_eq!(d.code(), RTL0220);
    assert_eq!(
        d.message,
        "the outer `if` tests it high, and the event is `negedge` on `rst_n`, which needs the test `!rst_n` (low is the reset level)"
    );
    // posedge rst tested as `if (!rst)`.
    let ex = async_ff(Edge::Pos, false, not_of, q_reset_zero, q_next_d);
    let d = one_error(&ex);
    assert_eq!(d.code(), RTL0220);
    assert_eq!(
        d.message,
        "the outer `if` tests it low, and the event is `posedge` on `rst`, which needs the test `rst` (high is the reset level)"
    );
    // A test that is not a plain test of the signal.
    let ex = ff_module(|m, v| {
        let (rn, en) = (not_of(m, v.rst_n), rd(m, v.en));
        let c = m.binary(BinOp::Land, rn, en);
        let r = q_reset_zero(m, v);
        let n = q_next_d(m, v);
        let body = m.stmt_if(c, r, Some(n));
        let (ck, rn) = (rd(m, v.clk), rd(m, v.rst_n));
        m.proc_events(
            ProcKind::AlwaysFf,
            &[(Edge::Pos, ck), (Edge::Neg, rn)],
            body,
        );
    });
    let d = one_error(&ex);
    assert_eq!(d.code(), RTL0220);
    assert!(
        d.message
            .contains("does not test it as a plain one-bit signal"),
        "{}",
        d.message
    );
    // Neither event is tested: either could be the clock.
    let ex = ff_module(|m, v| {
        let n = q_next_d(m, v);
        let (ck, rn) = (rd(m, v.clk), rd(m, v.rst_n));
        m.proc_events(ProcKind::AlwaysFf, &[(Edge::Pos, ck), (Edge::Neg, rn)], n);
    });
    let d = one_error(&ex);
    assert_eq!(d.code(), RTL0241);
    assert_eq!(
        d.message,
        "the outer `if` tests none of the events (`clk`, `rst_n`) as a reset, so either could be the clock"
    );
}

#[test]
fn compound_assignment_in_reset_reads_the_register_and_is_rtl0206() {
    // if (!rst_n) q += 1; the value reads q, which is no constant.
    let ex = async_ff(
        Edge::Neg,
        true,
        not_of,
        |m, v| {
            let lhs = rd(m, v.q);
            let one = kw(m, 4, "1");
            let ty = m.ty_of(lhs);
            let e = m.expr(Expr::Assign {
                lhs,
                rhs: one,
                nonblocking: true,
                op: Some(BinOp::Add),
                ty,
                span: span(),
            });
            m.stmt(Stmt::Expr { e, span: span() })
        },
        q_next_d,
    );
    let d = one_error(&ex);
    assert_eq!(d.code(), RTL0206);
    assert_eq!(
        d.message,
        "the reset branch assigns bits [3:0] of `q` a value that is not a constant"
    );
}

#[test]
fn always_without_event_is_rtl0218() {
    let ex = ff_module(|m, v| {
        let body = q_next_d(m, v);
        m.proc_with(ProcKind::Always, Timing::None, body);
    });
    let d = one_error(&ex);
    assert_eq!(d.code(), RTL0218);
    assert_eq!(
        d.message,
        "this `always` has no event control at the top; its body holds its own timing controls"
    );
}

#[test]
fn mixed_events_is_rtl0219() {
    // always @(posedge clk or en): an edge event and a plain one.
    let ex = ff_module(|m, v| {
        let body = q_next_d(m, v);
        let (ck, en) = (rd(m, v.clk), rd(m, v.en));
        m.proc_events(ProcKind::Always, &[(Edge::Pos, ck), (Edge::Any, en)], body);
    });
    let d = one_error(&ex);
    assert_eq!(d.code(), RTL0219);
    assert_eq!(
        d.message,
        "the event list of this `always` mixes edge events with events that have no edge; a register has one clock and, if any, one asynchronous control, all with `posedge` or `negedge`"
    );
    // always_ff @(edge clk): the event has no edge of its own.
    let ex = ff_module(|m, v| {
        let body = q_next_d(m, v);
        let ck = rd(m, v.clk);
        m.proc_events(ProcKind::AlwaysFf, &[(Edge::Any, ck)], body);
    });
    let d = one_error(&ex);
    assert_eq!(d.code(), RTL0219);
    assert_eq!(
        d.message,
        "the event list mixes edge events with the event on `clk`, which has no edge; a register has one clock and, if any, one asynchronous control, all with `posedge` or `negedge`"
    );
}

#[test]
fn edge_event_on_a_clock() {
    // The `edge` keyword and a plain event give `Edge::Any`; in an always_ff the clock needs an
    // edge, so both are RTL0219, and the message names the signal.
    let ex = ff_module(|m, v| {
        let body = q_next_d(m, v);
        let (ck, rn) = (rd(m, v.clk), rd(m, v.rst_n));
        m.proc_events(
            ProcKind::AlwaysFf,
            &[(Edge::Pos, ck), (Edge::Any, rn)],
            body,
        );
    });
    let d = one_error(&ex);
    assert_eq!(d.code(), RTL0219);
    assert!(
        d.message.contains("`rst_n`, which has no edge"),
        "{}",
        d.message
    );
}

#[test]
fn two_async_controls_is_rtl0205() {
    // always_ff @(posedge clk or negedge rst_n or posedge rst)
    let ex = ff_module(|m, v| {
        let c = not_of(m, v.rst_n);
        let r = q_reset_zero(m, v);
        let n = q_next_d(m, v);
        let body = m.stmt_if(c, r, Some(n));
        let (ck, rn, rs) = (rd(m, v.clk), rd(m, v.rst_n), rd(m, v.rst));
        m.proc_events(
            ProcKind::AlwaysFf,
            &[(Edge::Pos, ck), (Edge::Neg, rn), (Edge::Pos, rs)],
            body,
        );
    });
    let d = one_error(&ex);
    assert_eq!(d.code(), RTL0205);
    assert_eq!(
        d.message,
        "the event list has 3 events (`clk`, `rst_n`, `rst`): one clock and 2 asynchronous controls; a register has one asynchronous control"
    );
}

#[test]
fn async_value_not_const_is_rtl0206() {
    // if (!rst_n) q <= d; else q <= d;
    let ex = async_ff(
        Edge::Neg,
        true,
        not_of,
        |m, v| {
            let r = rd(m, v.d);
            nba(m, v.q, r)
        },
        q_next_d,
    );
    let d = one_error(&ex);
    assert_eq!(d.code(), RTL0206);
    assert_eq!(
        d.message,
        "the reset branch assigns bits [3:0] of `q` a value that is not a constant"
    );
}

#[test]
fn no_clock_is_rtl0207() {
    // always_ff @(posedge rst or negedge rst_n) if (!rst_n) ... else if (rst) ...: both events
    // are tested, so none is the clock.
    let ex = ff_module(|m, v| {
        let c0 = not_of(m, v.rst_n);
        let r = q_reset_zero(m, v);
        let c1 = rd(m, v.rst);
        let z = kw(m, 4, "1");
        let s1 = nba(m, v.q, z);
        let inner = m.stmt_if(c1, s1, None);
        let body = m.stmt_if(c0, r, Some(inner));
        let (rs, rn) = (rd(m, v.rst), rd(m, v.rst_n));
        m.proc_events(
            ProcKind::AlwaysFf,
            &[(Edge::Pos, rs), (Edge::Neg, rn)],
            body,
        );
    });
    let d = one_error(&ex);
    assert_eq!(d.code(), RTL0207);
    assert_eq!(
        d.message,
        "every event (`rst`, `rst_n`) is tested by the outer `if`, so none is the clock"
    );
    // An always_ff without an event list has no clock.
    let ex = ff_module(|m, v| {
        let body = q_next_d(m, v);
        m.proc_with(ProcKind::AlwaysFf, Timing::None, body);
    });
    let d = one_error(&ex);
    assert_eq!(d.code(), RTL0243);
    assert_eq!(
        d.message,
        "this `always_ff` has no event list, so it has no clock"
    );
}

#[test]
fn negedge_clock_is_not_on_clock() {
    // always_ff @(negedge clk) q <= d;
    let ex = ff_module(|m, v| {
        let body = q_next_d(m, v);
        let ck = rd(m, v.clk);
        m.proc_ff(Edge::Neg, ck, body);
    });
    let l = lowered(&ex);
    assert_eq!(l.diags, Vec::new());
    assert_clean(&l);
    assert_eq!(
        text(&l),
        "sc.word 1\nmodule \"t\" {\n  %0 = input \"clk\" : i1\n  %1 = input \"rst\" : i1\n  \
         %2 = input \"rst_n\" : i1\n  %3 = input \"en\" : i1\n  %4 = input \"d\" : i4\n  \
         %5 = input \"dw\" : i8\n  %6 = not %0 : i1\n  %7 = reg \"q[3:0]\" %6, %4 : i4\n  \
         output \"q\" %7\n}\n"
    );
}

#[test]
fn sync_reset_stays_mux() {
    // always_ff @(posedge clk) if (rst) q <= 0; else q <= d; the reset is a mux in front of d.
    let ex = ff_module(|m, v| {
        let c = rd(m, v.rst);
        let r = q_reset_zero(m, v);
        let n = q_next_d(m, v);
        let body = m.stmt_if(c, r, Some(n));
        let ck = rd(m, v.clk);
        m.proc_ff(Edge::Pos, ck, body);
    });
    let l = lowered(&ex);
    assert_eq!(l.diags, Vec::new());
    assert_clean(&l);
    assert_eq!(count(&l, OpKind::Mux), 1);
    assert!(!text(&l).contains("rst sync") && !text(&l).contains("rst async"));
    let regs = storage(&l, OpKind::Reg);
    let mut state = Storage::new();
    state.insert(regs[0], 7);
    let (_, next) = run_state(&l, &[("rst", 1), ("d", 9)], &state);
    assert_eq!(next[&regs[0]], 0);
    let (_, next) = run_state(&l, &[("rst", 0), ("d", 9)], &state);
    assert_eq!(next[&regs[0]], 9);
}

#[test]
fn enable_without_else_holds_the_register() {
    // always_ff @(posedge clk) if (en) q <= d;
    let ex = ff_module(|m, v| {
        let (en, r) = (rd(m, v.en), q_next_d(m, v));
        let body = m.stmt_if(en, r, None);
        let ck = rd(m, v.clk);
        m.proc_ff(Edge::Pos, ck, body);
    });
    let l = lowered(&ex);
    assert_eq!(l.diags, Vec::new());
    assert_clean(&l);
    assert_eq!(count(&l, OpKind::Mux), 1);
    let regs = storage(&l, OpKind::Reg);
    let mut state = Storage::new();
    state.insert(regs[0], 7);
    let (_, next) = run_state(&l, &[("en", 1), ("d", 9)], &state);
    assert_eq!(next[&regs[0]], 9);
    let (_, next) = run_state(&l, &[("en", 0), ("d", 9)], &state);
    assert_eq!(next[&regs[0]], 7);
}

#[test]
fn register_init_is_rtl0215() {
    // logic [3:0] q = 4'd5, r = 4'd6; always_ff @(posedge clk) begin q <= d; r <= d; end
    let mut b = ExBuilder::new();
    let (t1, t4) = (b.bits(1, false, false), b.bits(4, false, false));
    let mut m = b.module("t");
    let (clk, d) = (m.input("clk", t1), m.input("d", t4));
    let (oq, or) = (m.output("oq", t4), m.output("or", t4));
    let q = m.var("q", VarKind::Variable, t4);
    let r = m.var("r", VarKind::Variable, t4);
    let (k5, k6) = (kw(&mut m, 4, "5"), kw(&mut m, 4, "6"));
    m.set_init(q, k5);
    m.set_init(r, k6);
    let (d0, d1) = (rd(&mut m, d), rd(&mut m, d));
    let (s0, s1) = (nba(&mut m, q, d0), nba(&mut m, r, d1));
    let body = m.stmt_block(&[s0, s1]);
    let ck = rd(&mut m, clk);
    m.proc_ff(Edge::Pos, ck, body);
    for (o, v) in [(oq, q), (or, r)] {
        let (l, x) = (rd(&mut m, o), rd(&mut m, v));
        m.assign(l, x);
    }
    m.done();
    let l = lowered(&b.finish(&[0]));
    let n = of(&l.diags, &RTL0215);
    assert_eq!(n.len(), 1, "{:#?}", l.diags);
    assert_eq!(n[0].severity(), Severity::Note);
    assert_eq!(
        n[0].message,
        "the initial value of `q`, `r` is ignored: a register without reset starts unknown in the netlist"
    );
    assert_eq!(n[0].payload["variables"], serde_json::json!(["q", "r"]));
    // The registers have no reset and do not start at the initial value.
    assert_eq!(count(&l, OpKind::Reg), 2);
    assert!(!text(&l).contains("rst"));
    assert_clean(&l);
}

// ----- loops -----

fn limit(n: u64) -> LowerOptions {
    LowerOptions {
        array_warn_bits: 4096,
        unroll_limit: n,
        array_marks: true,
        array_min_rows: 16,
    }
}

/// `c[i]` of the 9-bit variable `c`, with the index `i + delta`.
fn c_bit(m: &mut ModBuilder<'_>, c: u32, w: u32, i: u32, delta: u32) -> u32 {
    let base = m.refv(c);
    let ri = m.refv(i);
    let idx = if delta == 0 {
        ri
    } else {
        let k = kw(m, 8, &format!("{delta:x}"));
        m.binary(BinOp::Add, ri, k)
    };
    let ty = m.bits(1, false, false);
    m.expr(Expr::Index {
        base,
        index: idx,
        left: i32::try_from(w - 1).unwrap(),
        right: 0,
        elem: 1,
        ty,
        span: span(),
    })
}

/// `c[0] = cin; for (i = 0; i < 8; i++) c[i + 1] = c[i] ^ a[i]; y = c;` in an `always_comb`.
fn carry_chain() -> Exchange {
    let mut b = ExBuilder::new();
    let (t1, t8, t9) = (
        b.bits(1, false, false),
        b.bits(8, false, false),
        b.bits(9, false, false),
    );
    let mut m = b.module("t");
    let a = m.input("a", t8);
    let cin = m.input("cin", t1);
    let y = m.output("y", t9);
    let c = m.var("c", VarKind::Variable, t9);
    let i = m.var("i", VarKind::Local, t8);
    let l0 = bit(&mut m, c, 9, 0);
    let rc = rd(&mut m, cin);
    let s0 = m.stmt_assign(l0, rc, false);
    let lhs = c_bit(&mut m, c, 9, i, 1);
    let (p, q) = (c_bit(&mut m, c, 9, i, 0), c_bit(&mut m, a, 8, i, 0));
    let x = m.binary(BinOp::Xor, p, q);
    let body = m.stmt_assign(lhs, x, false);
    let lp = for_loop(&mut m, i, 8, "8", body);
    let rcc = rd(&mut m, c);
    let sy = asg(&mut m, y, rcc);
    let all = m.stmt_block(&[s0, lp, sy]);
    m.proc_comb(all);
    m.done();
    b.finish(&[0])
}

#[test]
fn for_loop_unrolls() {
    let l = lowered(&carry_chain());
    assert_eq!(l.diags, Vec::new());
    // Every select of the unrolled loop is a constant window: no shift, and no false cycle.
    assert_clean(&l);
    assert_eq!(
        count(&l, OpKind::ShrU) + count(&l, OpKind::Shl),
        0,
        "{}",
        text(&l)
    );
    assert_eq!(count(&l, OpKind::Xor), 8, "{}", text(&l));
    assert_eq!(
        text(&l),
        "sc.word 1\nmodule \"t\" {\n  %0 = input \"a\" : i8\n  %1 = input \"cin\" : i1\n  \
         %2 = extract %0, 0 : i1\n  %3 = xor %1, %2 : i1\n  %4 = extract %0, 1 : i1\n  \
         %5 = xor %3, %4 : i1\n  %6 = extract %0, 2 : i1\n  %7 = xor %5, %6 : i1\n  \
         %8 = extract %0, 3 : i1\n  %9 = xor %7, %8 : i1\n  %10 = extract %0, 4 : i1\n  \
         %11 = xor %9, %10 : i1\n  %12 = extract %0, 5 : i1\n  %13 = xor %11, %12 : i1\n  \
         %14 = extract %0, 6 : i1\n  %15 = xor %13, %14 : i1\n  %16 = extract %0, 7 : i1\n  \
         %17 = xor %15, %16 : i1\n  %18 = concat %17, %15, %13, %11, %9, %7, %5, %3, %1 : i9\n  \
         output \"y\" %18\n}\n"
    );
    for a in 0..256u128 {
        for cin in 0..2u128 {
            let mut c = cin;
            for i in 0..8 {
                c |= (((c >> i) & 1) ^ ((a >> i) & 1)) << (i + 1);
            }
            assert_eq!(
                run(&l, &[("a", a), ("cin", cin)])["y"],
                c,
                "a={a:#x} cin={cin}"
            );
        }
    }
}

/// `y = 0; for (i = 0; i < n; i++) y = y + a;`
fn loop_sum(n: &str) -> Exchange {
    comb_module(|m, v| {
        let (a, y) = (v[0], v[6]);
        let i = local_var(m, "i", 8);
        let z = kw(m, 4, "0");
        let s0 = asg(m, y, z);
        let (ry, ra) = (rd(m, y), rd(m, a));
        let sum = m.binary(BinOp::Add, ry, ra);
        let body = asg(m, y, sum);
        let lp = for_loop(m, i, 8, n, body);
        m.stmt_block(&[s0, lp])
    })
}

/// A local variable of `w` bits.
fn local_var(m: &mut ModBuilder<'_>, name: &str, w: u32) -> u32 {
    let t = m.bits(w, false, false);
    m.var(name, VarKind::Local, t)
}

/// Two nested loops of `n` by `k` iterations, each adding 1 to `y`.
fn nested_loops(n: &str, k: &str) -> Exchange {
    comb_module(|m, v| {
        let y = v[6];
        let (i, j) = (local_var(m, "i", 8), local_var(m, "j", 8));
        let z = kw(m, 4, "0");
        let s0 = asg(m, y, z);
        let (ry, one) = (rd(m, y), kw(m, 4, "1"));
        let sum = m.binary(BinOp::Add, ry, one);
        let body = asg(m, y, sum);
        let inner = for_loop(m, j, 8, k, body);
        let outer = for_loop(m, i, 8, n, inner);
        m.stmt_block(&[s0, outer])
    })
}

#[test]
fn loop_limit_is_rtl0209() {
    // A loop of 4 iterations is at the limit of 4.
    let l = lowered_with(&loop_sum("4"), &limit(4));
    for a in 0..16u128 {
        assert_eq!(run(&l, &[("a", a)])["y"], (4 * a) & 15);
    }
    // A loop of 5 is over it.
    let d = errors_with(&loop_sum("5"), &limit(4));
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0].code(), RTL0209);
    assert_eq!(
        d[0].message,
        "the procedure unrolls more than 4 loop iterations (`frontend.unroll_limit`); this iteration adds 1 to 4"
    );
    // Nested loops count every inner iteration: 3 outer and 3 x 2 inner make 9.
    let d = errors_with(&nested_loops("3", "2"), &limit(5));
    assert_eq!(d[0].code(), RTL0209);
    assert_eq!(d.len(), 1, "{d:#?}");
    let d = errors_with(&nested_loops("3", "2"), &limit(8));
    assert_eq!(d[0].code(), RTL0209);
    let l = lowered_with(&nested_loops("3", "2"), &limit(9));
    assert_eq!(run(&l, &[])["y"], 6);
    // The default limit is 65536.
    let l = lowered(&loop_sum("c8"));
    assert_eq!(run(&l, &[("a", 1)])["y"], 200 % 16);
}

#[test]
fn deep_if_chain_no_stack_overflow() {
    // 10 000 nested ifs: neither the walk nor the merges recurse on the nesting.
    let ex = comb_module(|m, v| {
        let (a, en, y) = (v[0], v[5], v[6]);
        let ra = rd(m, a);
        let mut s = asg(m, y, ra);
        for _ in 0..10_000 {
            let c = rd(m, en);
            s = m.stmt_if(c, s, None);
        }
        s
    });
    let l = lowered(&ex);
    assert_eq!(of(&l.diags, &RTL0204).len(), 1);
    assert_eq!(count(&l, OpKind::Latch), 1);
    assert_clean(&l);
    let latch = storage(&l, OpKind::Latch);
    let mut state = Storage::new();
    state.insert(latch[0], 5);
    assert_eq!(run_state(&l, &[("a", 9), ("en", 1)], &state).0["y"], 9);
    assert_eq!(run_state(&l, &[("a", 9), ("en", 0)], &state).0["y"], 5);
}

#[test]
fn non_constant_bound_is_rtl0210() {
    // for (i = 0; i < b; i++) over a 4-bit i and a 4-bit input b: the bound has no static
    // maximum below the width of the compare.
    let ex = comb_module(|m, v| {
        let (b, y) = (v[1], v[6]);
        let i = local_var(m, "i", 4);
        let zero = kw(m, 4, "0");
        let init = asg(m, i, zero);
        let (ri, rb) = (rd(m, i), rd(m, b));
        let cond = m.binary(BinOp::Lt, ri, rb);
        let step = inc(m, i, 4);
        let z = kw(m, 4, "0");
        let body = asg(m, y, z);
        m.stmt(Stmt::For {
            init: vec![init],
            cond: Some(cond),
            step: vec![step],
            body,
            span: span(),
        })
    });
    let d = one_error(&ex);
    assert_eq!(d.code(), RTL0210);
    assert_eq!(
        d.message,
        "the condition of this `for` loop is not a constant after constant propagation"
    );
    // A while loop on an input, and a repeat with an input count.
    let ex = comb_module(|m, v| {
        let (en, y) = (v[5], v[6]);
        let cond = rd(m, en);
        let z = kw(m, 4, "0");
        let body = asg(m, y, z);
        m.stmt(Stmt::While {
            cond,
            body,
            span: span(),
        })
    });
    let d = one_error(&ex);
    assert_eq!(d.code(), RTL0210);
    assert_eq!(
        d.message,
        "the condition of this `while` loop is not a constant after constant propagation"
    );
    let ex = comb_module(|m, v| {
        let (b, y) = (v[1], v[6]);
        let count = rd(m, b);
        let z = kw(m, 4, "0");
        let body = asg(m, y, z);
        m.stmt(Stmt::Repeat {
            count,
            body,
            span: span(),
        })
    });
    let d = one_error(&ex);
    assert_eq!(d.code(), RTL0210);
    assert_eq!(
        d.message,
        "the count of this `repeat` loop is not a constant after constant propagation"
    );
}

/// `y = y + a` as the body of a loop, after `y = 0`, and `y = trunc(i)` after it.
fn bounded_by_input(after: bool, accumulate: bool, limit_ones: bool) -> Exchange {
    comb_module(|m, v| {
        let (a, b, y) = (v[0], v[1], v[6]);
        let t8 = m.bits(8, false, false);
        let t4 = m.bits(4, false, false);
        let i = m.var("i", VarKind::Local, t8);
        let zero4 = kw(m, 4, "0");
        let s0 = asg(m, y, zero4);
        let zero = kw(m, 8, "0");
        let init = asg(m, i, zero);
        let (ri, rb) = (rd(m, i), rd(m, b));
        let wide = m.expr(Expr::Conv {
            kind: crate::exchange::model::ConvKind::Resize,
            a: rb,
            ty: t8,
            span: span(),
        });
        let cond = m.binary(BinOp::Lt, ri, wide);
        let step = inc(m, i, 8);
        let body = if accumulate {
            let (ry, ra) = (rd(m, y), rd(m, a));
            let sum = m.binary(BinOp::Add, ry, ra);
            asg(m, y, sum)
        } else if limit_ones {
            let one = kw(m, 4, "1");
            asg(m, y, one)
        } else {
            m.stmt(Stmt::Empty { span: span() })
        };
        let lp = m.stmt(Stmt::For {
            init: vec![init],
            cond: Some(cond),
            step: vec![step],
            body,
            span: span(),
        });
        let mut all = vec![s0, lp];
        if after {
            let ri2 = rd(m, i);
            let cut = m.expr(Expr::Conv {
                kind: crate::exchange::model::ConvKind::Resize,
                a: ri2,
                ty: t4,
                span: span(),
            });
            all.push(asg(m, y, cut));
        }
        m.stmt_block(&all)
    })
}

#[test]
fn loop_bounded_by_a_narrow_input_unrolls_to_its_maximum() {
    // for (i = 0; i < b; i++) y = y + a; with a 4-bit input b widened to the 8-bit i: the loop
    // runs b times, and the 15 unrolled iterations past the dynamic bound do nothing.
    let l = lowered(&bounded_by_input(false, true, false));
    assert_eq!(l.diags, Vec::new());
    assert_clean(&l);
    for a in 0..16u128 {
        for b in 0..16u128 {
            assert_eq!(
                run(&l, &[("a", a), ("b", b)])["y"],
                (a * b) & 15,
                "a={a} b={b}"
            );
        }
    }
    // The loop variable after the loop is the dynamic bound, not the static maximum.
    let l = lowered(&bounded_by_input(true, false, false));
    assert_eq!(l.diags, Vec::new());
    assert_clean(&l);
    for b in 0..16u128 {
        assert_eq!(run(&l, &[("b", b)])["y"], b, "b={b}");
    }
}

#[test]
fn bounded_loop_counts_its_static_iterations_against_the_limit() {
    // The maximum of a 4-bit bound is 15, so the body is unrolled 15 times.
    let ex = bounded_by_input(false, false, true);
    let l = lowered_with(&ex, &limit(15));
    assert_eq!(l.diags, Vec::new());
    for b in 0..16u128 {
        assert_eq!(run(&l, &[("b", b)])["y"], u128::from(b > 0), "b={b}");
    }
    let d = errors_with(&ex, &limit(14));
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0].code(), RTL0209);
    assert_eq!(
        d[0].message,
        "the procedure unrolls more than 14 loop iterations (`frontend.unroll_limit`); this iteration adds 1 to 14"
    );
}

#[test]
fn loop_with_a_constant_and_a_data_dependent_conjunct() {
    // for (i = 3; i >= 0 && done == 0; i--) if (a[i]) done = 1; y = i;
    // with a signed 8-bit i: the loop ends at the first set bit from the top, and i keeps the
    // value of that path (one below the set bit, -1 when none is set).
    let ex = comb_module(|m, v| {
        let (a, y) = (v[0], v[6]);
        let t8s = m.bits(8, true, false);
        let t4 = m.bits(4, false, false);
        let i = m.var("i", VarKind::Local, t8s);
        let done = local_var(m, "done", 1);
        let z1 = kw(m, 1, "0");
        let s_done = asg(m, done, z1);
        let three = m.konst(t8s, "3");
        let init = asg(m, i, three);
        let (ri, zero) = (rd(m, i), m.konst(t8s, "0"));
        let ge = m.binary(BinOp::Ge, ri, zero);
        let (rdn, z1b) = (rd(m, done), kw(m, 1, "0"));
        let not_done = eq(m, rdn, z1b);
        let cond = m.binary(BinOp::Land, ge, not_done);
        let lhs = m.refv(i);
        let one = m.konst(t8s, "1");
        let step = m.expr(Expr::Assign {
            lhs,
            rhs: one,
            nonblocking: false,
            op: Some(BinOp::Sub),
            ty: t8s,
            span: span(),
        });
        let ri2 = rd(m, i);
        let sel = bit_at(m, a, 4, ri2);
        let o1 = kw(m, 1, "1");
        let set = asg(m, done, o1);
        let body = m.stmt_if(sel, set, None);
        let lp = m.stmt(Stmt::For {
            init: vec![init],
            cond: Some(cond),
            step: vec![step],
            body,
            span: span(),
        });
        let ri3 = rd(m, i);
        let cut = m.expr(Expr::Conv {
            kind: crate::exchange::model::ConvKind::Resize,
            a: ri3,
            ty: t4,
            span: span(),
        });
        let out = asg(m, y, cut);
        m.stmt_block(&[s_done, lp, out])
    });
    let l = lowered(&ex);
    assert_eq!(l.diags, Vec::new());
    assert_clean(&l);
    for a in 0..16u128 {
        let want = (0..4u128)
            .rev()
            .find(|i| (a >> i) & 1 == 1)
            .map_or(15, |hi| hi.wrapping_sub(1) & 15);
        assert_eq!(run(&l, &[("a", a)])["y"], want, "a={a:#06b}");
    }
}

/// `for (init; cond; ) y = 0;` with a condition built by `cond`, over a 8-bit local `i` that is
/// set to 0 by `init`.
fn for_cond(cond: impl FnOnce(&mut ModBuilder<'_>, &[u32], u32) -> u32) -> Exchange {
    comb_module(|m, v| {
        let y = v[6];
        let i = local_var(m, "i", 8);
        let zero = kw(m, 8, "0");
        let init = asg(m, i, zero);
        let c = cond(m, v, i);
        let z = kw(m, 4, "0");
        let body = asg(m, y, z);
        m.stmt(Stmt::For {
            init: vec![init],
            cond: Some(c),
            step: vec![],
            body,
            span: span(),
        })
    })
}

fn widen(m: &mut ModBuilder<'_>, a: u32, ty: u32) -> u32 {
    m.expr(Expr::Conv {
        kind: crate::exchange::model::ConvKind::Resize,
        a,
        ty,
        span: span(),
    })
}

#[test]
fn a_conjunct_that_reads_no_loop_variable_bounds_nothing() {
    // for (; 1 && en; ): the constant reads no variable, so it never ends the loop.
    let ex = comb_module(|m, v| {
        let (en, y) = (v[5], v[6]);
        let t1 = m.bits(1, false, false);
        let one = m.konst(t1, "1");
        let ren = rd(m, en);
        let cond = m.binary(BinOp::Land, one, ren);
        let z = kw(m, 4, "0");
        let body = asg(m, y, z);
        m.stmt(Stmt::For {
            init: vec![],
            cond: Some(cond),
            step: vec![],
            body,
            span: span(),
        })
    });
    let d = one_error(&ex);
    assert_eq!(d.code(), RTL0210);
    // cnt = a; while (cnt > 3) cnt = cnt - 1; with the 4-bit cnt widened to 8 bits: the compare
    // is narrower than its width, but cnt is no loop variable.
    let ex = comb_module(|m, v| {
        let (a, y) = (v[0], v[6]);
        let t8 = m.bits(8, false, false);
        let cnt = local_var(m, "cnt", 4);
        let ra = rd(m, a);
        let s0 = asg(m, cnt, ra);
        let (rc, three) = (rd(m, cnt), kw(m, 8, "3"));
        let wide = widen(m, rc, t8);
        let cond = m.binary(BinOp::Gt, wide, three);
        let lhs = m.refv(cnt);
        let one = kw(m, 4, "1");
        let t4 = m.ty_of(lhs);
        let dec = m.expr(Expr::Assign {
            lhs,
            rhs: one,
            nonblocking: false,
            op: Some(BinOp::Sub),
            ty: t4,
            span: span(),
        });
        let body = m.stmt(Stmt::Expr {
            e: dec,
            span: span(),
        });
        let lp = m.stmt(Stmt::While {
            cond,
            body,
            span: span(),
        });
        let z = rd(m, cnt);
        let sy = asg(m, y, z);
        m.stmt_block(&[s0, lp, sy])
    });
    let d = one_error(&ex);
    assert_eq!(d.code(), RTL0210);
    // while (st > 2 && en) with a 4-bit input st widened to 8 bits.
    let ex = comb_module(|m, v| {
        let (st, en, y) = (v[2], v[5], v[6]);
        let t8 = m.bits(8, false, false);
        let (rs, two) = (rd(m, st), kw(m, 8, "2"));
        let wide = widen(m, rs, t8);
        let gt = m.binary(BinOp::Gt, wide, two);
        let ren = rd(m, en);
        let cond = m.binary(BinOp::Land, gt, ren);
        let z = kw(m, 4, "0");
        let body = asg(m, y, z);
        m.stmt(Stmt::While {
            cond,
            body,
            span: span(),
        })
    });
    let d = one_error(&ex);
    assert_eq!(d.code(), RTL0210);
}

#[test]
fn a_loop_variable_conjunct_that_stays_true_is_rtl0209() {
    // for (i = 0; i >= 0 && en; ) ...: i is constant and never changes, so only the unroll
    // limit stops the unrolling.
    let ex = for_cond(|m, v, i| {
        let en = v[5];
        let (ri, zero) = (rd(m, i), kw(m, 8, "0"));
        let ge = m.binary(BinOp::Ge, ri, zero);
        let ren = rd(m, en);
        m.binary(BinOp::Land, ge, ren)
    });
    let d = errors_with(&ex, &limit(8));
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0].code(), RTL0209);
    assert_eq!(
        d[0].message,
        "the procedure unrolls more than 8 loop iterations (`frontend.unroll_limit`); this iteration adds 1 to 8"
    );
}

/// `i -= 1` over a signed 8-bit `i`.
fn dec8s(m: &mut ModBuilder<'_>, i: u32) -> u32 {
    let lhs = m.refv(i);
    let t = m.ty_of(lhs);
    let rhs = m.konst(t, "1");
    m.expr(Expr::Assign {
        lhs,
        rhs,
        nonblocking: false,
        op: Some(BinOp::Sub),
        ty: t,
        span: span(),
    })
}

/// `y = 0; for (i = start; i op b; i += step) y = y + 1;` over an 8-bit `i` and the 4-bit input
/// `b` widened to it, with `b` on the left of the compare when `dyn_left`. A descending loop
/// has a signed `i` that starts at 15 and a signed widening of `b`.
fn compare_loop(op: BinOp, dyn_left: bool, desc: bool) -> Exchange {
    comb_module(|m, v| {
        let (b, y) = (v[1], v[6]);
        let t8 = m.bits(8, desc, false);
        let i = m.var("i", VarKind::Local, t8);
        let z4 = kw(m, 4, "0");
        let s0 = asg(m, y, z4);
        let start = m.konst(t8, if desc { "f" } else { "0" });
        let init = asg(m, i, start);
        let (ri, rb) = (rd(m, i), rd(m, b));
        let wide = widen(m, rb, t8);
        let cond = if dyn_left {
            m.binary(op, wide, ri)
        } else {
            m.binary(op, ri, wide)
        };
        let step = if desc { dec8s(m, i) } else { inc(m, i, 8) };
        let (ry, one) = (rd(m, y), kw(m, 4, "1"));
        let sum = m.binary(BinOp::Add, ry, one);
        let body = asg(m, y, sum);
        let lp = m.stmt(Stmt::For {
            init: vec![init],
            cond: Some(cond),
            step: vec![step],
            body,
            span: span(),
        });
        m.stmt_block(&[s0, lp])
    })
}

/// The iterations of `compare_loop` for the input `b`.
fn compare_count(op: BinOp, dyn_left: bool, desc: bool, b: i32) -> i32 {
    let mut i = if desc { 15 } else { 0 };
    let mut n = 0;
    loop {
        let (l, r) = if dyn_left { (b, i) } else { (i, b) };
        let go = match op {
            BinOp::Lt => l < r,
            BinOp::Le => l <= r,
            BinOp::Gt => l > r,
            _ => l >= r,
        };
        if !go {
            return n;
        }
        n += 1;
        i += if desc { -1 } else { 1 };
        assert!(n < 100);
    }
}

#[test]
fn compares_of_a_loop_variable_with_a_narrow_input_unroll_exactly() {
    // `i < b`, `i <= b`, `b > i`, `b >= i` count up from 0; `i > b`, `i >= b`, `b < i`, `b <= i`
    // count down from 15 over a signed i. Every b gives the iterations of the standard, and the
    // unroll is the static maximum: one iteration fewer than that is over the limit, so a bound
    // that is off by one in either direction fails here.
    let cases = [
        (BinOp::Lt, false, false),
        (BinOp::Le, false, false),
        (BinOp::Gt, true, false),
        (BinOp::Ge, true, false),
        (BinOp::Gt, false, true),
        (BinOp::Ge, false, true),
        (BinOp::Lt, true, true),
        (BinOp::Le, true, true),
    ];
    for (op, dyn_left, desc) in cases {
        let ex = compare_loop(op, dyn_left, desc);
        let most = (0..16)
            .map(|b| compare_count(op, dyn_left, desc, b))
            .max()
            .unwrap();
        let l = lowered_with(&ex, &limit(u64::try_from(most).unwrap()));
        assert_eq!(l.diags, Vec::new(), "{op:?} {dyn_left} {desc}");
        assert_clean(&l);
        for b in 0..16u128 {
            let want = compare_count(op, dyn_left, desc, i32::try_from(b).unwrap());
            assert_eq!(
                run(&l, &[("b", b)])["y"],
                u128::try_from(want).unwrap() & 15,
                "{op:?} dyn_left={dyn_left} desc={desc} b={b}"
            );
        }
        let d = errors_with(&ex, &limit(u64::try_from(most - 1).unwrap()));
        assert_eq!(d.len(), 1, "{op:?} {dyn_left} {desc}: {d:#?}");
        assert_eq!(d[0].code(), RTL0209, "{op:?} {dyn_left} {desc}");
    }
}

/// `i = 0; while (i < b) begin y = y + 1; i = i + 1; end`, or the `do while` form.
fn while_loop(do_while: bool) -> Exchange {
    comb_module(|m, v| {
        let (b, y) = (v[1], v[6]);
        let t8 = m.bits(8, false, false);
        let i = m.var("i", VarKind::Local, t8);
        let z4 = kw(m, 4, "0");
        let s0 = asg(m, y, z4);
        let zero = kw(m, 8, "0");
        let s1 = asg(m, i, zero);
        let (ri, rb) = (rd(m, i), rd(m, b));
        let wide = widen(m, rb, t8);
        let cond = m.binary(BinOp::Lt, ri, wide);
        let (ry, one) = (rd(m, y), kw(m, 4, "1"));
        let sum = m.binary(BinOp::Add, ry, one);
        let s2 = asg(m, y, sum);
        let step = inc(m, i, 8);
        let s3 = m.stmt(Stmt::Expr {
            e: step,
            span: span(),
        });
        let body = m.stmt_block(&[s2, s3]);
        let lp = if do_while {
            m.stmt(Stmt::DoWhile {
                body,
                cond,
                span: span(),
            })
        } else {
            m.stmt(Stmt::While {
                cond,
                body,
                span: span(),
            })
        };
        m.stmt_block(&[s0, s1, lp])
    })
}

#[test]
fn guarded_while_and_do_while_loops() {
    for do_while in [false, true] {
        let l = lowered(&while_loop(do_while));
        assert_eq!(l.diags, Vec::new(), "do_while={do_while}");
        assert_clean(&l);
        for b in 0..16u128 {
            // A `do while` runs its body once before it tests the condition.
            let want = if do_while { b.max(1) } else { b };
            assert_eq!(
                run(&l, &[("b", b)])["y"],
                want & 15,
                "do_while={do_while} b={b}"
            );
        }
    }
}

/// `for (i = 0; i < n; i++) body` over the 8-bit local `i` and the 4-bit input `n`.
fn guarded_for(m: &mut ModBuilder<'_>, i: u32, n: u32, body: u32) -> u32 {
    let t8 = m.bits(8, false, false);
    let zero = kw(m, 8, "0");
    let init = asg(m, i, zero);
    let (ri, rn) = (rd(m, i), rd(m, n));
    let wide = widen(m, rn, t8);
    let cond = m.binary(BinOp::Lt, ri, wide);
    let step = inc(m, i, 8);
    m.stmt(Stmt::For {
        init: vec![init],
        cond: Some(cond),
        step: vec![step],
        body,
        span: span(),
    })
}

#[test]
fn guarded_loop_with_break_and_continue() {
    // for (i = 0; i < b; i++) begin if (i == a) continue; if (i == c) break; y = y + 1; end
    let ex = comb_module(|m, v| {
        let (a, b, c, y) = (v[0], v[1], v[2], v[6]);
        let t8 = m.bits(8, false, false);
        let i = m.var("i", VarKind::Local, t8);
        let z4 = kw(m, 4, "0");
        let s0 = asg(m, y, z4);
        let (ri, ra) = (rd(m, i), rd(m, a));
        let wa = widen(m, ra, t8);
        let hit_a = eq(m, ri, wa);
        let cont = m.stmt(Stmt::Continue { span: span() });
        let s1 = m.stmt_if(hit_a, cont, None);
        let (ri, rc) = (rd(m, i), rd(m, c));
        let wc = widen(m, rc, t8);
        let hit_c = eq(m, ri, wc);
        let brk = m.stmt(Stmt::Break { span: span() });
        let s2 = m.stmt_if(hit_c, brk, None);
        let (ry, one) = (rd(m, y), kw(m, 4, "1"));
        let sum = m.binary(BinOp::Add, ry, one);
        let s3 = asg(m, y, sum);
        let body = m.stmt_block(&[s1, s2, s3]);
        let lp = guarded_for(m, i, b, body);
        m.stmt_block(&[s0, lp])
    });
    let l = lowered(&ex);
    assert_eq!(l.diags, Vec::new());
    assert_clean(&l);
    for b in 0..16u128 {
        for a in [0u128, 3, 7, 15] {
            for c in [0u128, 2, 5, 15] {
                let mut want = 0u128;
                for i in 0..b {
                    if i == a {
                        continue;
                    }
                    if i == c {
                        break;
                    }
                    want += 1;
                }
                assert_eq!(
                    run(&l, &[("a", a), ("b", b), ("c", c)])["y"],
                    want & 15,
                    "a={a} b={b} c={c}"
                );
            }
        }
    }
}

#[test]
fn guarded_inner_loop_in_a_guarded_outer_loop() {
    // for (i = 0; i < b; i++) for (j = 0; j < d; j++) y = y + 1;
    let ex = comb_module(|m, v| {
        let (b, d, y) = (v[1], v[3], v[6]);
        let (i, j) = (local_var(m, "i", 8), local_var(m, "j", 8));
        let z4 = kw(m, 4, "0");
        let s0 = asg(m, y, z4);
        let (ry, one) = (rd(m, y), kw(m, 4, "1"));
        let sum = m.binary(BinOp::Add, ry, one);
        let body = asg(m, y, sum);
        let inner = guarded_for(m, j, d, body);
        let outer = guarded_for(m, i, b, inner);
        m.stmt_block(&[s0, outer])
    });
    let l = lowered(&ex);
    assert_eq!(l.diags, Vec::new());
    assert_clean(&l);
    for b in 0..16u128 {
        for d in 0..16u128 {
            assert_eq!(
                run(&l, &[("b", b), ("d", d)])["y"],
                (b * d) & 15,
                "b={b} d={d}"
            );
        }
    }
}

// ----- loop bounds that are selects of a struct -----

/// The types of `struct_module`.
struct StTys {
    t4: u32,
    t8: u32,
    t130: u32,
    /// `{P: 8 bits, N: 8 bits}`.
    st: u32,
    /// `{N: 8 bits}`.
    inner: u32,
    /// `{X: 8 bits, I: inner}`.
    outer: u32,
    /// `inner[0:1]`.
    arr: u32,
    /// `{W: 130 bits}`.
    wide: u32,
}

/// A module with the inputs `a` (4 bits), `en` (1 bit) and `s` (a `st`), the output `y` (4
/// bits) and one `always_comb` procedure, whose body `f` makes from the variables `[a, en, s, y]`.
fn struct_module(f: impl FnOnce(&mut ModBuilder<'_>, &StTys, &[u32]) -> u32) -> Exchange {
    let mut b = ExBuilder::new();
    let (t1, t4, t8, t130) = (
        b.bits(1, false, false),
        b.bits(4, false, false),
        b.bits(8, false, false),
        b.bits(130, false, false),
    );
    let st = b.struct_type(&[("P", t8), ("N", t8)]);
    let inner = b.struct_type(&[("N", t8)]);
    let outer = b.struct_type(&[("X", t8), ("I", inner)]);
    let arr = b.array(inner, 0, 1);
    let wide = b.struct_type(&[("W", t130)]);
    let tys = StTys {
        t4,
        t8,
        t130,
        st,
        inner,
        outer,
        arr,
        wide,
    };
    let mut m = b.module("t");
    let a = m.input("a", t4);
    let en = m.input("en", t1);
    let s = m.input("s", st);
    let y = m.output("y", t4);
    let body = f(&mut m, &tys, &[a, en, s, y]);
    m.proc_comb(body);
    m.done();
    b.finish(&[0])
}

fn fld(m: &mut ModBuilder<'_>, base: u32, index: u32, ty: u32) -> u32 {
    m.expr(Expr::Field {
        base,
        index,
        ty,
        span: span(),
    })
}

fn pat(m: &mut ModBuilder<'_>, items: &[u32], ty: u32) -> u32 {
    m.expr(Expr::Pattern {
        items: items.to_vec(),
        ty,
        span: span(),
    })
}

fn set(m: &mut ModBuilder<'_>, lhs: u32, rhs: u32) -> u32 {
    m.stmt_assign(lhs, rhs, false)
}

/// `y = 0; for (i = 0; i < bound; i++) y = y + 1;` over the `w`-bit `i`.
fn count_to(m: &mut ModBuilder<'_>, y: u32, i: u32, w: u32, bound: u32) -> u32 {
    let z4 = kw(m, 4, "0");
    let s0 = asg(m, y, z4);
    let zero = kw(m, w, "0");
    let init = asg(m, i, zero);
    let ri = rd(m, i);
    let cond = m.binary(BinOp::Lt, ri, bound);
    let step = inc(m, i, w);
    let (ry, one) = (rd(m, y), kw(m, 4, "1"));
    let sum = m.binary(BinOp::Add, ry, one);
    let body = asg(m, y, sum);
    let lp = m.stmt(Stmt::For {
        init: vec![init],
        cond: Some(cond),
        step: vec![step],
        body,
        span: span(),
    });
    m.stmt_block(&[s0, lp])
}

/// A constant `st` with `P = 3` and `N = n`.
fn st_const(m: &mut ModBuilder<'_>, t: &StTys, n: &str) -> u32 {
    let (p, n) = (kw(m, 8, "3"), kw(m, 8, n));
    pat(m, &[p, n], t.st)
}

/// `y = f(arg)` for the function `f(c) = count of i < c.N`.
fn struct_arg_call(arg: impl FnOnce(&mut ModBuilder<'_>, &StTys, &[u32]) -> u32) -> Exchange {
    struct_module(|m, t, v| {
        let y = v[3];
        let c = m.var("c", VarKind::Local, t.st);
        let r = local_var(m, "r", 4);
        let i = local_var(m, "i", 8);
        let rc = rd(m, c);
        let bound = fld(m, rc, 1, t.t8);
        let count = count_to(m, r, i, 8, bound);
        let f = m.sub("f", Some(r), &[(PortDir::In, c)], count);
        let a = arg(m, t, v);
        let call = m.expr(Expr::Call {
            sub: f,
            args: vec![a],
            ty: t.t4,
            span: span(),
        });
        asg(m, y, call)
    })
}

#[test]
fn a_field_of_a_constant_struct_argument_bounds_a_loop() {
    for n in ["0", "1", "5", "9"] {
        let ex = struct_arg_call(|m, t, _| st_const(m, t, n));
        let l = lowered(&ex);
        assert_eq!(l.diags, Vec::new(), "n={n}");
        assert_clean(&l);
        assert_eq!(
            run(&l, &[])["y"],
            u128::from_str_radix(n, 16).unwrap(),
            "n={n}"
        );
    }
}

#[test]
fn a_field_of_a_struct_argument_that_is_a_variable_stays_rtl0210() {
    let ex = struct_arg_call(|m, _, v| rd(m, v[2]));
    let d = one_error(&ex);
    assert_eq!(d.code(), RTL0210);
    assert_eq!(
        d.message,
        "the condition of this `for` loop is not a constant after constant propagation"
    );
}

#[test]
fn a_field_assigned_on_one_branch_only_stays_rtl0210() {
    // st c; c.P = 3; if (en) c.N = 5; the loop bound is c.N.
    let build = |both: bool| {
        struct_module(|m, t, v| {
            let (en, y) = (v[1], v[3]);
            let c = m.var("c", VarKind::Local, t.st);
            let i = local_var(m, "i", 8);
            let rc = rd(m, c);
            let p = fld(m, rc, 0, t.t8);
            let k3 = kw(m, 8, "3");
            let s0 = set(m, p, k3);
            let (rc, k5) = (rd(m, c), kw(m, 8, "5"));
            let n = fld(m, rc, 1, t.t8);
            let s1 = set(m, n, k5);
            let ren = rd(m, en);
            let branch = if both {
                m.stmt_block(&[s1])
            } else {
                m.stmt_if(ren, s1, None)
            };
            let rc = rd(m, c);
            let bound = fld(m, rc, 1, t.t8);
            let count = count_to(m, y, i, 8, bound);
            m.stmt_block(&[s0, branch, count])
        })
    };
    // Written on every path: a constant.
    let l = lowered(&build(true));
    assert_eq!(l.diags, Vec::new());
    assert_eq!(run(&l, &[])["y"], 5);
    // Written when `en`: not a constant.
    let d = one_error(&build(false));
    assert_eq!(d.code(), RTL0210);
}

#[test]
fn a_field_next_to_a_written_field_is_read_through_the_slice() {
    // c = '{P: 3, N: 5}; c.P = a; the loop bound c.N: the write splits the value of c, and the
    // part that holds N is an extract of the constant at bit 8.
    let ex = struct_module(|m, t, v| {
        let (a, y) = (v[0], v[3]);
        let c = m.var("c", VarKind::Local, t.st);
        let i = local_var(m, "i", 8);
        let (k3, k5) = (kw(m, 8, "3"), kw(m, 8, "5"));
        let init = pat(m, &[k3, k5], t.st);
        let rc = rd(m, c);
        let s0 = set(m, rc, init);
        let (rc, ra) = (rd(m, c), rd(m, a));
        let p = fld(m, rc, 0, t.t8);
        let wide = widen(m, ra, t.t8);
        let s1 = set(m, p, wide);
        let rc = rd(m, c);
        let bound = fld(m, rc, 1, t.t8);
        let count = count_to(m, y, i, 8, bound);
        m.stmt_block(&[s0, s1, count])
    });
    let l = lowered(&ex);
    assert_eq!(l.diags, Vec::new());
    assert_clean(&l);
    for a in 0..16u128 {
        assert_eq!(run(&l, &[("a", a)])["y"], 5, "a={a}");
    }
}

#[test]
fn a_field_written_from_a_narrower_constant_is_a_constant() {
    // c.P = 3; c.N = 4'd6 (extended to 8 bits); the loop bound is c.N.
    let ex = struct_module(|m, t, v| {
        let y = v[3];
        let c = m.var("c", VarKind::Local, t.st);
        let i = local_var(m, "i", 8);
        let rc = rd(m, c);
        let p = fld(m, rc, 0, t.t8);
        let k3 = kw(m, 8, "3");
        let s0 = set(m, p, k3);
        let (rc, k6) = (rd(m, c), kw(m, 4, "6"));
        let n = fld(m, rc, 1, t.t8);
        let wide = widen(m, k6, t.t8);
        let s1 = set(m, n, wide);
        let rc = rd(m, c);
        let bound = fld(m, rc, 1, t.t8);
        let count = count_to(m, y, i, 8, bound);
        m.stmt_block(&[s0, s1, count])
    });
    let l = lowered(&ex);
    assert_eq!(l.diags, Vec::new());
    assert_clean(&l);
    assert_eq!(run(&l, &[])["y"], 6);
}

#[test]
fn a_field_of_a_nested_struct_and_of_an_array_of_structs_bounds_a_loop() {
    for n in ["0", "2", "7"] {
        // outer o = '{X: 9, I: '{N: n}}; the bound is o.I.N.
        let ex = struct_module(|m, t, v| {
            let y = v[3];
            let o = m.var("o", VarKind::Local, t.outer);
            let i = local_var(m, "i", 8);
            let (k9, kn) = (kw(m, 8, "9"), kw(m, 8, n));
            let inner = pat(m, &[kn], t.inner);
            let init = pat(m, &[k9, inner], t.outer);
            let ro = rd(m, o);
            let s0 = set(m, ro, init);
            let ro = rd(m, o);
            let ri = fld(m, ro, 1, t.inner);
            let bound = fld(m, ri, 0, t.t8);
            let count = count_to(m, y, i, 8, bound);
            m.stmt_block(&[s0, count])
        });
        let l = lowered(&ex);
        assert_eq!(l.diags, Vec::new(), "nested n={n}");
        assert_clean(&l);
        assert_eq!(
            run(&l, &[])["y"],
            u128::from_str_radix(n, 16).unwrap(),
            "nested n={n}"
        );
        // inner[0:1] ar = '{'{N: 1}, '{N: n}}; the bound is ar[1].N.
        let ex = struct_module(|m, t, v| {
            let y = v[3];
            let ar = m.var("ar", VarKind::Local, t.arr);
            let i = local_var(m, "i", 8);
            let (k1, kn) = (kw(m, 8, "1"), kw(m, 8, n));
            let e0 = pat(m, &[k1], t.inner);
            let e1 = pat(m, &[kn], t.inner);
            let init = pat(m, &[e0, e1], t.arr);
            let rar = rd(m, ar);
            let s0 = set(m, rar, init);
            let t32 = m.bits(32, false, false);
            let one = m.konst(t32, "1");
            let rar = rd(m, ar);
            let el = m.expr(Expr::Index {
                base: rar,
                index: one,
                left: 0,
                right: 1,
                elem: 8,
                ty: t.inner,
                span: span(),
            });
            let bound = fld(m, el, 0, t.t8);
            let count = count_to(m, y, i, 8, bound);
            m.stmt_block(&[s0, count])
        });
        let l = lowered(&ex);
        assert_eq!(l.diags, Vec::new(), "array n={n}");
        assert_clean(&l);
        assert_eq!(
            run(&l, &[])["y"],
            u128::from_str_radix(n, 16).unwrap(),
            "array n={n}"
        );
    }
}

#[test]
fn a_repeat_count_that_is_a_field_of_a_constant_struct() {
    for n in ["0", "3", "8"] {
        let ex = struct_module(|m, t, v| {
            let y = v[3];
            let c = m.var("c", VarKind::Local, t.st);
            let init = st_const(m, t, n);
            let rc = rd(m, c);
            let s0 = set(m, rc, init);
            let z4 = kw(m, 4, "0");
            let s1 = asg(m, y, z4);
            let (ry, one) = (rd(m, y), kw(m, 4, "1"));
            let sum = m.binary(BinOp::Add, ry, one);
            let body = asg(m, y, sum);
            let rc = rd(m, c);
            let count = fld(m, rc, 1, t.t8);
            let rep = m.stmt(Stmt::Repeat {
                count,
                body,
                span: span(),
            });
            m.stmt_block(&[s0, s1, rep])
        });
        let l = lowered(&ex);
        assert_eq!(l.diags, Vec::new(), "n={n}");
        assert_clean(&l);
        assert_eq!(
            run(&l, &[])["y"],
            u128::from_str_radix(n, 16).unwrap(),
            "n={n}"
        );
    }
}

#[test]
fn a_field_wider_than_128_bits_is_not_read_as_a_constant() {
    // wc = '{W: 2**129 + 3}; for (i = 0; i < wc.W; i++): the bound has 130 bits.
    let ex = struct_module(|m, t, v| {
        let y = v[3];
        let wc = m.var("wc", VarKind::Local, t.wide);
        let i = local_var(m, "i", 130);
        let big = kw(m, 130, "200000000000000000000000000000003");
        let init = pat(m, &[big], t.wide);
        let rwc = rd(m, wc);
        let s0 = set(m, rwc, init);
        let rwc = rd(m, wc);
        let bound = fld(m, rwc, 0, t.t130);
        let count = count_to(m, y, i, 130, bound);
        m.stmt_block(&[s0, count])
    });
    let d = one_error(&ex);
    assert_eq!(d.code(), RTL0210);
}

#[test]
fn loop_variable_after_a_conditional_break_is_not_a_constant() {
    // for (i = 0; i < 4; i++) if (a[i]) break; y = i;  The paths that break have other values of
    // i than the paths that run to the end, so y is not a constant.
    let ex = comb_module(|m, v| {
        let (a, y) = (v[0], v[6]);
        let i = local_var(m, "i", 4);
        let brk = m.stmt(Stmt::Break { span: span() });
        let ri = rd(m, i);
        let sel = bit_at(m, a, 4, ri);
        let body = m.stmt_if(sel, brk, None);
        let lp = for_loop(m, i, 4, "4", body);
        let ri2 = rd(m, i);
        let set = asg(m, y, ri2);
        m.stmt_block(&[lp, set])
    });
    let l = lowered(&ex);
    assert_eq!(l.diags, Vec::new());
    assert_clean(&l);
    for a in 0..16u128 {
        let want = (0..4u128).find(|i| (a >> i) & 1 == 1).unwrap_or(4);
        assert_eq!(run(&l, &[("a", a)])["y"], want, "a={a:#06b}");
    }
}

#[test]
fn module_variable_after_a_call_that_returns_early() {
    // function f(x); g = 1; if (x[0]) return 5; g = 2; f = 6; endfunction
    // always_comb begin y = f(a); o = g; end: the paths that return early leave g at 1.
    let mut b = ExBuilder::new();
    let t4 = b.bits(4, false, false);
    let mut m = b.module("t");
    let a = m.input("a", t4);
    let (y, o) = (m.output("y", t4), m.output("o", t4));
    let g = m.var("g", VarKind::Variable, t4);
    let x = local_var(&mut m, "x", 4);
    let r = local_var(&mut m, "f", 4);
    let one = kw(&mut m, 4, "1");
    let s1 = asg(&mut m, g, one);
    let idx0 = kw(&mut m, 4, "0");
    let sel = bit_at(&mut m, x, 4, idx0);
    let five = kw(&mut m, 4, "5");
    let ret = m.stmt(Stmt::Return {
        e: Some(five),
        span: span(),
    });
    let early = m.stmt_if(sel, ret, None);
    let two = kw(&mut m, 4, "2");
    let s2 = asg(&mut m, g, two);
    let six = kw(&mut m, 4, "6");
    let s3 = asg(&mut m, r, six);
    let body = m.stmt_block(&[s1, early, s2, s3]);
    let f = m.sub("f", Some(r), &[(PortDir::In, x)], body);
    let ra = rd(&mut m, a);
    let c = call(&mut m, f, &[ra], 4);
    let sy = asg(&mut m, y, c);
    let rg = rd(&mut m, g);
    let so = asg(&mut m, o, rg);
    let all = m.stmt_block(&[sy, so]);
    m.proc_comb(all);
    m.done();
    let l = lowered(&b.finish(&[0]));
    assert_eq!(l.diags, Vec::new());
    assert_clean(&l);
    for a in 0..16u128 {
        let out = run(&l, &[("a", a)]);
        let (wy, wo) = if a & 1 == 1 { (5, 1) } else { (6, 2) };
        assert_eq!((out["y"], out["o"]), (wy, wo), "a={a}");
    }
}

#[test]
fn break_under_condition() {
    // y = 0; for (i = 0; i < 4; i++) if (a[i]) begin y = i; break; end
    let ex = comb_module(|m, v| {
        let (a, y) = (v[0], v[6]);
        let t4 = m.bits(4, false, false);
        let i = m.var("i", VarKind::Local, t4);
        let z = kw(m, 4, "0");
        let s0 = asg(m, y, z);
        let ri = rd(m, i);
        let set = asg(m, y, ri);
        let brk = m.stmt(Stmt::Break { span: span() });
        let blk = m.stmt_block(&[set, brk]);
        // a[i] with the computed index i.
        let ri2 = rd(m, i);
        let sel = bit_at(m, a, 4, ri2);
        let body = m.stmt_if(sel, blk, None);
        let lp = for_loop(m, i, 4, "4", body);
        m.stmt_block(&[s0, lp])
    });
    let l = lowered(&ex);
    assert_eq!(l.diags, Vec::new());
    assert_clean(&l);
    for a in 0..16u128 {
        let want = (0..4u128).find(|i| (a >> i) & 1 == 1).unwrap_or(0);
        assert_eq!(run(&l, &[("a", a)])["y"], want, "a={a:#06b}");
    }
}

// ----- subroutines -----

fn call(m: &mut ModBuilder<'_>, sub: u32, args: &[u32], w: u32) -> u32 {
    let ty = m.bits(w, false, false);
    m.expr(Expr::Call {
        sub,
        args: args.to_vec(),
        ty,
        span: span(),
    })
}

fn stmt_expr(m: &mut ModBuilder<'_>, e: u32) -> u32 {
    m.stmt(Stmt::Expr { e, span: span() })
}

/// A function `f(x) = x + k` with 4-bit `x`: returns its index.
fn add_function(m: &mut ModBuilder<'_>, name: &str, k: &str) -> u32 {
    let x = local_var(m, "x", 4);
    let r = local_var(m, name, 4);
    let (rx, kk) = (rd(m, x), kw(m, 4, k));
    let sum = m.binary(BinOp::Add, rx, kk);
    let body = asg(m, r, sum);
    m.sub(name, Some(r), &[(PortDir::In, x)], body)
}

#[test]
fn function_inlined_twice() {
    // y = f(a) ^ f(b) with f(x) = x + 1: two calls make two copies of the body.
    let ex = comb_module(|m, v| {
        let (a, b, y) = (v[0], v[1], v[6]);
        let f = add_function(m, "f", "1");
        let (ra, rb) = (rd(m, a), rd(m, b));
        let (c0, c1) = (call(m, f, &[ra], 4), call(m, f, &[rb], 4));
        let x = m.binary(BinOp::Xor, c0, c1);
        asg(m, y, x)
    });
    let l = lowered(&ex);
    assert_eq!(l.diags, Vec::new());
    assert_clean(&l);
    assert_eq!(count(&l, OpKind::Add), 2, "{}", text(&l));
    for a in 0..16u128 {
        for b in 0..16u128 {
            assert_eq!(
                run(&l, &[("a", a), ("b", b)])["y"],
                ((a + 1) & 15) ^ ((b + 1) & 15),
                "a={a} b={b}"
            );
        }
    }
}

#[test]
fn function_in_continuous_assign() {
    // assign y = f(a); a function that computes a value is allowed in a continuous context.
    let mut b = ExBuilder::new();
    let t4 = b.bits(4, false, false);
    let mut m = b.module("t");
    let a = m.input("a", t4);
    let y = m.output("y", t4);
    let f = add_function(&mut m, "f", "3");
    let ra = rd(&mut m, a);
    let c = call(&mut m, f, &[ra], 4);
    let ly = rd(&mut m, y);
    m.assign(ly, c);
    m.done();
    let l = lowered(&b.finish(&[0]));
    assert_eq!(l.diags, Vec::new());
    assert_clean(&l);
    for a in 0..16u128 {
        assert_eq!(run(&l, &[("a", a)])["y"], (a + 3) & 15);
    }
}

#[test]
fn function_that_writes_a_module_variable_in_assign_is_rtl0234() {
    // function f(x); g = x; f = x; endfunction  assign y = f(a);  where g is a module variable.
    let mut b = ExBuilder::new();
    let t4 = b.bits(4, false, false);
    let mut m = b.module("t");
    let a = m.input("a", t4);
    let y = m.output("y", t4);
    let g = m.var("g", VarKind::Variable, t4);
    let x = local_var(&mut m, "x", 4);
    let r = local_var(&mut m, "f", 4);
    let (rx0, rx1) = (rd(&mut m, x), rd(&mut m, x));
    let (s0, s1) = (asg(&mut m, g, rx0), asg(&mut m, r, rx1));
    let body = m.stmt_block(&[s0, s1]);
    let f = m.sub("f", Some(r), &[(PortDir::In, x)], body);
    let ra = rd(&mut m, a);
    let c = call(&mut m, f, &[ra], 4);
    let ly = rd(&mut m, y);
    m.assign(ly, c);
    m.done();
    let d = one_error(&b.finish(&[0]));
    assert_eq!(d.code(), RTL0234);
    assert_eq!(
        d.message,
        "`f` writes `g`, which is not its own variable, and it is called from a continuous context"
    );
}

/// A task `inv(input [3:0] i, output [3:0] o); o = ~i; endtask`.
fn inv_task(m: &mut ModBuilder<'_>) -> u32 {
    let i = local_var(m, "i", 4);
    let o = local_var(m, "o", 4);
    let ri = rd(m, i);
    let n = m.unary(UnaryOp::Not, ri);
    let body = asg(m, o, n);
    m.sub("inv", None, &[(PortDir::In, i), (PortDir::Out, o)], body)
}

#[test]
fn task_without_timing_is_inlined() {
    // always_comb inv(a, y);
    let ex = comb_module(|m, v| {
        let (a, y) = (v[0], v[6]);
        let t = inv_task(m);
        let (ra, ry) = (rd(m, a), rd(m, y));
        let c = call(m, t, &[ra, ry], 1);
        stmt_expr(m, c)
    });
    let l = lowered(&ex);
    assert_eq!(l.diags, Vec::new());
    assert_clean(&l);
    assert_eq!(
        text(&l),
        "sc.word 1\nmodule \"t\" {\n  %0 = input \"a\" : i4\n  %1 = input \"b\" : i4\n  \
         %2 = input \"c\" : i4\n  %3 = input \"d\" : i4\n  %4 = input \"s\" : i2\n  \
         %5 = input \"en\" : i1\n  %6 = not %0 : i4\n  output \"y\" %6\n}\n"
    );
    for a in 0..16u128 {
        assert_eq!(run(&l, &[("a", a)])["y"], !a & 15);
    }
}

#[test]
fn task_that_writes_a_module_variable_drives_it() {
    // task set(input [3:0] x); t = x; endtask   always_comb begin set(a); y = t + 1; end
    // The module variable t is written inside the task: the procedure drives it, and the
    // read after the call sees the new value.
    let mut b = ExBuilder::new();
    let t4 = b.bits(4, false, false);
    let mut m = b.module("t");
    let a = m.input("a", t4);
    let (y, o) = (m.output("y", t4), m.output("o", t4));
    let t = m.var("t", VarKind::Variable, t4);
    let x = local_var(&mut m, "x", 4);
    let rx = rd(&mut m, x);
    let body = asg(&mut m, t, rx);
    let task = m.sub("set", None, &[(PortDir::In, x)], body);
    let ra = rd(&mut m, a);
    let c = call(&mut m, task, &[ra], 1);
    let sc = stmt_expr(&mut m, c);
    let (rt, one) = (rd(&mut m, t), kw(&mut m, 4, "1"));
    let sum = m.binary(BinOp::Add, rt, one);
    let sy = asg(&mut m, y, sum);
    let all = m.stmt_block(&[sc, sy]);
    m.proc_comb(all);
    // Another unit reads t, so the procedure's drive of it matters.
    let (lo, rt2) = (rd(&mut m, o), rd(&mut m, t));
    m.assign(lo, rt2);
    m.done();
    let l = lowered(&b.finish(&[0]));
    assert_eq!(l.diags, Vec::new());
    assert_clean(&l);
    for a in 0..16u128 {
        let out = run(&l, &[("a", a)]);
        assert_eq!((out["y"], out["o"]), ((a + 1) & 15, a), "a={a}");
    }
}

#[test]
fn subroutine_output_and_inout_copy_out() {
    // task t(inout [3:0] x, output [3:0] z); z = x + 1; x = x << 1; endtask
    // always_comb begin p = a; t(p, q); end
    let mut b = ExBuilder::new();
    let t4 = b.bits(4, false, false);
    let mut m = b.module("t");
    let a = m.input("a", t4);
    let (p, q) = (m.output("p", t4), m.output("q", t4));
    let x = local_var(&mut m, "x", 4);
    let z = local_var(&mut m, "z", 4);
    let (rx0, k1) = (rd(&mut m, x), kw(&mut m, 4, "1"));
    let sum = m.binary(BinOp::Add, rx0, k1);
    let s0 = asg(&mut m, z, sum);
    let (rx1, k1b) = (rd(&mut m, x), kw(&mut m, 4, "1"));
    let shl = m.binary(BinOp::Shl, rx1, k1b);
    let s1 = asg(&mut m, x, shl);
    let body = m.stmt_block(&[s0, s1]);
    let t = m.sub("t", None, &[(PortDir::InOut, x), (PortDir::Out, z)], body);
    let ra = rd(&mut m, a);
    let init = asg(&mut m, p, ra);
    let (rp, rq) = (rd(&mut m, p), rd(&mut m, q));
    let c = call(&mut m, t, &[rp, rq], 1);
    let sc = stmt_expr(&mut m, c);
    let all = m.stmt_block(&[init, sc]);
    m.proc_comb(all);
    m.done();
    let l = lowered(&b.finish(&[0]));
    assert_eq!(l.diags, Vec::new());
    assert_clean(&l);
    for a in 0..16u128 {
        let out = run(&l, &[("a", a)]);
        assert_eq!(
            out["p"],
            (a << 1) & 15,
            "inout copies the value in and out, a={a}"
        );
        assert_eq!(out["q"], (a + 1) & 15, "output copies out, a={a}");
    }
}

#[test]
fn nested_calls_and_calls_in_conditions() {
    // f(x) = x * 2; g(x) = f(x) + 1; y = g(a); and if (f(f(b)) == 12) y = c.
    let ex = comb_module(|m, v| {
        let (a, b, c, y) = (v[0], v[1], v[2], v[6]);
        let fx = local_var(m, "x", 4);
        let fr = local_var(m, "f", 4);
        let (rx, k2) = (rd(m, fx), kw(m, 4, "2"));
        let mul = m.binary(BinOp::Mul, rx, k2);
        let fb = asg(m, fr, mul);
        let f = m.sub("f", Some(fr), &[(PortDir::In, fx)], fb);
        let gx = local_var(m, "x", 4);
        let gr = local_var(m, "g", 4);
        let rgx = rd(m, gx);
        let inner = call(m, f, &[rgx], 4);
        let k1 = kw(m, 4, "1");
        let sum = m.binary(BinOp::Add, inner, k1);
        let gb = asg(m, gr, sum);
        let g = m.sub("g", Some(gr), &[(PortDir::In, gx)], gb);
        let ra = rd(m, a);
        let cg = call(m, g, &[ra], 4);
        let s0 = asg(m, y, cg);
        let rb = rd(m, b);
        let c0 = call(m, f, &[rb], 4);
        let c1 = call(m, f, &[c0], 4);
        let k12 = kw(m, 4, "c");
        let cond = eq(m, c1, k12);
        let rc = rd(m, c);
        let s1 = asg(m, y, rc);
        let s2 = m.stmt_if(cond, s1, None);
        m.stmt_block(&[s0, s2])
    });
    let l = lowered(&ex);
    assert_eq!(l.diags, Vec::new());
    assert_clean(&l);
    for a in 0..16u128 {
        for b in 0..16u128 {
            let base = (a * 2 + 1) & 15;
            let want = if ((b * 2 * 2) & 15) == 12 { 5 } else { base };
            assert_eq!(
                run(&l, &[("a", a), ("b", b), ("c", 5)])["y"],
                want,
                "a={a} b={b}"
            );
        }
    }
}

#[test]
fn recursion_is_rtl0211() {
    // function g(x); g = g(x); endfunction
    let ex = comb_module(|m, v| {
        let (a, y) = (v[0], v[6]);
        let x = local_var(m, "x", 4);
        let r = local_var(m, "g", 4);
        let rx = rd(m, x);
        let selfcall = call(m, 0, &[rx], 4);
        let body = asg(m, r, selfcall);
        m.sub("g", Some(r), &[(PortDir::In, x)], body);
        let ra = rd(m, a);
        let c = call(m, 0, &[ra], 4);
        asg(m, y, c)
    });
    let d = one_error(&ex);
    assert_eq!(d.code(), RTL0211);
    assert_eq!(
        d.message,
        "subroutine `g` calls itself, directly or through others"
    );
    // Through another subroutine: f calls g, g calls f.
    let ex = comb_module(|m, v| {
        let (a, y) = (v[0], v[6]);
        let (fx, fr) = (local_var(m, "x", 4), local_var(m, "f", 4));
        let rfx = rd(m, fx);
        let to_g = call(m, 1, &[rfx], 4);
        let fb = asg(m, fr, to_g);
        m.sub("f", Some(fr), &[(PortDir::In, fx)], fb);
        let (gx, gr) = (local_var(m, "x", 4), local_var(m, "g", 4));
        let rgx = rd(m, gx);
        let to_f = call(m, 0, &[rgx], 4);
        let gb = asg(m, gr, to_f);
        m.sub("g", Some(gr), &[(PortDir::In, gx)], gb);
        let ra = rd(m, a);
        let c = call(m, 0, &[ra], 4);
        asg(m, y, c)
    });
    let d = one_error(&ex);
    assert_eq!(d.code(), RTL0211);
    assert_eq!(
        d.message,
        "subroutine `f` calls itself, directly or through others"
    );
}

#[test]
fn calls_above_the_limit_are_rtl0238() {
    // y = f(a) ^ f(b) ^ f(c) with a limit of two inlined calls.
    let ex = comb_module(|m, v| {
        let (a, b, c, y) = (v[0], v[1], v[2], v[6]);
        let f = add_function(m, "f", "1");
        let mut acc = None;
        for x in [a, b, c] {
            let r = rd(m, x);
            let k = call(m, f, &[r], 4);
            acc = Some(match acc {
                None => k,
                Some(p) => m.binary(BinOp::Xor, p, k),
            });
        }
        asg(m, y, acc.unwrap())
    });
    let d = errors_with(&ex, &limit(2));
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0].code(), RTL0238);
    assert_eq!(
        d[0].message,
        "the procedure inlines more than 2 subroutine calls (`frontend.unroll_limit`)"
    );
    assert_eq!(count(&lowered_with(&ex, &limit(3)), OpKind::Add), 3);
}

#[test]
fn return_ends_the_function_under_a_condition() {
    // function f(x); if (x == 0) return 1; f = x + 2; endfunction  y = f(a);
    let ex = comb_module(|m, v| {
        let (a, y) = (v[0], v[6]);
        let x = local_var(m, "x", 4);
        let r = local_var(m, "f", 4);
        let (rx, z) = (rd(m, x), kw(m, 4, "0"));
        let cond = eq(m, rx, z);
        let one = kw(m, 4, "1");
        let ret = m.stmt(Stmt::Return {
            e: Some(one),
            span: span(),
        });
        let guard = m.stmt_if(cond, ret, None);
        let (rx2, k2) = (rd(m, x), kw(m, 4, "2"));
        let sum = m.binary(BinOp::Add, rx2, k2);
        let set = asg(m, r, sum);
        let body = m.stmt_block(&[guard, set]);
        let f = m.sub("f", Some(r), &[(PortDir::In, x)], body);
        let ra = rd(m, a);
        let c = call(m, f, &[ra], 4);
        asg(m, y, c)
    });
    let l = lowered(&ex);
    assert_eq!(l.diags, Vec::new());
    assert_clean(&l);
    for a in 0..16u128 {
        let want = if a == 0 { 1 } else { (a + 2) & 15 };
        assert_eq!(run(&l, &[("a", a)])["y"], want, "a={a}");
    }
}

#[test]
fn return_inside_a_loop() {
    // function f(x); for (i = 0; i < 4; i++) if (x[i]) return i; return 4; endfunction
    let ex = comb_module(|m, v| {
        let (a, y) = (v[0], v[6]);
        let x = local_var(m, "x", 4);
        let r = local_var(m, "f", 4);
        let i = local_var(m, "i", 4);
        let ri = rd(m, i);
        let ret_i = m.stmt(Stmt::Return {
            e: Some(ri),
            span: span(),
        });
        let rix = rd(m, i);
        let sel = bit_at(m, x, 4, rix);
        let body = m.stmt_if(sel, ret_i, None);
        let lp = for_loop(m, i, 4, "4", body);
        let four = kw(m, 4, "4");
        let ret4 = m.stmt(Stmt::Return {
            e: Some(four),
            span: span(),
        });
        let all = m.stmt_block(&[lp, ret4]);
        let f = m.sub("f", Some(r), &[(PortDir::In, x)], all);
        let ra = rd(m, a);
        let c = call(m, f, &[ra], 4);
        asg(m, y, c)
    });
    let l = lowered(&ex);
    assert_eq!(l.diags, Vec::new());
    assert_clean(&l);
    for a in 0..16u128 {
        let want = (0..4u128).find(|i| (a >> i) & 1 == 1).unwrap_or(4);
        assert_eq!(run(&l, &[("a", a)])["y"], want, "a={a:#06b}");
    }
}

#[test]
fn assignment_inside_an_expression() {
    // y = (p = a) ^ b: the assignment is a value, and it also sets p.
    let mut b = ExBuilder::new();
    let t4 = b.bits(4, false, false);
    let mut m = b.module("t");
    let (a, bb) = (m.input("a", t4), m.input("b", t4));
    let (y, p) = (m.output("y", t4), m.output("p", t4));
    let (lp, ra) = (rd(&mut m, p), rd(&mut m, a));
    let ty = m.ty_of(lp);
    let inner = m.expr(Expr::Assign {
        lhs: lp,
        rhs: ra,
        nonblocking: false,
        op: None,
        ty,
        span: span(),
    });
    let rb = rd(&mut m, bb);
    let x = m.binary(BinOp::Xor, inner, rb);
    let s = asg(&mut m, y, x);
    m.proc_comb(s);
    m.done();
    let l = lowered(&b.finish(&[0]));
    assert_eq!(l.diags, Vec::new());
    assert_clean(&l);
    for a in 0..16u128 {
        for b in 0..16u128 {
            let out = run(&l, &[("a", a), ("b", b)]);
            assert_eq!((out["y"], out["p"]), (a ^ b, a), "a={a} b={b}");
        }
    }
}

#[test]
fn pure_call_in_a_conditional_arm_is_fine() {
    // y = en ? f(a) : f(b): the function has no side effect, so it runs on both arms.
    let ex = comb_module(|m, v| {
        let (a, b, en, y) = (v[0], v[1], v[5], v[6]);
        let f = add_function(m, "f", "1");
        let (ra, rb, ren) = (rd(m, a), rd(m, b), rd(m, en));
        let (c0, c1) = (call(m, f, &[ra], 4), call(m, f, &[rb], 4));
        let pick = m.cond(ren, c0, c1);
        asg(m, y, pick)
    });
    let l = lowered(&ex);
    assert_eq!(l.diags, Vec::new());
    assert_clean(&l);
    for en in 0..2u128 {
        let got = run(&l, &[("a", 3), ("b", 9), ("en", en)])["y"];
        assert_eq!(got, if en == 1 { 4 } else { 10 });
    }
}

#[test]
fn side_effect_in_a_conditional_operand_is_rtl0239() {
    // y = en ? g(a, p) : b with task-like g(input x, output o): the write of p would happen on
    // both arms.
    let ex = comb_module(|m, v| {
        let (a, b, en, y) = (v[0], v[1], v[5], v[6]);
        let x = local_var(m, "x", 4);
        let o = local_var(m, "o", 4);
        let g_ret = local_var(m, "g", 4);
        let (rx0, rx1) = (rd(m, x), rd(m, x));
        let (s0, s1) = (asg(m, o, rx0), asg(m, g_ret, rx1));
        let body = m.stmt_block(&[s0, s1]);
        let g = m.sub(
            "g",
            Some(g_ret),
            &[(PortDir::In, x), (PortDir::Out, o)],
            body,
        );
        let p = local_var(m, "p", 4);
        let _ = y;
        let (ra, rp, rb, ren) = (rd(m, a), rd(m, p), rd(m, b), rd(m, en));
        let c = call(m, g, &[ra, rp], 4);
        let pick = m.cond(ren, c, rb);
        asg(m, y, pick)
    });
    let d = one_error(&ex);
    assert_eq!(d.code(), RTL0239);
    assert_eq!(
        d.message,
        "the call of `g` writes a variable that is not its own, and it is an operand that may not run"
    );
    // An assignment on the right of `&&` is the same.
    let ex = comb_module(|m, v| {
        let (a, en, y) = (v[0], v[5], v[6]);
        let (ren, lhs, ra) = (rd(m, en), rd(m, y), rd(m, a));
        let ty = m.ty_of(lhs);
        let inner = m.expr(Expr::Assign {
            lhs,
            rhs: ra,
            nonblocking: false,
            op: None,
            ty,
            span: span(),
        });
        let both = m.binary(BinOp::Land, ren, inner);
        stmt_expr(m, both)
    });
    let d = one_error(&ex);
    assert_eq!(d.code(), RTL0239);
    assert_eq!(d.message, "an assignment is an operand that may not run");
}

// ----- more loops -----

/// The variables of a loops module: 8-bit inputs `a`, `b`, the 8-bit outputs `s1` to `s6`, and
/// the unpacked arrays that `foreach` walks.
struct Loops {
    a: u32,
    b: u32,
    s: Vec<u32>,
    asc: u32,
    desc: u32,
    two: u32,
}

/// A module with 8-bit inputs `a`, `b` and the 8-bit outputs `s1` to `s6`; `f` builds the body.
fn loops_module(f: impl FnOnce(&mut ModBuilder<'_>, &Loops) -> u32) -> Exchange {
    let mut b = ExBuilder::new();
    let t8 = b.bits(8, false, false);
    let (asc_t, desc_t) = (b.array(t8, 0, 3), b.array(t8, 3, 0));
    let row = b.array(t8, 0, 2);
    let two_t = b.array(row, 0, 1);
    let mut m = b.module("t");
    let v = Loops {
        a: m.input("a", t8),
        b: m.input("b", t8),
        s: (1..=6).map(|k| m.output(&format!("s{k}"), t8)).collect(),
        asc: m.var("asc", VarKind::Variable, asc_t),
        desc: m.var("desc", VarKind::Variable, desc_t),
        two: m.var("two", VarKind::Variable, two_t),
    };
    let body = f(&mut m, &v);
    m.proc_comb(body);
    m.done();
    b.finish(&[0])
}

fn assign_op(m: &mut ModBuilder<'_>, var: u32, op: BinOp, rhs: u32) -> u32 {
    let lhs = m.refv(var);
    let ty = m.ty_of(lhs);
    let e = m.expr(Expr::Assign {
        lhs,
        rhs,
        nonblocking: false,
        op: Some(op),
        ty,
        span: span(),
    });
    stmt_expr(m, e)
}

/// `var = 0;` for each of the variables.
fn zero(m: &mut ModBuilder<'_>, vars: &[u32], w: u32) -> Vec<u32> {
    vars.iter()
        .map(|v| {
            let z = kw(m, w, "0");
            asg(m, *v, z)
        })
        .collect()
}

#[test]
fn while_repeat_do_while_foreach_unrolled() {
    let ex = loops_module(|m, v| {
        let (a, b) = (v.a, v.b);
        let (s1, s2, s3, s4, s5, s6) = (v.s[0], v.s[1], v.s[2], v.s[3], v.s[4], v.s[5]);
        let mut all = Vec::new();
        // while (i < 3) begin s1 += a; i += 1; end
        let i = local_var(m, "i", 8);
        all.extend(zero(m, &[i, s1], 8));
        let (ri, k3) = (rd(m, i), kw(m, 8, "3"));
        let cond = m.binary(BinOp::Lt, ri, k3);
        let ra = rd(m, a);
        let add = assign_op(m, s1, BinOp::Add, ra);
        let one = kw(m, 8, "1");
        let step = assign_op(m, i, BinOp::Add, one);
        let body = m.stmt_block(&[add, step]);
        all.push(m.stmt(Stmt::While {
            cond,
            body,
            span: span(),
        }));
        // s2 = 1; repeat (4) s2 ^= b;
        let one = kw(m, 8, "1");
        all.push(asg(m, s2, one));
        let rb = rd(m, b);
        let body = assign_op(m, s2, BinOp::Xor, rb);
        let count = kw(m, 8, "4");
        all.push(m.stmt(Stmt::Repeat {
            count,
            body,
            span: span(),
        }));
        // do begin s3 += b; k += 1; end while (k < 2);
        let k = local_var(m, "k", 8);
        all.extend(zero(m, &[k, s3], 8));
        let rb = rd(m, b);
        let add = assign_op(m, s3, BinOp::Add, rb);
        let one = kw(m, 8, "1");
        let step = assign_op(m, k, BinOp::Add, one);
        let body = m.stmt_block(&[add, step]);
        let (rk, k2) = (rd(m, k), kw(m, 8, "2"));
        let cond = m.binary(BinOp::Lt, rk, k2);
        all.push(m.stmt(Stmt::DoWhile {
            body,
            cond,
            span: span(),
        }));
        // A do while whose condition is false at once still runs its body once.
        all.extend(zero(m, &[s6], 8));
        let one = kw(m, 8, "1");
        let body = assign_op(m, s6, BinOp::Add, one);
        let never = kw(m, 1, "0");
        all.push(m.stmt(Stmt::DoWhile {
            body,
            cond: never,
            span: span(),
        }));
        // foreach (asc[i]) s4 = s4 * 2 + i;   and the same over a descending array into s5.
        for (arr, s) in [(v.asc, s4), (v.desc, s5)] {
            let i = local_var(m, "j", 8);
            all.extend(zero(m, &[s], 8));
            let (rs, k2, ri) = (rd(m, s), kw(m, 8, "2"), rd(m, i));
            let mul = m.binary(BinOp::Mul, rs, k2);
            let sum = m.binary(BinOp::Add, mul, ri);
            let body = asg(m, s, sum);
            let array = rd(m, arr);
            all.push(m.stmt(Stmt::Foreach {
                array,
                vars: vec![Some(i)],
                body,
                span: span(),
            }));
        }
        m.stmt_block(&all)
    });
    let l = lowered(&ex);
    assert_eq!(l.diags, Vec::new());
    assert_clean(&l);
    // Everything but a and b is constant in the loops that do not read them.
    for a in [0u128, 1, 7, 100, 255] {
        for b in [0u128, 1, 3, 200, 255] {
            let out = run(&l, &[("a", a), ("b", b)]);
            assert_eq!(out["s1"], (3 * a) & 255, "while");
            assert_eq!(out["s2"], 1 ^ b ^ b ^ b ^ b, "repeat");
            assert_eq!(out["s3"], (2 * b) & 255, "do while runs 2 times");
            assert_eq!(out["s4"], 11, "ascending: ((0*2+0)*2+1)*2+2)*2+3");
            assert_eq!(out["s5"], 34, "descending: 3, 8, 17, 34");
            assert_eq!(out["s6"], 1, "a do while body runs once");
        }
    }
}

#[test]
fn two_dimensional_foreach_runs_the_last_dimension_fastest() {
    // foreach (two[i][j]) s1 = s1 * 8 + i * 3 + j;  with two[0:1][0:2]
    let ex = loops_module(|m, v| {
        let s1 = v.s[0];
        let (i, j) = (local_var(m, "i", 8), local_var(m, "j", 8));
        let mut all = zero(m, &[s1], 8);
        let (rs, k8) = (rd(m, s1), kw(m, 8, "8"));
        let mul = m.binary(BinOp::Mul, rs, k8);
        let (ri, k3) = (rd(m, i), kw(m, 8, "3"));
        let i3 = m.binary(BinOp::Mul, ri, k3);
        let sum = m.binary(BinOp::Add, mul, i3);
        let rj = rd(m, j);
        let sum = m.binary(BinOp::Add, sum, rj);
        let body = asg(m, s1, sum);
        let array = rd(m, v.two);
        all.push(m.stmt(Stmt::Foreach {
            array,
            vars: vec![Some(i), Some(j)],
            body,
            span: span(),
        }));
        // Zero the outputs that nothing else drives.
        for k in 1..6 {
            all.extend(zero(m, &[v.s[k]], 8));
        }
        let _ = (v.a, v.b);
        m.stmt_block(&all)
    });
    let l = lowered(&ex);
    let mut s = 0u128;
    for (i, j) in [(0u128, 0u128), (0, 1), (0, 2), (1, 0), (1, 1), (1, 2)] {
        s = (s * 8 + i * 3 + j) & 255;
    }
    assert_eq!(run(&l, &[("a", 0), ("b", 0)])["s1"], s);
    // A skipped dimension still iterates: foreach (two[i, ]) walks the first dimension.
    let ex = loops_module(|m, v| {
        let s1 = v.s[0];
        let i = local_var(m, "i", 8);
        let mut all = zero(m, &[s1], 8);
        let (rs, k8, ri) = (rd(m, s1), kw(m, 8, "8"), rd(m, i));
        let mul = m.binary(BinOp::Mul, rs, k8);
        let sum = m.binary(BinOp::Add, mul, ri);
        let body = asg(m, s1, sum);
        let array = rd(m, v.two);
        all.push(m.stmt(Stmt::Foreach {
            array,
            vars: vec![Some(i), None],
            body,
            span: span(),
        }));
        for k in 1..6 {
            all.extend(zero(m, &[v.s[k]], 8));
        }
        m.stmt_block(&all)
    });
    let l = lowered(&ex);
    // Dimension 0 has 2 values and dimension 1 has 3, so the body runs 6 times with i = 0, 0,
    // 0, 1, 1, 1.
    let mut s = 0u128;
    for i in [0u128, 0, 0, 1, 1, 1] {
        s = (s * 8 + i) & 255;
    }
    assert_eq!(run(&l, &[("a", 0), ("b", 0)])["s1"], s);
}

#[test]
fn foreach_without_dimensions_is_rtl0236() {
    let ex = comb_module(|m, v| {
        let (a, y) = (v[0], v[6]);
        let i = local_var(m, "i", 4);
        let array = rd(m, a);
        let z = kw(m, 4, "0");
        let body = asg(m, y, z);
        m.stmt(Stmt::Foreach {
            array,
            vars: vec![Some(i)],
            body,
            span: span(),
        })
    });
    let d = one_error(&ex);
    assert_eq!(d.code(), RTL0236);
    assert_eq!(
        d.message,
        "this `foreach` has 1 loop variables and its array has 0 dimensions"
    );
}

#[test]
fn foreach_over_packed_dimensions_and_unpacked_plus_packed() {
    // Packed array of structs / vectors: width 128, declared packed dim [3:0] (as `hw2reg.data_out`).
    let mut b = ExBuilder::new();
    let t8 = b.bits(8, false, false);
    let t_packed = b.bits_declared(128, false, false, &[[3, 0]]);
    let t_mixed = b.array(t_packed, 0, 1);
    let mut m = b.module("t");
    let p = m.input("p", t_packed);
    let u = m.input("u", t_mixed);
    let y1 = m.output("y1", t8);
    let y2 = m.output("y2", t8);
    let i = local_var(&mut m, "i", 8);
    let j = local_var(&mut m, "j", 8);
    let k = local_var(&mut m, "k", 8);
    let mut all = zero(&mut m, &[y1, y2], 8);
    // foreach (p[i]) y1 = (y1 << 2) | i  -> iterates i = 3, 2, 1, 0 -> 0b11_10_01_00 = 0xe4
    let (ry1, ri, two) = (rd(&mut m, y1), rd(&mut m, i), kw(&mut m, 8, "2"));
    let sh = m.binary(BinOp::Shl, ry1, two);
    let or = m.binary(BinOp::Or, sh, ri);
    let b1 = asg(&mut m, y1, or);
    let rp = rd(&mut m, p);
    all.push(m.stmt(Stmt::Foreach {
        array: rp,
        vars: vec![Some(i)],
        body: b1,
        span: span(),
    }));
    // foreach (u[j, k]) y2 = y2 + j + k  -> j in 0..=1, k in 3..=0 -> sum = 4*(0+1) + 2*(3+2+1+0) = 16
    let (ry2, rj, rk) = (rd(&mut m, y2), rd(&mut m, j), rd(&mut m, k));
    let s1 = m.binary(BinOp::Add, ry2, rj);
    let s2 = m.binary(BinOp::Add, s1, rk);
    let b2 = asg(&mut m, y2, s2);
    let ru = rd(&mut m, u);
    all.push(m.stmt(Stmt::Foreach {
        array: ru,
        vars: vec![Some(j), Some(k)],
        body: b2,
        span: span(),
    }));
    let blk = m.stmt_block(&all);
    m.proc_comb(blk);
    m.done();
    let l = lowered(&b.finish(&[0]));
    let out = run(&l, &[("p", 0), ("u", 0)]);
    assert_eq!(out["y1"], 0xe4);
    assert_eq!(out["y2"], 16);
}

#[test]
fn break_continue_in_unrolled_loop() {
    // for (i = 0; i < 8; i++) begin if (a[i]) continue; if (i == 5) break; y++; end
    let ex = comb_module(|m, v| {
        let y = v[6];
        let t8 = m.bits(8, false, false);
        let a8 = m.var("a8", VarKind::Variable, t8);
        let _ = a8;
        let i = local_var(m, "i", 8);
        let mut all = zero(m, &[y], 4);
        // a is 4 bits; the loop reads `a[i]` for i < 4 and the 4-bit input `d` for 4 to 7.
        let (a, d) = (v[0], v[3]);
        let ri = rd(m, i);
        let sel_a = bit_at(m, a, 4, ri);
        let cont = m.stmt(Stmt::Continue { span: span() });
        let skip = m.stmt_if(sel_a, cont, None);
        let (ri2, k5) = (rd(m, i), kw(m, 8, "5"));
        let at5 = eq(m, ri2, k5);
        let brk = m.stmt(Stmt::Break { span: span() });
        let stop = m.stmt_if(at5, brk, None);
        let one = kw(m, 4, "1");
        let tally = assign_op(m, y, BinOp::Add, one);
        let _ = d;
        let body = m.stmt_block(&[skip, stop, tally]);
        let lp = for_loop(m, i, 8, "8", body);
        all.push(lp);
        m.stmt_block(&all)
    });
    let l = lowered(&ex);
    assert_eq!(l.diags, Vec::new());
    assert_clean(&l);
    // a[i] for i >= 4 is out of range and reads 0 (4-state would read x; this is 2-state).
    for a in 0..16u128 {
        let mut y = 0u128;
        for i in 0..8u128 {
            let bit = if i < 4 { (a >> i) & 1 } else { 0 };
            if bit == 1 {
                continue;
            }
            if i == 5 {
                break;
            }
            y += 1;
        }
        assert_eq!(run(&l, &[("a", a)])["y"], y & 15, "a={a:#06b}");
    }
}

// ----- constructs, drivers, writes -----

#[test]
fn display_in_always_is_rtl0301() {
    // always_comb begin $display("x"); y = a; end: the call is ignored with a note.
    let mut b = ExBuilder::new();
    let t4 = b.bits(4, false, false);
    let use_ = b.construct("system", "$display", span());
    let mut m = b.module("t");
    let a = m.input("a", t4);
    let y = m.output("y", t4);
    let shown = m.stmt(Stmt::Unsupported { use_, span: span() });
    let ra = rd(&mut m, a);
    let set = asg(&mut m, y, ra);
    let body = m.stmt_block(&[shown, set]);
    m.proc_comb(body);
    m.done();
    let l = lowered(&b.finish(&[0]));
    let n = of(&l.diags, &RTL0301);
    assert_eq!(n.len(), 1, "{:#?}", l.diags);
    assert_eq!(n[0].severity(), Severity::Note);
    assert_eq!(n[0].payload["construct"], "$display");
    assert_eq!(n[0].payload["count"], 1);
    assert_eq!(run(&l, &[("a", 9)])["y"], 9);
    assert_clean(&l);
}

#[test]
fn statement_that_is_an_error_construct_is_rtl0302() {
    // A `forever` loop is a construct record, and the run fails before it builds anything.
    let mut b = ExBuilder::new();
    let t4 = b.bits(4, false, false);
    let use_ = b.construct("statement", "forever", span());
    let mut m = b.module("t");
    let _ = m.input("a", t4);
    let y = m.output("y", t4);
    let forever = m.stmt(Stmt::Unsupported { use_, span: span() });
    let z = kw(&mut m, 4, "0");
    let set = asg(&mut m, y, z);
    let body = m.stmt_block(&[forever, set]);
    m.proc_comb(body);
    m.done();
    let d = errors(&b.finish(&[0]));
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0].code().as_str(), "RTL0302");
}

/// A packed struct `s` of 8 bits with the fields `s.a = s[3:0]` and `s.b = s[7:4]`.
fn field(m: &mut ModBuilder<'_>, s: u32, lo: u32, width: u32) -> u32 {
    let base = m.refv(s);
    let ty = m.bits(width, false, false);
    m.expr(Expr::Member {
        base,
        lo,
        width,
        ty,
        span: span(),
    })
}

#[test]
fn disjoint_struct_fields_two_procs() {
    // always_comb s.a = x; always_comb s.b = s.a ^ y; o = s: no RTL0202 and no false cycle,
    // although the second procedure reads the field that the first drives.
    let mut b = ExBuilder::new();
    let (t4, t8) = (b.bits(4, false, false), b.bits(8, false, false));
    let mut m = b.module("t");
    let (x, yy) = (m.input("x", t4), m.input("y", t4));
    let o = m.output("o", t8);
    let s = m.var("s", VarKind::Variable, t8);
    let (la, rx) = (field(&mut m, s, 0, 4), rd(&mut m, x));
    let p1 = m.stmt_assign(la, rx, false);
    m.proc_comb(p1);
    let (lb, sa, ry) = (
        field(&mut m, s, 4, 4),
        field(&mut m, s, 0, 4),
        rd(&mut m, yy),
    );
    let xor = m.binary(BinOp::Xor, sa, ry);
    let p2 = m.stmt_assign(lb, xor, false);
    m.proc_comb(p2);
    let (lo, rs) = (rd(&mut m, o), rd(&mut m, s));
    m.assign(lo, rs);
    m.done();
    let l = lowered(&b.finish(&[0]));
    assert_eq!(l.diags, Vec::new());
    assert_clean(&l);
    for x in 0..16u128 {
        for y in 0..16u128 {
            assert_eq!(
                run(&l, &[("x", x), ("y", y)])["o"],
                ((x ^ y) << 4) | x,
                "x={x} y={y}"
            );
        }
    }
}

#[test]
fn overlapping_procedures_are_rtl0202() {
    // Two procedures drive y, one of them through a select that overlaps.
    let mut b = ExBuilder::new();
    let t4 = b.bits(4, false, false);
    let mut m = b.module("t");
    let (a, bb) = (m.input("a", t4), m.input("b", t4));
    let y = m.output("y", t4);
    let ra = rd(&mut m, a);
    let p1 = asg(&mut m, y, ra);
    m.proc_comb(p1);
    let (lo, rb) = (part(&mut m, y, 4, 1, 0), rd(&mut m, bb));
    let lo_part = m.bits(2, false, false);
    let _ = lo_part;
    let rb2 = part(&mut m, bb, 4, 1, 0);
    let _ = rb;
    let p2 = m.stmt_assign(lo, rb2, false);
    m.proc_comb(p2);
    m.done();
    let d = one_error(&b.finish(&[0]));
    assert_eq!(d.code(), RTL0202);
    assert_eq!(
        d.message,
        "bits [1:0] of `y` have more than one driver: the `always_comb` procedure at test.sv:0..0 and the `always_comb` procedure at test.sv:0..0"
    );
    assert_eq!(d.payload["drivers"], serde_json::json!(["comb", "comb"]));
}

#[test]
fn a_procedure_and_an_assign_are_rtl0202() {
    let mut b = ExBuilder::new();
    let t4 = b.bits(4, false, false);
    let mut m = b.module("t");
    let a = m.input("a", t4);
    let y = m.output("y", t4);
    let ra = rd(&mut m, a);
    let p1 = asg(&mut m, y, ra);
    m.proc_comb(p1);
    let (ly, ra2) = (rd(&mut m, y), rd(&mut m, a));
    m.assign(ly, ra2);
    m.done();
    let d = one_error(&b.finish(&[0]));
    assert_eq!(d.code(), RTL0202);
    assert_eq!(d.payload["drivers"], serde_json::json!(["assign", "comb"]));
}

#[test]
fn computed_index_write_decodes() {
    // always_comb begin y = 0; y[i +: 2] = x; end with a 3-bit i and an 8-bit y. A start whose
    // window leaves y writes nothing (IEEE 1800-2023 7.4.5).
    let mut b = ExBuilder::new();
    let (t2, t3, t8) = (
        b.bits(2, false, false),
        b.bits(3, false, false),
        b.bits(8, false, false),
    );
    let mut m = b.module("t");
    let (i, x) = (m.input("i", t3), m.input("x", t2));
    let y = m.output("y", t8);
    let z = kw(&mut m, 8, "0");
    let s0 = asg(&mut m, y, z);
    let (base, start, rx) = (m.refv(y), m.refv(i), m.refv(x));
    let lhs = m.expr(Expr::Part {
        base,
        start,
        width: 2,
        dir: crate::exchange::model::PartDir::Up,
        left: 7,
        right: 0,
        elem: 1,
        ty: t2,
        span: span(),
    });
    let s1 = m.stmt_assign(lhs, rx, false);
    let body = m.stmt_block(&[s0, s1]);
    m.proc_comb(body);
    m.done();
    let l = lowered(&b.finish(&[0]));
    assert_eq!(l.diags, Vec::new());
    assert_clean(&l);
    for i in 0..8u128 {
        for x in 0..4u128 {
            // The bits of the window that are inside y are written.
            let want = (x << i) & 0xff;
            assert_eq!(run(&l, &[("i", i), ("x", x)])["y"], want, "i={i} x={x}");
        }
    }
    // A single bit: y[i] = 1 with the other bits at their default.
    let mut b = ExBuilder::new();
    let (t1, t3, t8) = (
        b.bits(1, false, false),
        b.bits(3, false, false),
        b.bits(8, false, false),
    );
    let mut m = b.module("t");
    let i = m.input("i", t3);
    let y = m.output("y", t8);
    let z = kw(&mut m, 8, "0");
    let s0 = asg(&mut m, y, z);
    let ri = rd(&mut m, i);
    let lhs = bit_at(&mut m, y, 8, ri);
    let one = m.konst(t1, "1");
    let s1 = m.stmt_assign(lhs, one, false);
    let body = m.stmt_block(&[s0, s1]);
    m.proc_comb(body);
    m.done();
    let l = lowered(&b.finish(&[0]));
    assert_clean(&l);
    for i in 0..8u128 {
        assert_eq!(run(&l, &[("i", i)])["y"], 1 << i, "i={i}");
    }
}

#[test]
fn computed_index_write_above_the_limit_is_rtl0237() {
    // A write of 2049 bits into a variable of 4096 bits: 8 392 704 ops, above 4 194 304.
    let mut b = ExBuilder::new();
    let (t12, tw, tv) = (
        b.bits(12, false, false),
        b.bits(2049, false, false),
        b.bits(4096, false, false),
    );
    let mut m = b.module("t");
    let (i, x) = (m.input("i", t12), m.input("x", tw));
    let y = m.output("y", tv);
    let z = kw(&mut m, 4096, "0");
    let s0 = asg(&mut m, y, z);
    let (base, start, rx) = (m.refv(y), m.refv(i), m.refv(x));
    let lhs = m.expr(Expr::Part {
        base,
        start,
        width: 2049,
        dir: crate::exchange::model::PartDir::Up,
        left: 4095,
        right: 0,
        elem: 1,
        ty: tw,
        span: span(),
    });
    let s1 = m.stmt_assign(lhs, rx, false);
    let body = m.stmt_block(&[s0, s1]);
    m.proc_comb(body);
    m.done();
    let d = one_error(&b.finish(&[0]));
    assert_eq!(d.code(), RTL0237);
    assert_eq!(
        d.message,
        "a write to `y` with a computed index needs 8392704 ops, above the limit of 4194304"
    );
}

#[test]
fn compound_assignments_and_increment() {
    // y = a; y += b; y <<= 1; y ^= c; y -= 1; y *= 3; y &= 4'he; y |= 1; y++; y /= 2; y %= 5;
    let ex = comb_module(|m, v| {
        let (a, b, c, y) = (v[0], v[1], v[2], v[6]);
        let ra = rd(m, a);
        let mut all = vec![asg(m, y, ra)];
        let rb = rd(m, b);
        all.push(assign_op(m, y, BinOp::Add, rb));
        let k1 = kw(m, 2, "1");
        all.push(assign_op(m, y, BinOp::Shl, k1));
        let rc = rd(m, c);
        all.push(assign_op(m, y, BinOp::Xor, rc));
        let one = kw(m, 4, "1");
        all.push(assign_op(m, y, BinOp::Sub, one));
        let three = kw(m, 4, "3");
        all.push(assign_op(m, y, BinOp::Mul, three));
        let e = kw(m, 4, "e");
        all.push(assign_op(m, y, BinOp::And, e));
        let one = kw(m, 4, "1");
        all.push(assign_op(m, y, BinOp::Or, one));
        all.push({
            let e = inc(m, y, 4);
            stmt_expr(m, e)
        });
        let two = kw(m, 4, "2");
        all.push(assign_op(m, y, BinOp::Div, two));
        let five = kw(m, 4, "5");
        all.push(assign_op(m, y, BinOp::Mod, five));
        m.stmt_block(&all)
    });
    let l = lowered(&ex);
    assert_eq!(l.diags, Vec::new());
    assert_clean(&l);
    for a in 0..16u128 {
        for b in 0..16u128 {
            for c in [0u128, 5, 10, 15] {
                let mut y = a;
                y = (y + b) & 15;
                y = (y << 1) & 15;
                y ^= c;
                y = y.wrapping_sub(1) & 15;
                y = (y * 3) & 15;
                y &= 0xe;
                y |= 1;
                y = (y + 1) & 15;
                y /= 2;
                y %= 5;
                assert_eq!(
                    run(&l, &[("a", a), ("b", b), ("c", c)])["y"],
                    y,
                    "a={a} b={b} c={c}"
                );
            }
        }
    }
}

#[test]
fn local_read_before_assignment_is_rtl0235() {
    // always_comb begin logic [3:0] t; y = t + a; end
    let ex = comb_module(|m, v| {
        let (a, y) = (v[0], v[6]);
        let t = local_var(m, "t", 4);
        let decl = local(m, t);
        let (rt, ra) = (rd(m, t), rd(m, a));
        let sum = m.binary(BinOp::Add, rt, ra);
        let set = asg(m, y, sum);
        m.stmt_block(&[decl, set])
    });
    let l = lowered(&ex);
    let w = of(&l.diags, &RTL0235);
    assert_eq!(w.len(), 1, "{:#?}", l.diags);
    assert_eq!(w[0].severity(), Severity::Warning);
    assert_eq!(
        w[0].message,
        "bits [3:0] of the local variable `t` are read before they are assigned on some path; they read as the default of IEEE 1800-2023 Table 6-7"
    );
    // The default of a two-state type is 0.
    assert_eq!(run(&l, &[("a", 6)])["y"], 6);
}

#[test]
fn local_with_initial_value() {
    // always_comb begin logic [3:0] t = a + 1; y = t ^ b; end
    let ex = comb_module(|m, v| {
        let (a, b, y) = (v[0], v[1], v[6]);
        let t = local_var(m, "t", 4);
        let (ra, one) = (rd(m, a), kw(m, 4, "1"));
        let sum = m.binary(BinOp::Add, ra, one);
        let decl = local_init(m, t, sum);
        let (rt, rb) = (rd(m, t), rd(m, b));
        let x = m.binary(BinOp::Xor, rt, rb);
        let set = asg(m, y, x);
        m.stmt_block(&[decl, set])
    });
    let l = lowered(&ex);
    assert_eq!(l.diags, Vec::new());
    assert_clean(&l);
    for a in 0..16u128 {
        assert_eq!(run(&l, &[("a", a), ("b", 5)])["y"], ((a + 1) & 15) ^ 5);
    }
}

#[test]
fn jump_outside_its_construct_is_refused_by_the_lowering_too() {
    // The checker refuses these exchanges; the lowering does not rely on that. A `break` in a
    // loop, with the loop turned into a block, and with the break turned into a `return`.
    let valid = comb_module(|m, v| {
        let y = v[6];
        let z = kw(m, 4, "0");
        let set = asg(m, y, z);
        let brk = m.stmt(Stmt::Break { span: span() });
        let lp = m.stmt(Stmt::For {
            init: vec![],
            cond: None,
            step: vec![],
            body: brk,
            span: span(),
        });
        m.stmt_block(&[set, lp])
    });
    let find = |e: &Exchange, f: fn(&Stmt) -> bool| e.modules[0].stmts.iter().position(f).unwrap();
    let lp = find(&valid, |s| matches!(s, Stmt::For { .. }));
    let brk = find(&valid, |s| matches!(s, Stmt::Break { .. }));
    let mut ex = valid.clone();
    ex.modules[0].stmts[lp] = Stmt::Block {
        items: vec![u32::try_from(brk).unwrap()],
        span: span(),
    };
    let d = one_error(&ex);
    assert_eq!(d.code(), JUMP_OUTSIDE);
    assert_eq!(d.message, "`break` is not inside a loop");
    let mut ex = valid;
    ex.modules[0].stmts[brk] = Stmt::Return {
        e: None,
        span: span(),
    };
    let d = one_error(&ex);
    assert_eq!(d.code(), JUMP_OUTSIDE);
    assert_eq!(d.message, "`return` is not inside a subroutine");
}

#[test]
fn case_inside_and_local_loop_variable_unused_after_break() {
    // case (a) inside 4'b1?0?: y = b; default y = c: the wildcard item is a masked compare.
    let ex = comb_module(|m, v| {
        let (a, b, c, y) = (v[0], v[1], v[2], v[6]);
        let sel = rd(m, a);
        let t4 = m.bits(4, false, true);
        let item = m.xconst(t4, "8", "5", "0");
        let (rb, rc) = (rd(m, b), rd(m, c));
        let (s0, s1) = (asg(m, y, rb), asg(m, y, rc));
        stmt_case(
            m,
            CaseKind::Inside,
            Check::None,
            sel,
            &[(&[item], s0)],
            Some(s1),
        )
    });
    let l = lowered(&ex);
    assert_eq!(l.diags, Vec::new());
    assert_clean(&l);
    for a in 0..16u128 {
        let hit = a & 0b1010 == 0b1000;
        assert_eq!(
            run(&l, &[("a", a), ("b", 3), ("c", 6)])["y"],
            if hit { 3 } else { 6 },
            "a={a:#06b}"
        );
    }
}

#[test]
fn always_with_edge_events_is_a_register() {
    // always @(posedge clk or negedge rst_n) if (!rst_n) q <= 0; else q <= d;
    let ex = ff_module(|m, v| {
        let c = not_of(m, v.rst_n);
        let r = q_reset_zero(m, v);
        let n = q_next_d(m, v);
        let body = m.stmt_if(c, r, Some(n));
        let (ck, rn) = (rd(m, v.clk), rd(m, v.rst_n));
        m.proc_events(ProcKind::Always, &[(Edge::Pos, ck), (Edge::Neg, rn)], body);
    });
    let l = lowered(&ex);
    assert_eq!(l.diags, Vec::new());
    assert_clean(&l);
    assert_eq!(count(&l, OpKind::Reg), 1);
    assert!(text(&l).contains("rst async"));
}

#[test]
fn nonblocking_to_a_vector_part_makes_a_register_of_that_part() {
    // always_ff @(posedge clk) qw[3:0] <= d;
    let ex = ff_module_with(&[("qw", 8)], |m, v| {
        let lo = part(m, v.extra[0], 8, 3, 0);
        let rdd = rd(m, v.d);
        let s = m.stmt_assign(lo, rdd, true);
        let ck = rd(m, v.clk);
        m.proc_ff(Edge::Pos, ck, s);
        let (z, rq) = (kw(m, 4, "0"), rd(m, v.q));
        m.assign(rq, z);
    });
    let l = lowered(&ex);
    // Only bits [3:0] have a driver, a register of 4 bits; the others are undriven.
    let w = of(&l.diags, &crate::codes::RTL0203);
    assert_eq!(w.len(), 1, "{:#?}", l.diags);
    assert_eq!(w[0].payload["ranges"], serde_json::json!([[4, 8]]));
    assert_clean(&l);
    assert_eq!(count(&l, OpKind::Reg), 1);
    assert!(text(&l).contains("reg"));
    let regs = storage(&l, OpKind::Reg);
    let mut state = Storage::new();
    state.insert(regs[0], 0x5);
    let (out, next) = run_state(&l, &[("d", 0xa)], &state);
    assert_eq!((out["qw"] & 0xf, next[&regs[0]]), (0x5, 0xa));
}

#[test]
fn nonblocking_writes_in_an_unrolled_loop_make_one_register() {
    // always_ff @(posedge clk) for (i = 0; i < 4; i++) q[i] <= d[3 - i]; reverses the bits.
    let ex = ff_module(|m, v| {
        let i = local_var(m, "i", 8);
        let qi = {
            let base = m.refv(v.q);
            let idx = m.refv(i);
            let ty = m.bits(1, false, false);
            m.expr(Expr::Index {
                base,
                index: idx,
                left: 3,
                right: 0,
                elem: 1,
                ty,
                span: span(),
            })
        };
        let di = {
            let base = m.refv(v.d);
            let (k3, ri) = (kw(m, 8, "3"), m.refv(i));
            let idx = m.binary(BinOp::Sub, k3, ri);
            let ty = m.bits(1, false, false);
            m.expr(Expr::Index {
                base,
                index: idx,
                left: 3,
                right: 0,
                elem: 1,
                ty,
                span: span(),
            })
        };
        let body = m.stmt_assign(qi, di, true);
        let lp = for_loop(m, i, 8, "4", body);
        let ck = rd(m, v.clk);
        m.proc_ff(Edge::Pos, ck, lp);
    });
    let l = lowered(&ex);
    assert_eq!(l.diags, Vec::new());
    assert_clean(&l);
    assert_eq!(count(&l, OpKind::Reg), 1, "{}", text(&l));
    let regs = storage(&l, OpKind::Reg);
    for d in 0..16u128 {
        let (_, next) = run_state(&l, &[("d", d)], &Storage::new());
        let rev = ((d & 1) << 3) | ((d & 2) << 1) | ((d & 4) >> 1) | ((d & 8) >> 3);
        assert_eq!(next[&regs[0]], rev, "d={d:#06b}");
    }
}

#[test]
fn case_on_a_loop_variable_is_decided_while_unrolling() {
    // for (i = 0; i < 4; i++) case (i) 0: y[0] = a[0]; 1: y[1] = b[0]; default: y[i] = 1;
    // The selector is a constant in every iteration, so no compare is made.
    let ex = comb_module(|m, v| {
        let (a, b, y) = (v[0], v[1], v[6]);
        let i = local_var(m, "i", 8);
        let mut all = zero(m, &[y], 4);
        let ri = rd(m, i);
        let (k0, k1) = (kw(m, 8, "0"), kw(m, 8, "1"));
        let (l0, ra0) = (bit(m, y, 4, 0), bit(m, a, 4, 0));
        let s0 = m.stmt_assign(l0, ra0, false);
        let (l1, rb0) = (bit(m, y, 4, 1), bit(m, b, 4, 0));
        let s1 = m.stmt_assign(l1, rb0, false);
        let (ri2, one) = (rd(m, i), kw(m, 1, "1"));
        let li = bit_at(m, y, 4, ri2);
        let sd = m.stmt_assign(li, one, false);
        let case = stmt_case(
            m,
            CaseKind::Case,
            Check::None,
            ri,
            &[(&[k0], s0), (&[k1], s1)],
            Some(sd),
        );
        all.push(for_loop(m, i, 8, "4", case));
        m.stmt_block(&all)
    });
    let l = lowered(&ex);
    assert_eq!(l.diags, Vec::new());
    assert_clean(&l);
    assert_eq!(count(&l, OpKind::Icmp), 0, "{}", text(&l));
    assert_eq!(count(&l, OpKind::Mux), 0, "{}", text(&l));
    for a in 0..2u128 {
        for b in 0..2u128 {
            assert_eq!(
                run(&l, &[("a", a), ("b", b)])["y"],
                a | (b << 1) | 0b1100,
                "a={a} b={b}"
            );
        }
    }
}

#[test]
fn assignment_width_mismatch_is_rtl0106() {
    // y = a[1:0] with the types lying about it.
    let ex = comb_module(|m, v| {
        let (a, y) = (v[0], v[6]);
        let lo = part(m, a, 4, 1, 0);
        asg(m, y, lo)
    });
    let d = one_error(&ex);
    assert_eq!(d.code(), crate::codes::WIDTH_RULE);
    assert_eq!(
        d.message,
        "the assignment gives 2 bits to a target of 4 bits"
    );
}

#[test]
fn deep_call_chain_no_stack_overflow() {
    // f0(x) = x; f_k(x) = f_{k-1}(x) + 1 for k up to 3000: the inline stack is explicit.
    let n = 3000u32;
    let ex = comb_module(|m, v| {
        let (a, y) = (v[0], v[6]);
        let x0 = local_var(m, "x", 4);
        let r0 = local_var(m, "f", 4);
        let rx = rd(m, x0);
        let body = asg(m, r0, rx);
        let mut last = m.sub("f0", Some(r0), &[(PortDir::In, x0)], body);
        for k in 1..=n {
            let x = local_var(m, "x", 4);
            let r = local_var(m, "f", 4);
            let rx = rd(m, x);
            let inner = call(m, last, &[rx], 4);
            let one = kw(m, 4, "1");
            let sum = m.binary(BinOp::Add, inner, one);
            let body = asg(m, r, sum);
            last = m.sub(&format!("f{k}"), Some(r), &[(PortDir::In, x)], body);
        }
        let ra = rd(m, a);
        let c = call(m, last, &[ra], 4);
        asg(m, y, c)
    });
    let l = lowered(&ex);
    assert_eq!(l.diags, Vec::new());
    for a in [0u128, 5, 15] {
        assert_eq!(run(&l, &[("a", a)])["y"], (a + u128::from(n)) & 15, "a={a}");
    }
}

// ----- random programs -----

/// A small deterministic generator (xorshift): the same seed gives the same programs.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }

    /// An index below `n`.
    fn index(&mut self, n: usize) -> usize {
        usize::try_from(self.below(u64::try_from(n).unwrap_or(1))).unwrap_or(0)
    }

    /// A value below `n`, which is at most 256.
    fn small(&mut self, n: u64) -> u8 {
        u8::try_from(self.below(n)).unwrap_or(0)
    }
}

/// The variables of a random program. `X`, `J` and `T` are the argument, the loop variable and a
/// local of the function `f`, `I` is the loop variable of the procedure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum V {
    A,
    B,
    Y,
    Z,
    I,
    X,
    J,
    T,
}

/// A 4-bit expression.
#[derive(Clone, Debug)]
enum Ex {
    Var(V),
    K(u8),
    Bin(BinOp, Box<Ex>, Box<Ex>),
    Not(Box<Ex>),
    Cond(Box<Cn>, Box<Ex>, Box<Ex>),
}

/// A one-bit condition.
#[derive(Clone, Debug)]
enum Cn {
    C,
    Eq(Ex, Ex),
    Lt(Ex, Ex),
    Any(Ex),
}

/// A statement.
#[derive(Clone, Debug)]
enum St {
    /// `var = e` or `var <= e`.
    Set(V, Ex, bool),
    /// `var = f(e)` or `var <= f(e)`.
    Call(V, Ex, bool),
    If(Cn, Box<St>, Option<Box<St>>),
    Case {
        kind: CaseKind,
        check: Check,
        items: Vec<St>,
        default: Option<Box<St>>,
    },
    /// `for (v = 0; v < n; v++) body`.
    For(V, u8, Box<St>),
    Break,
    Continue,
    Return(Ex),
    Block(Vec<St>),
}

struct Gen<'r> {
    rng: &'r mut Rng,
    ff: bool,
    /// Allow `unique` and `unique0`, whose violations are don't cares.
    checks: bool,
    /// Generating the body of the function `f`.
    in_fn: bool,
}

impl Gen<'_> {
    /// The loop variable of the code that is generated.
    fn lv(&self) -> V {
        if self.in_fn { V::J } else { V::I }
    }

    fn ex(&mut self, depth: u32) -> Ex {
        let pick = if depth == 0 {
            self.rng.below(6)
        } else {
            self.rng.below(11)
        };
        match pick {
            0 => Ex::Var(V::A),
            1 => Ex::Var(V::B),
            2 => Ex::Var(V::Y),
            3 => Ex::Var(V::Z),
            4 => Ex::Var(if self.in_fn {
                [V::X, V::T, V::J][self.rng.index(3)]
            } else {
                self.lv()
            }),
            5 | 6 => Ex::K(self.rng.small(16)),
            7 => {
                let op = [
                    BinOp::Add,
                    BinOp::Xor,
                    BinOp::And,
                    BinOp::Or,
                    BinOp::Sub,
                    BinOp::Mul,
                ][self.rng.index(6)];
                Ex::Bin(
                    op,
                    Box::new(self.ex(depth - 1)),
                    Box::new(self.ex(depth - 1)),
                )
            }
            8 | 9 => Ex::Not(Box::new(self.ex(depth - 1))),
            _ => Ex::Cond(
                Box::new(self.cn(depth - 1)),
                Box::new(self.ex(depth - 1)),
                Box::new(self.ex(depth - 1)),
            ),
        }
    }

    fn cn(&mut self, depth: u32) -> Cn {
        match self.rng.below(5) {
            0 => Cn::C,
            1 => Cn::Eq(self.ex(depth), self.ex(depth)),
            2 => Cn::Lt(self.ex(depth), self.ex(depth)),
            3 => Cn::Any(self.ex(depth)),
            _ => Cn::Lt(Ex::Var(self.lv()), Ex::K(2)),
        }
    }

    fn st(&mut self, depth: u32, loops: u32) -> St {
        let pick = if depth == 0 {
            self.rng.below(2)
        } else {
            self.rng.below(10)
        };
        match pick {
            0 | 1 => {
                let var = if self.in_fn {
                    [V::Y, V::Z, V::T, V::T][self.rng.index(4)]
                } else if self.rng.below(2) == 0 {
                    V::Y
                } else {
                    V::Z
                };
                let nb = self.ff && !self.in_fn && self.rng.below(2) == 0;
                St::Set(var, self.ex(2), nb)
            }
            2 => St::If(
                self.cn(1),
                Box::new(self.st(depth - 1, loops)),
                (self.rng.below(2) == 0).then(|| Box::new(self.st(depth - 1, loops))),
            ),
            3 => {
                let n = 1 + self.rng.below(3);
                let items = (0..n).map(|_| self.st(depth - 1, loops)).collect();
                let kinds = [
                    CaseKind::Case,
                    CaseKind::Casez,
                    CaseKind::Casex,
                    CaseKind::Inside,
                ];
                let checks = if self.checks {
                    vec![Check::None, Check::Unique, Check::Unique0, Check::Priority]
                } else {
                    vec![Check::None, Check::Priority]
                };
                St::Case {
                    kind: kinds[self.rng.index(4)],
                    check: checks[self.rng.index(checks.len())],
                    items,
                    default: (self.rng.below(2) == 0).then(|| Box::new(self.st(depth - 1, loops))),
                }
            }
            4 if loops < 2 => St::For(
                self.lv(),
                self.rng.small(5),
                Box::new(self.st(depth - 1, loops + 1)),
            ),
            5 if loops > 0 => {
                let jump = |g: &mut Self| {
                    if g.rng.below(2) == 0 {
                        St::Break
                    } else {
                        St::Continue
                    }
                };
                match self.rng.below(3) {
                    0 => St::If(self.cn(1), Box::new(jump(self)), None),
                    1 => St::If(
                        self.cn(1),
                        Box::new(self.st(depth - 1, loops)),
                        Some(Box::new(jump(self))),
                    ),
                    _ => St::If(self.cn(1), Box::new(jump(self)), Some(Box::new(jump(self)))),
                }
            }
            6 if self.in_fn => St::If(self.cn(1), Box::new(St::Return(self.ex(2))), None),
            7 if self.in_fn && self.rng.below(2) == 0 => St::Return(self.ex(2)),
            8 if !self.in_fn => {
                let var = if self.rng.below(2) == 0 { V::Y } else { V::Z };
                St::Call(var, self.ex(2), self.ff && self.rng.below(2) == 0)
            }
            _ => {
                let n = 1 + self.rng.below(3);
                St::Block((0..n).map(|_| self.st(depth - 1, loops)).collect())
            }
        }
    }
}

/// The variables of the module of a random program.
struct Vars {
    clk: u32,
    a: u32,
    b: u32,
    c: u32,
    y: u32,
    z: u32,
    i: u32,
    x: u32,
    j: u32,
    t: u32,
    /// The index of `f` in the subroutines.
    f: u32,
}

impl Vars {
    fn of(&self, v: V) -> u32 {
        match v {
            V::A => self.a,
            V::B => self.b,
            V::Y => self.y,
            V::Z => self.z,
            V::I => self.i,
            V::X => self.x,
            V::J => self.j,
            V::T => self.t,
        }
    }
}

fn build_ex(m: &mut ModBuilder<'_>, v: &Vars, e: &Ex) -> u32 {
    match e {
        Ex::Var(x) => rd(m, v.of(*x)),
        Ex::K(k) => kw(m, 4, &format!("{k:x}")),
        Ex::Bin(op, l, r) => {
            let (l, r) = (build_ex(m, v, l), build_ex(m, v, r));
            m.binary(*op, l, r)
        }
        Ex::Not(x) => {
            let x = build_ex(m, v, x);
            m.unary(UnaryOp::Not, x)
        }
        Ex::Cond(c, l, r) => {
            let (c, l, r) = (build_cn(m, v, c), build_ex(m, v, l), build_ex(m, v, r));
            m.cond(c, l, r)
        }
    }
}

fn build_cn(m: &mut ModBuilder<'_>, v: &Vars, c: &Cn) -> u32 {
    match c {
        Cn::C => rd(m, v.c),
        Cn::Eq(l, r) => {
            let (l, r) = (build_ex(m, v, l), build_ex(m, v, r));
            eq(m, l, r)
        }
        Cn::Lt(l, r) => {
            let (l, r) = (build_ex(m, v, l), build_ex(m, v, r));
            m.binary(BinOp::Lt, l, r)
        }
        Cn::Any(x) => {
            let x = build_ex(m, v, x);
            m.unary(UnaryOp::OrR, x)
        }
    }
}

fn build_st(m: &mut ModBuilder<'_>, v: &Vars, s: &St) -> u32 {
    match s {
        St::Set(var, e, nb) => {
            let e = build_ex(m, v, e);
            let l = rd(m, v.of(*var));
            m.stmt_assign(l, e, *nb)
        }
        St::Call(var, e, nb) => {
            let arg = build_ex(m, v, e);
            let c = call(m, v.f, &[arg], 4);
            let l = rd(m, v.of(*var));
            m.stmt_assign(l, c, *nb)
        }
        St::If(c, t, e) => {
            let c = build_cn(m, v, c);
            let t = build_st(m, v, t);
            let e = e.as_ref().map(|e| build_st(m, v, e));
            m.stmt_if(c, t, e)
        }
        St::Case {
            kind,
            check,
            items,
            default,
        } => {
            let base = rd(m, v.a);
            let ty = m.bits(2, false, false);
            let sel = m.expr(Expr::Range {
                base,
                msb: 1,
                lsb: 0,
                left: 3,
                right: 0,
                elem: 1,
                ty,
                span: span(),
            });
            let keys: Vec<u32> = (0..items.len())
                .map(|k| kw(m, 2, &format!("{k:x}")))
                .collect();
            let bodies: Vec<u32> = items.iter().map(|b| build_st(m, v, b)).collect();
            let default = default.as_ref().map(|d| build_st(m, v, d));
            let list: Vec<(&[u32], u32)> =
                (0..keys.len()).map(|k| (&keys[k..=k], bodies[k])).collect();
            stmt_case(m, *kind, *check, sel, &list, default)
        }
        St::For(var, n, body) => {
            let body = build_st(m, v, body);
            for_loop(m, v.of(*var), 4, &format!("{n:x}"), body)
        }
        St::Break => m.stmt(Stmt::Break { span: span() }),
        St::Continue => m.stmt(Stmt::Continue { span: span() }),
        St::Return(e) => {
            let e = build_ex(m, v, e);
            m.stmt(Stmt::Return {
                e: Some(e),
                span: span(),
            })
        }
        St::Block(items) => {
            let items: Vec<u32> = items.iter().map(|b| build_st(m, v, b)).collect();
            m.stmt_block(&items)
        }
    }
}

/// A module `t` with the inputs `clk`, `a`, `b`, `c`, the outputs `y`, `z`, the function `f` with
/// the body `func` and a procedure of kind `kind` (0 `always_comb`, 1 `always_latch`, 2
/// `always_ff`) with the body `body`.
fn program(kind: u32, func: &St, body: impl FnOnce(&mut ModBuilder<'_>, &Vars) -> u32) -> Exchange {
    let mut b = ExBuilder::new();
    let (t1, t4) = (b.bits(1, false, false), b.bits(4, false, false));
    let mut m = b.module("t");
    let mut v = Vars {
        clk: m.input("clk", t1),
        a: m.input("a", t4),
        b: m.input("b", t4),
        c: m.input("c", t1),
        y: m.output("y", t4),
        z: m.output("z", t4),
        i: 0,
        x: m.var("x", VarKind::Local, t4),
        j: m.var("j", VarKind::Local, t4),
        t: m.var("t", VarKind::Local, t4),
        f: 0,
    };
    let ret = m.var("f", VarKind::Local, t4);
    // The function declares its loop variable, so every call starts it afresh.
    let fbody = build_st(&mut m, &v, func);
    v.f = m.sub("f", Some(ret), &[(PortDir::In, v.x)], fbody);
    v.i = m.var("i", VarKind::Local, t4);
    let body = body(&mut m, &v);
    match kind {
        0 => {
            m.proc_comb(body);
        }
        1 => {
            m.proc_latch(body);
        }
        _ => {
            let ck = rd(&mut m, v.clk);
            m.proc_ff(Edge::Pos, ck, body);
        }
    }
    m.done();
    b.finish(&[0])
}

#[test]
fn random_procedures_never_panic_and_verify() {
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    let mut lowered_ok = 0;
    for round in 0..300 {
        let kind = round % 3;
        let func = Gen {
            rng: &mut rng,
            ff: false,
            checks: true,
            in_fn: true,
        }
        .st(3, 0);
        let st = Gen {
            rng: &mut rng,
            ff: kind == 2,
            checks: true,
            in_fn: false,
        }
        .st(4, 0);
        let ex = program(kind, &func, |m, v| build_st(m, v, &st));
        // No panic, whatever the program; an accepted program verifies, apart from a cycle
        // that the program really has.
        if let Ok(l) = lower(&ex, &OPTS, None) {
            lowered_ok += 1;
            let r = verify(&l);
            for d in &r.diags {
                assert!(
                    d.code().as_str() == "WRD0104" || d.severity() == Severity::Note,
                    "round {round}: {d:?}\n{func:#?}\n{st:#?}\n{}",
                    text(&l)
                );
            }
        }
    }
    // Most programs are valid; the others have an infinite loop, a loop that a data-dependent
    // `break` makes unknown, or a variable that only drives itself.
    assert!(
        lowered_ok > 150,
        "only {lowered_ok} of 300 programs lowered"
    );
}

/// How a statement ends in the reference.
#[derive(PartialEq, Eq)]
enum Flow {
    Normal,
    Break,
    Continue,
    Return(u8),
}

/// The reference: the values of the variables, and the nonblocking assignments that wait.
struct Sim {
    a: u8,
    b: u8,
    c: bool,
    y: u8,
    z: u8,
    i: u8,
    x: u8,
    j: u8,
    t: u8,
    pending: Vec<(V, u8)>,
    steps: u32,
}

impl Sim {
    fn get(&self, v: V) -> u8 {
        match v {
            V::A => self.a,
            V::B => self.b,
            V::Y => self.y,
            V::Z => self.z,
            V::I => self.i,
            V::X => self.x,
            V::J => self.j,
            V::T => self.t,
        }
    }

    fn set(&mut self, v: V, x: u8) {
        match v {
            V::Y => self.y = x,
            V::Z => self.z = x,
            V::I => self.i = x,
            V::X => self.x = x,
            V::J => self.j = x,
            V::T => self.t = x,
            _ => {}
        }
    }

    fn ex(&self, e: &Ex) -> u8 {
        match e {
            Ex::Var(v) => self.get(*v),
            Ex::K(k) => *k,
            Ex::Bin(op, l, r) => {
                let (l, r) = (self.ex(l), self.ex(r));
                (match op {
                    BinOp::Add => l.wrapping_add(r),
                    BinOp::Sub => l.wrapping_sub(r),
                    BinOp::Mul => l.wrapping_mul(r),
                    BinOp::Xor => l ^ r,
                    BinOp::And => l & r,
                    _ => l | r,
                }) & 15
            }
            Ex::Not(x) => !self.ex(x) & 15,
            Ex::Cond(c, l, r) => {
                if self.cn(c) {
                    self.ex(l)
                } else {
                    self.ex(r)
                }
            }
        }
    }

    fn cn(&self, c: &Cn) -> bool {
        match c {
            Cn::C => self.c,
            Cn::Eq(l, r) => self.ex(l) == self.ex(r),
            Cn::Lt(l, r) => self.ex(l) < self.ex(r),
            Cn::Any(x) => self.ex(x) != 0,
        }
    }

    /// Runs a statement; `None` when the program does not end.
    fn st(&mut self, s: &St, func: &St) -> Option<Flow> {
        self.steps += 1;
        if self.steps > 20_000 {
            return None;
        }
        Some(match s {
            St::Set(v, e, nb) => {
                let x = self.ex(e);
                if *nb {
                    self.pending.push((*v, x));
                } else {
                    self.set(*v, x);
                }
                Flow::Normal
            }
            St::Call(v, e, nb) => {
                // The function has its own argument, loop variable and result.
                let arg = self.ex(e);
                let (x0, j0, t0) = (self.x, self.j, self.t);
                self.x = arg;
                self.j = 0;
                self.t = 0;
                let flow = self.st(func, func)?;
                let r = if let Flow::Return(r) = flow { r } else { 0 };
                self.x = x0;
                self.j = j0;
                self.t = t0;
                if *nb {
                    self.pending.push((*v, r));
                } else {
                    self.set(*v, r);
                }
                Flow::Normal
            }
            St::If(c, t, e) => {
                if self.cn(c) {
                    self.st(t, func)?
                } else if let Some(e) = e {
                    self.st(e, func)?
                } else {
                    Flow::Normal
                }
            }
            St::Case { items, default, .. } => {
                let sel = usize::from(self.a & 3);
                if let Some(item) = items.get(sel) {
                    self.st(item, func)?
                } else if let Some(d) = default {
                    self.st(d, func)?
                } else {
                    Flow::Normal
                }
            }
            St::For(var, n, body) => {
                self.set(*var, 0);
                while self.get(*var) < *n {
                    match self.st(body, func)? {
                        Flow::Break => break,
                        Flow::Return(r) => return Some(Flow::Return(r)),
                        _ => {}
                    }
                    let next = (self.get(*var) + 1) & 15;
                    self.set(*var, next);
                }
                Flow::Normal
            }
            St::Break => Flow::Break,
            St::Continue => Flow::Continue,
            St::Return(e) => Flow::Return(self.ex(e)),
            St::Block(items) => {
                for it in items {
                    let f = self.st(it, func)?;
                    if f != Flow::Normal {
                        return Some(f);
                    }
                }
                Flow::Normal
            }
        })
    }
}

#[test]
fn random_programs_match_a_reference() {
    // Programs of `always_comb` that start from y = z = 0, and of `always_ff` that start from
    // random registers, with if, case, for, break, continue, nonblocking assignments and calls
    // of a function with returns, run on random inputs against a reference that executes the
    // statements.
    let mut rng = Rng(0x1234_5678_9abc_def1);
    let (mut checked, mut skipped) = (0, 0);
    for round in 0..300 {
        let kind = if round % 2 == 0 { 0 } else { 2 };
        let func = Gen {
            rng: &mut rng,
            ff: false,
            checks: false,
            in_fn: true,
        }
        .st(3, 0);
        let st = Gen {
            rng: &mut rng,
            ff: kind == 2,
            checks: false,
            in_fn: false,
        }
        .st(4, 0);
        let comb = kind == 0;
        let ex = program(kind, &func, |m, v| {
            let body = build_st(m, v, &st);
            if comb {
                let (z1, z2) = (kw(m, 4, "0"), kw(m, 4, "0"));
                let (sy, sz) = (asg(m, v.y, z1), asg(m, v.z, z2));
                m.stmt_block(&[sy, sz, body])
            } else {
                // A statement that never runs, but that the lowering cannot see through, makes
                // y and z registers whatever the program writes: if (c & ~c) { y <= y; z <= z; }
                let (rc, rc2) = (rd(m, v.c), rd(m, v.c));
                let nc = m.unary(UnaryOp::Not, rc2);
                let never = m.binary(BinOp::And, rc, nc);
                let (ry, rz) = (rd(m, v.y), rd(m, v.z));
                let (sy, sz) = (nba(m, v.y, ry), nba(m, v.z, rz));
                let both = m.stmt_block(&[sy, sz]);
                let guard = m.stmt_if(never, both, None);
                m.stmt_block(&[guard, body])
            }
        });
        let Ok(l) = lower(&ex, &OPTS, None) else {
            skipped += 1;
            continue;
        };
        let regs: Vec<(String, u32)> = ["y", "z"]
            .iter()
            .filter_map(|n| {
                let out = l.ir.ops_of(l.tops[0]).into_iter().find(|o| {
                    l.ir.op_kind(*o) == OpKind::Output
                        && l.ir.str(sc_word::StrId::new(l.ir.op_attr(*o)[0])) == *n
                })?;
                let src = l.ir.value_op(l.ir.op_args(out)[0]);
                (l.ir.op_kind(src) == OpKind::Reg).then(|| ((*n).to_owned(), src.raw()))
            })
            .collect();
        for _ in 0..24 {
            let (a, b, c) = (rng.small(16), rng.small(16), rng.below(2) == 1);
            let (y0, z0) = (rng.small(16), rng.small(16));
            let mut sim = Sim {
                a,
                b,
                c,
                y: if comb { 0 } else { y0 },
                z: if comb { 0 } else { z0 },
                i: 0,
                x: 0,
                j: 0,
                t: 0,
                pending: Vec::new(),
                steps: 0,
            };
            let ins = [
                ("a", u128::from(a)),
                ("b", u128::from(b)),
                ("c", u128::from(c)),
            ];
            let Some(_) = sim.st(&st, &func) else {
                break;
            };
            let pending = std::mem::take(&mut sim.pending);
            for (v, x) in pending {
                sim.set(v, x);
            }
            checked += 1;
            if comb {
                let out = run(&l, &ins);
                assert_eq!(
                    (out["y"], out["z"]),
                    (u128::from(sim.y), u128::from(sim.z)),
                    "round {round} a={a} b={b} c={c}\n{func:#?}\n{st:#?}\n{}",
                    text(&l)
                );
            } else {
                let mut state = Storage::new();
                for (n, r) in &regs {
                    state.insert(*r, u128::from(if n == "y" { y0 } else { z0 }));
                }
                let (_, next) = run_state(&l, &ins, &state);
                for (n, r) in &regs {
                    let want = if n == "y" { sim.y } else { sim.z };
                    assert_eq!(
                        next[r],
                        u128::from(want),
                        "round {round} {n} a={a} b={b} c={c} y0={y0} z0={z0}\n{func:#?}\n{st:#?}\n{}",
                        text(&l)
                    );
                }
                // A variable that no path writes has no register: it keeps its value.
                for n in ["y", "z"] {
                    if !regs.iter().any(|(m, _)| m == n) {
                        assert_eq!(
                            if n == "y" { sim.y } else { sim.z },
                            if n == "y" { y0 } else { z0 },
                            "round {round}: {n} is written but has no register"
                        );
                    }
                }
            }
        }
    }
    assert!(
        checked > 2000,
        "only {checked} runs checked ({skipped} programs skipped)"
    );
}

// ----- fix round 1 -----

/// `function f(a); logic [3:0] t; if (a == 0) return 0; t = a + 1; return t; endfunction` as a
/// body that `tail` ends, with `y = f(a)`.
fn early_return_function(tail: impl FnOnce(&mut ModBuilder<'_>, u32, u32) -> u32) -> Exchange {
    comb_module(|m, v| {
        let (a, y) = (v[0], v[6]);
        let x = local_var(m, "x", 4);
        let r = local_var(m, "f", 4);
        let t = local_var(m, "t", 4);
        let (rx, z) = (rd(m, x), kw(m, 4, "0"));
        let cond = eq(m, rx, z);
        let zero = kw(m, 4, "0");
        let ret0 = m.stmt(Stmt::Return {
            e: Some(zero),
            span: span(),
        });
        let guard = m.stmt_if(cond, ret0, None);
        let (rx2, one) = (rd(m, x), kw(m, 4, "1"));
        let sum = m.binary(BinOp::Add, rx2, one);
        let set = asg(m, t, sum);
        let end = tail(m, t, r);
        let body = m.stmt_block(&[guard, set, end]);
        let f = m.sub("f", Some(r), &[(PortDir::In, x)], body);
        let ra = rd(m, a);
        let c = call(m, f, &[ra], 4);
        asg(m, y, c)
    })
}

#[test]
fn local_assigned_under_the_live_path_reads_as_assigned() {
    // t is assigned where the function did not return, and read there: no default, no
    // warning, and the right values.
    let ex = early_return_function(|m, t, _| {
        let rt = rd(m, t);
        m.stmt(Stmt::Return {
            e: Some(rt),
            span: span(),
        })
    });
    let l = lowered(&ex);
    assert_eq!(l.diags, Vec::new());
    assert_clean(&l);
    for a in 0..16u128 {
        let want = if a == 0 { 0 } else { (a + 1) & 15 };
        assert_eq!(run(&l, &[("a", a)])["y"], want, "a={a}");
    }
    // The same with the result set by name: f = t;
    let ex = early_return_function(|m, t, r| {
        let rt = rd(m, t);
        asg(m, r, rt)
    });
    let l = lowered(&ex);
    assert_eq!(l.diags, Vec::new());
    assert_clean(&l);
    for a in 0..16u128 {
        let want = if a == 0 { 0 } else { (a + 1) & 15 };
        assert_eq!(run(&l, &[("a", a)])["y"], want, "a={a}");
    }
}

#[test]
fn output_argument_after_a_conditional_break_reads_as_assigned() {
    // y = 0; for (i = 0; i < 4; i++) begin if (a[i]) break; put(b, y); end, with
    // task put(input x, output o); o = x; endtask
    let ex = comb_module(|m, v| {
        let (a, b, y) = (v[0], v[1], v[6]);
        let x = local_var(m, "x", 4);
        let o = local_var(m, "o", 4);
        let rx = rd(m, x);
        let body = asg(m, o, rx);
        let put = m.sub("put", None, &[(PortDir::In, x), (PortDir::Out, o)], body);
        let i = local_var(m, "i", 4);
        let z = kw(m, 4, "0");
        let init = asg(m, y, z);
        let brk = m.stmt(Stmt::Break { span: span() });
        let ri = rd(m, i);
        let sel = bit_at(m, a, 4, ri);
        let guard = m.stmt_if(sel, brk, None);
        let (rb, ry) = (rd(m, b), rd(m, y));
        let c = call(m, put, &[rb, ry], 1);
        let sc = stmt_expr(m, c);
        let loop_body = m.stmt_block(&[guard, sc]);
        let lp = for_loop(m, i, 4, "4", loop_body);
        m.stmt_block(&[init, lp])
    });
    let l = lowered(&ex);
    assert_eq!(l.diags, Vec::new());
    assert_clean(&l);
    for a in 0..16u128 {
        let ran = (0..4u128).any(|i| (a >> i) & 1 == 0 && (0..i).all(|k| (a >> k) & 1 == 0));
        assert_eq!(
            run(&l, &[("a", a), ("b", 9)])["y"],
            if ran { 9 } else { 0 },
            "a={a:#06b}"
        );
    }
}

#[test]
fn write_outside_the_variable_is_a_note() {
    // logic [7:0] c; for (i = 0; i < 8; i++) c[i + 1] = c[i] ^ a[i]; the last write is c[8],
    // outside c: it does nothing, with one note.
    let mut b = ExBuilder::new();
    let (t1, t8) = (b.bits(1, false, false), b.bits(8, false, false));
    let mut m = b.module("t");
    let a = m.input("a", t8);
    let cin = m.input("cin", t1);
    let y = m.output("y", t8);
    let c = m.var("c", VarKind::Variable, t8);
    let i = local_var(&mut m, "i", 8);
    let l0 = bit(&mut m, c, 8, 0);
    let rc = rd(&mut m, cin);
    let s0 = m.stmt_assign(l0, rc, false);
    let lhs = c_bit(&mut m, c, 8, i, 1);
    let (p, q) = (c_bit(&mut m, c, 8, i, 0), c_bit(&mut m, a, 8, i, 0));
    let x = m.binary(BinOp::Xor, p, q);
    let body = m.stmt_assign(lhs, x, false);
    let lp = for_loop(&mut m, i, 8, "8", body);
    let rcc = rd(&mut m, c);
    let sy = asg(&mut m, y, rcc);
    let all = m.stmt_block(&[s0, lp, sy]);
    m.proc_comb(all);
    m.done();
    let l = lowered(&b.finish(&[0]));
    let notes = of(&l.diags, &RTL0240);
    assert_eq!(notes.len(), 1, "{:#?}", l.diags);
    assert_eq!(notes[0].severity(), Severity::Note);
    assert_eq!(
        notes[0].message,
        "1 write to `c` is outside its bits and do nothing (IEEE 1800-2023 7.4.5)"
    );
    assert_eq!(l.diags.len(), 1, "{:#?}", l.diags);
    assert_clean(&l);
    for a in 0..256u128 {
        for cin in 0..2u128 {
            let mut c = cin;
            for i in 0..7 {
                c |= (((c >> i) & 1) ^ ((a >> i) & 1)) << (i + 1);
            }
            assert_eq!(
                run(&l, &[("a", a), ("cin", cin)])["y"],
                c,
                "a={a:#x} cin={cin}"
            );
        }
    }
}

/// One value range `[lo:hi]` of a `case inside` item as hex digits; `None` is `$`.
type Rg = (Option<&'static str>, Option<&'static str>);

/// `case (a) inside` over a 4-bit selector with one item per entry of `items`; item `k` sets
/// `y` to `k + 1`, the default (when `default`) to 0. `sel` and `bound` are the signedness and
/// state of the selector and of the bounds; `xz` gives `(x, z)` hex masks for every bound.
fn range_case(
    sel: (bool, bool),
    bound: (bool, bool),
    items: &[&[Rg]],
    default: bool,
    xz: (&str, &str),
) -> Exchange {
    let mut b = ExBuilder::new();
    let ts = b.bits(4, sel.0, sel.1);
    let tb = b.bits(4, bound.0, bound.1);
    let t4 = b.bits(4, false, false);
    let mut m = b.module("t");
    let a = m.input("a", ts);
    let y = m.output("y", t4);
    let mut cases = Vec::new();
    for (k, item) in items.iter().enumerate() {
        let mut ranges = Vec::new();
        for (lo, hi) in *item {
            let bound_node = |h: &str, m: &mut ModBuilder<'_>| {
                if xz == ("0", "0") {
                    m.konst(tb, h)
                } else {
                    // The value bits under the masks are 0.
                    let mask = |t: &str| u32::from_str_radix(t, 16).unwrap();
                    let v = u32::from_str_radix(h, 16).unwrap() & !(mask(xz.0) | mask(xz.1));
                    m.xconst(tb, &format!("{v:x}"), xz.0, xz.1)
                }
            };
            let lo = lo.map(|h| bound_node(h, &mut m));
            let hi = hi.map(|h| bound_node(h, &mut m));
            ranges.push(InsideItem { lo, hi });
        }
        let v = kw(&mut m, 4, &format!("{:x}", k + 1));
        cases.push((ranges, asg(&mut m, y, v)));
    }
    let sel_e = rd(&mut m, a);
    let dflt = default.then(|| {
        let z = kw(&mut m, 4, "0");
        asg(&mut m, y, z)
    });
    let body = m.stmt(Stmt::Case {
        kind: CaseKind::Inside,
        check: Check::None,
        sel: sel_e,
        items: cases
            .into_iter()
            .map(|(ranges, body)| CaseItem {
                matches: vec![],
                ranges,
                body,
            })
            .collect(),
        default: dflt,
        span: span(),
    });
    m.proc_comb(body);
    m.done();
    b.finish(&[0])
}

#[test]
fn case_inside_value_ranges_unsigned() {
    // IEEE 1800-2023 12.5.4, page 324: an item matches when the inside operator gives 1; the
    // first matching item wins. [2:4] and [9:$] are item 1, [$:1] is item 2, [8:5] is empty.
    let ex = range_case(
        (false, false),
        (false, false),
        &[
            &[(Some("2"), Some("4")), (Some("9"), None)],
            &[(None, Some("1"))],
            &[(Some("8"), Some("5"))],
        ],
        true,
        ("0", "0"),
    );
    let l = lowered(&ex);
    assert_eq!(l.diags, Vec::new());
    assert_clean(&l);
    for a in 0..16u128 {
        let want = if (2..=4).contains(&a) || a >= 9 {
            1
        } else if a <= 1 {
            2
        } else {
            0
        };
        assert_eq!(run(&l, &[("a", a)])["y"], want, "a={a}");
    }
}

#[test]
fn case_inside_value_ranges_signed() {
    // A signed selector with signed bounds compares signed: [-2:1] holds the values e, f, 0,
    // 1 of the four bits, and [$:-3] is everything below -2.
    let ex = range_case(
        (true, false),
        (true, false),
        &[&[(Some("e"), Some("1"))], &[(None, Some("d"))]],
        true,
        ("0", "0"),
    );
    let l = lowered(&ex);
    assert_eq!(l.diags, Vec::new());
    assert_clean(&l);
    for a in 0..16u128 {
        let v = signed(a, 4);
        let want = if (-2..=1).contains(&v) {
            1
        } else if v <= -3 {
            2
        } else {
            0
        };
        assert_eq!(run(&l, &[("a", a)])["y"], want, "a={a}");
    }
    // A signed selector with an unsigned bound compares unsigned (11.8.1, page 302: one unsigned
    // operand makes the compares unsigned): [$:2] holds 0, 1, 2 only, not the negative values.
    let ex = range_case(
        (true, false),
        (false, false),
        &[&[(None, Some("2"))]],
        true,
        ("0", "0"),
    );
    let l = lowered(&ex);
    for a in 0..16u128 {
        assert_eq!(run(&l, &[("a", a)])["y"], u128::from(a <= 2), "a={a}");
    }
}

#[test]
fn case_inside_range_with_x_or_z_bound_never_matches() {
    // The compare with an x bound is x, and an item matches only on 1'b1 (12.5.4): the
    // range matches nothing, whatever the selector is, and no x reaches the output.
    for xz in [("1", "0"), ("0", "2")] {
        let ex = range_case(
            (false, true),
            (false, true),
            &[&[(Some("0"), Some("f"))], &[(Some("3"), Some("4"))]],
            true,
            xz,
        );
        let l = lowered(&ex);
        assert_eq!(count(&l, OpKind::Undef), 0, "{}", text(&l));
        for a in 0..16u128 {
            assert_eq!(run(&l, &[("a", a)])["y"], 0, "a={a} {xz:?}");
        }
    }
}

#[test]
fn case_inside_ranges_that_cover_every_value_leave_no_latch() {
    // A two-state selector that the ranges cover has no path that matches no item (12.5), so
    // a case with no default is no latch; one that leaves a value out is.
    let cover = range_case(
        (false, false),
        (false, false),
        &[&[(Some("0"), Some("7"))], &[(Some("8"), None)]],
        false,
        ("0", "0"),
    );
    let l = lowered(&cover);
    assert_eq!(count(&l, OpKind::Latch), 0, "{}", text(&l));
    assert_eq!(of(&l.diags, &RTL0204).len(), 0);
    for a in 0..16u128 {
        assert_eq!(
            run(&l, &[("a", a)])["y"],
            if a < 8 { 1 } else { 2 },
            "a={a}"
        );
    }
    let gap = range_case(
        (false, false),
        (false, false),
        &[&[(Some("0"), Some("6"))], &[(Some("8"), None)]],
        false,
        ("0", "0"),
    );
    let l = lowered(&gap);
    assert_eq!(count(&l, OpKind::Latch), 1, "{}", text(&l));
    assert_eq!(of(&l.diags, &RTL0204).len(), 1);
}

#[test]
fn case_inside_range_of_constants_is_decided_statically() {
    // The selector is a constant, so no compare is made: the item that holds is the body.
    let mut b = ExBuilder::new();
    let t4 = b.bits(4, false, false);
    let mut m = b.module("t");
    let y = m.output("y", t4);
    let sel = kw(&mut m, 4, "5");
    let (lo, hi) = (kw(&mut m, 4, "3"), kw(&mut m, 4, "6"));
    let (one, two) = (kw(&mut m, 4, "1"), kw(&mut m, 4, "2"));
    let (s1, s2) = (asg(&mut m, y, one), asg(&mut m, y, two));
    let body = m.stmt(Stmt::Case {
        kind: CaseKind::Inside,
        check: Check::None,
        sel,
        items: vec![CaseItem {
            matches: vec![],
            ranges: vec![InsideItem {
                lo: Some(lo),
                hi: Some(hi),
            }],
            body: s1,
        }],
        default: Some(s2),
        span: span(),
    });
    m.proc_comb(body);
    m.done();
    let l = lowered(&b.finish(&[0]));
    assert_eq!(count(&l, OpKind::Icmp), 0, "{}", text(&l));
    assert_eq!(run(&l, &[])["y"], 1);
}

/// `case (sel) inside [lo:hi]: y = 1; default: y = 2;` with a constant selector `sel` of the
/// type `ts` and bounds of the type `tb`, all 4 bits, given as hex digits.
fn static_range_case(ts: (bool, bool), tb: (bool, bool), sel: &str, lo: &str, hi: &str) -> u128 {
    let mut b = ExBuilder::new();
    let t4 = b.bits(4, false, false);
    let (tsel, tbnd) = (b.bits(4, ts.0, ts.1), b.bits(4, tb.0, tb.1));
    let mut m = b.module("t");
    let y = m.output("y", t4);
    let s = m.konst(tsel, sel);
    let (l, h) = (m.konst(tbnd, lo), m.konst(tbnd, hi));
    let (one, two) = (kw(&mut m, 4, "1"), kw(&mut m, 4, "2"));
    let (s1, s2) = (asg(&mut m, y, one), asg(&mut m, y, two));
    let body = m.stmt(Stmt::Case {
        kind: CaseKind::Inside,
        check: Check::None,
        sel: s,
        items: vec![CaseItem {
            matches: vec![],
            ranges: vec![InsideItem {
                lo: Some(l),
                hi: Some(h),
            }],
            body: s1,
        }],
        default: Some(s2),
        span: span(),
    });
    m.proc_comb(body);
    m.done();
    let l = lowered(&b.finish(&[0]));
    assert_eq!(count(&l, OpKind::Icmp), 0, "{}", text(&l));
    run(&l, &[])["y"]
}

#[test]
fn case_inside_constant_range_sign_follows_the_whole_set() {
    // 11.8.1, page 302: the compares are signed only when the selector and both bounds are.
    // Signed -1 in the signed range [-2:1]: yes. A signed selector with unsigned bounds
    // [1:15] compares unsigned, so 15 is inside; read as signed it would be -1, outside.
    let sg = (true, false);
    let un = (false, false);
    assert_eq!(static_range_case(sg, sg, "f", "e", "1"), 1);
    assert_eq!(static_range_case(sg, un, "f", "1", "f"), 1);
    // Unsigned bounds [0:2] against signed -1 (15): outside.
    assert_eq!(static_range_case(sg, un, "f", "0", "2"), 2);
    // An unsigned selector with signed bounds [-2:1] is unsigned: 15 is above 1.
    assert_eq!(static_range_case(un, sg, "f", "e", "1"), 2);
    // All unsigned [14:1] is empty.
    assert_eq!(static_range_case(un, un, "f", "e", "1"), 2);
}

#[test]
fn case_inside_cover_check_uses_the_sign_of_the_whole_set() {
    // The ranges cover every value of a 4-bit two-state selector only under the right sign.
    // Signed selector and bounds, [-8:0] and [1:7]: the whole range, no latch. Signed
    // selector with unsigned bounds [1:15] and [0:0]: unsigned, the whole range as well.
    let lat = |ts: (bool, bool), tb: (bool, bool), r: &[Rg]| {
        let mut b = ExBuilder::new();
        let t4 = b.bits(4, false, false);
        let (tsel, tbnd) = (b.bits(4, ts.0, ts.1), b.bits(4, tb.0, tb.1));
        let mut m = b.module("t");
        let a = m.input("a", tsel);
        let y = m.output("y", t4);
        let one = kw(&mut m, 4, "1");
        let s1 = asg(&mut m, y, one);
        let ranges = r
            .iter()
            .map(|(lo, hi)| InsideItem {
                lo: lo.map(|h| m.konst(tbnd, h)),
                hi: hi.map(|h| m.konst(tbnd, h)),
            })
            .collect();
        let sel = rd(&mut m, a);
        let body = m.stmt(Stmt::Case {
            kind: CaseKind::Inside,
            check: Check::None,
            sel,
            items: vec![CaseItem {
                matches: vec![],
                ranges,
                body: s1,
            }],
            default: None,
            span: span(),
        });
        m.proc_comb(body);
        m.done();
        count(&lowered(&b.finish(&[0])), OpKind::Latch)
    };
    let sg = (true, false);
    let un = (false, false);
    assert_eq!(
        lat(sg, sg, &[(Some("8"), Some("0")), (Some("1"), Some("7"))]),
        0
    );
    assert_eq!(
        lat(sg, un, &[(Some("1"), Some("f")), (Some("0"), Some("0"))]),
        0
    );
    // Not covering: signed [-8:-1] only.
    assert_eq!(lat(sg, sg, &[(Some("8"), Some("f"))]), 1);
    // Unsigned bounds [8:0] are empty, so the same bits do not cover under unsigned.
    assert_eq!(
        lat(un, un, &[(Some("8"), Some("0")), (Some("1"), Some("7"))]),
        1
    );
}

#[test]
fn ignored_construct_in_a_reset_branch_is_a_note() {
    // if (!rst_n) begin $display("x"); q <= 0; end else q <= d;
    let mut b = ExBuilder::new();
    let (t1, t4, t8) = (
        b.bits(1, false, false),
        b.bits(4, false, false),
        b.bits(8, false, false),
    );
    let use_ = b.construct("system", "$display", span());
    let mut m = b.module("t");
    let clk = m.input("clk", t1);
    let rst_n = m.input("rst_n", t1);
    let d = m.input("d", t4);
    let q = m.output("q", t4);
    let _ = t8;
    let shown = m.stmt(Stmt::Unsupported { use_, span: span() });
    let z = kw(&mut m, 4, "0");
    let reset = nba(&mut m, q, z);
    let reset_block = m.stmt_block(&[shown, reset]);
    let rd0 = rd(&mut m, d);
    let next = nba(&mut m, q, rd0);
    let c = not_of(&mut m, rst_n);
    let body = m.stmt_if(c, reset_block, Some(next));
    let (ck, rn) = (rd(&mut m, clk), rd(&mut m, rst_n));
    m.proc_events(
        ProcKind::AlwaysFf,
        &[(Edge::Pos, ck), (Edge::Neg, rn)],
        body,
    );
    m.done();
    let l = lowered(&b.finish(&[0]));
    assert_eq!(of(&l.diags, &RTL0301).len(), 1, "{:#?}", l.diags);
    assert!(text(&l).contains("rst async"));
    assert_clean(&l);
}

#[test]
fn reset_event_that_is_not_one_signal_is_rtl0242() {
    // always_ff @(posedge clk or negedge (rst_n & rst)) if (!rst_n) q <= 0; else q <= d;
    let ex = ff_module(|m, v| {
        let c = not_of(m, v.rst_n);
        let r = q_reset_zero(m, v);
        let n = q_next_d(m, v);
        let body = m.stmt_if(c, r, Some(n));
        let (ck, a, b) = (rd(m, v.clk), rd(m, v.rst_n), rd(m, v.rst));
        let both = m.binary(BinOp::And, a, b);
        m.proc_events(
            ProcKind::AlwaysFf,
            &[(Edge::Pos, ck), (Edge::Neg, both)],
            body,
        );
    });
    let d = one_error(&ex);
    assert_eq!(d.code(), RTL0242);
    assert_eq!(
        d.message,
        "the asynchronous event reads `rst`, `rst_n`, not one signal"
    );
}

/// `y[start +: width] = x` over a variable `y` of `yw` bits, after `y = 0`.
fn window_write(
    yw: u32,
    start: impl FnOnce(&mut ModBuilder<'_>) -> u32,
    width: u32,
    extra: impl FnOnce(&mut ExBuilder) -> Vec<(&'static str, u32)>,
) -> Exchange {
    let mut b = ExBuilder::new();
    let ty = b.bits(yw, false, false);
    let tx = b.bits(width, false, false);
    let ins = extra(&mut b);
    let mut m = b.module("t");
    for (n, t) in &ins {
        m.input(n, *t);
    }
    let x = m.input("x", tx);
    let y = m.output("y", ty);
    let z = kw(&mut m, yw, "0");
    let s0 = asg(&mut m, y, z);
    let (base, st, rx) = (m.refv(y), start(&mut m), m.refv(x));
    let lhs = m.expr(Expr::Part {
        base,
        start: st,
        width,
        dir: crate::exchange::model::PartDir::Up,
        left: i32::try_from(yw - 1).unwrap(),
        right: 0,
        elem: 1,
        ty: tx,
        span: span(),
    });
    let s1 = m.stmt_assign(lhs, rx, false);
    let body = m.stmt_block(&[s0, s1]);
    m.proc_comb(body);
    m.done();
    b.finish(&[0])
}

#[test]
fn write_that_sticks_out_writes_the_bits_inside() {
    // logic [7:0] c; c = 0; for (i = 0; i < 8; i += 2) c[i + 1 +: 2] = 2'b11; the last step
    // writes c[8:7]: bit 7 is written, bit 8 is not, with one note.
    let mut b = ExBuilder::new();
    let (t2, t8) = (b.bits(2, false, false), b.bits(8, false, false));
    let mut m = b.module("t");
    let y = m.output("y", t8);
    let c = m.var("c", VarKind::Variable, t8);
    let i = local_var(&mut m, "i", 8);
    let z = kw(&mut m, 8, "0");
    let s0 = asg(&mut m, c, z);
    let (base, ri, one) = (m.refv(c), m.refv(i), kw(&mut m, 8, "1"));
    let start = m.binary(BinOp::Add, ri, one);
    let lhs = m.expr(Expr::Part {
        base,
        start,
        width: 2,
        dir: crate::exchange::model::PartDir::Up,
        left: 7,
        right: 0,
        elem: 1,
        ty: t2,
        span: span(),
    });
    let ones = m.konst(t2, "3");
    let body = m.stmt_assign(lhs, ones, false);
    let (zero, k8, k2) = (kw(&mut m, 8, "0"), kw(&mut m, 8, "8"), kw(&mut m, 8, "2"));
    let init = asg(&mut m, i, zero);
    let ri2 = rd(&mut m, i);
    let cond = m.binary(BinOp::Lt, ri2, k8);
    let step = {
        let lhs = rd(&mut m, i);
        let ty = m.ty_of(lhs);
        m.expr(Expr::Assign {
            lhs,
            rhs: k2,
            nonblocking: false,
            op: Some(BinOp::Add),
            ty,
            span: span(),
        })
    };
    let lp = m.stmt(Stmt::For {
        init: vec![init],
        cond: Some(cond),
        step: vec![step],
        body,
        span: span(),
    });
    let rc = rd(&mut m, c);
    let sy = asg(&mut m, y, rc);
    let all = m.stmt_block(&[s0, lp, sy]);
    m.proc_comb(all);
    m.done();
    let l = lowered(&b.finish(&[0]));
    assert_eq!(run(&l, &[])["y"], 0xfe);
    let notes = of(&l.diags, &RTL0244);
    assert_eq!(notes.len(), 1, "{:#?}", l.diags);
    assert_eq!(notes[0].severity(), Severity::Note);
    assert_eq!(
        notes[0].message,
        "1 write to `c` has bits outside it, which are not written (IEEE 1800-2023 11.5.1)"
    );
    assert_eq!(l.diags.len(), 1, "{:#?}", l.diags);
    assert_clean(&l);
}

#[test]
fn dynamic_window_that_sticks_out_writes_the_bits_inside() {
    // y[i +: 3] = x on a 4-bit y: every start from -8 to 7 (a signed i), and every start of an
    // unsigned 3-bit i. A bit of the window is written exactly when it is inside y.
    let reference = |y0: u128, i: i32, x: u128, yw: u32| {
        let mut y = y0;
        for j in 0..3 {
            let b = i + j;
            if (0..i32::try_from(yw).unwrap()).contains(&b) {
                y = (y & !(1 << b)) | (((x >> j) & 1) << b);
            }
        }
        y
    };
    let signed = window_write(4, |m| rd(m, 0), 3, |b| vec![("i", b.bits(4, true, false))]);
    let l = lowered(&signed);
    assert_clean(&l);
    for i in -8..8i32 {
        for x in 0..8u128 {
            let raw = u128::try_from(i.rem_euclid(16)).unwrap();
            assert_eq!(
                run(&l, &[("i", raw), ("x", x)])["y"],
                reference(0, i, x, 4),
                "i={i} x={x}"
            );
        }
    }
    let unsigned = window_write(4, |m| rd(m, 0), 3, |b| vec![("i", b.bits(3, false, false))]);
    let l = lowered(&unsigned);
    assert_clean(&l);
    for i in 0..8i32 {
        for x in 0..8u128 {
            assert_eq!(
                run(&l, &[("i", u128::try_from(i).unwrap()), ("x", x)])["y"],
                reference(0, i, x, 4),
                "i={i} x={x}"
            );
        }
    }
    // A window wider than the variable.
    let wide = window_write(2, |m| rd(m, 0), 3, |b| vec![("i", b.bits(3, true, false))]);
    let l = lowered(&wide);
    assert_clean(&l);
    for i in -4..4i32 {
        for x in 0..8u128 {
            let raw = u128::try_from(i.rem_euclid(8)).unwrap();
            assert_eq!(
                run(&l, &[("i", raw), ("x", x)])["y"],
                reference(0, i, x, 2),
                "i={i} x={x}"
            );
        }
    }
}

#[test]
fn offset_that_folds_to_a_constant_by_its_ops_is_clipped() {
    // y[2 ** 1 +: 3] = x on a 4-bit y: the start is not a constant for the expression
    // evaluation, but its ops fold, so the window [2, 5) writes bits 2 and 3 and notes the rest.
    let ex = window_write(
        4,
        |m| {
            let (two, one) = (kw(m, 4, "2"), kw(m, 4, "1"));
            m.binary(BinOp::Pow, two, one)
        },
        3,
        |_| Vec::new(),
    );
    let l = lowered(&ex);
    assert_clean(&l);
    for x in 0..8u128 {
        assert_eq!(run(&l, &[("x", x)])["y"], (x << 2) & 15, "x={x}");
    }
    assert_eq!(of(&l.diags, &RTL0244).len(), 1, "{:#?}", l.diags);
}

// ----- the pin of the state propagation -----

/// The left side of a write to `var` (a 4-bit variable): the whole variable, a part select, a
/// bit with a constant index, or a bit with a computed index (`y[a]`, `y[i]`). Also the width.
fn partial_lhs(m: &mut ModBuilder<'_>, v: &Vars, var: u32, rng: &mut Rng) -> (u32, u32) {
    let base = rd(m, var);
    match rng.below(4) {
        0 => (base, 4),
        1 => {
            let lsb = rng.small(4);
            let msb = lsb + rng.small(4 - u64::from(lsb));
            let w = u32::from(msb - lsb) + 1;
            let ty = m.bits(w, false, false);
            let e = m.expr(Expr::Range {
                base,
                msb: i64::from(msb),
                lsb: i64::from(lsb),
                left: 3,
                right: 0,
                elem: 1,
                ty,
                span: span(),
            });
            (e, w)
        }
        _ => {
            let index = match rng.below(3) {
                0 => rd(m, v.a),
                1 => rd(m, v.i),
                _ => kw(m, 4, &format!("{:x}", rng.small(4))),
            };
            let ty = m.bits(1, false, false);
            let e = m.expr(Expr::Index {
                base,
                index,
                left: 3,
                right: 0,
                elem: 1,
                ty,
                span: span(),
            });
            (e, 1)
        }
    }
}

/// A value of `w` bits: the expression itself for 4 bits, else a part of `a` or `b`.
fn partial_rhs(m: &mut ModBuilder<'_>, v: &Vars, e: &Ex, w: u32, rng: &mut Rng) -> u32 {
    if w == 4 {
        return build_ex(m, v, e);
    }
    let src = if rng.below(2) == 0 { v.a } else { v.b };
    let base = rd(m, src);
    let lsb = rng.small(u64::from(5 - w));
    let ty = m.bits(w, false, false);
    m.expr(Expr::Range {
        base,
        msb: i64::from(lsb) + i64::from(w) - 1,
        lsb: i64::from(lsb),
        left: 3,
        right: 0,
        elem: 1,
        ty,
        span: span(),
    })
}

/// Like `build_st`, but a write is whole, a part select, or a bit select with a constant or a
/// computed index, so that the branches of `if`, `case` and `unique` write overlapping parts.
fn partial_st(m: &mut ModBuilder<'_>, v: &Vars, s: &St, rng: &mut Rng) -> u32 {
    match s {
        St::Set(var, e, nb) => {
            let (l, w) = partial_lhs(m, v, v.of(*var), rng);
            let r = partial_rhs(m, v, e, w, rng);
            m.stmt_assign(l, r, *nb)
        }
        St::If(c, t, e) => {
            let c = build_cn(m, v, c);
            let t = partial_st(m, v, t, rng);
            let e = e.as_ref().map(|e| partial_st(m, v, e, rng));
            m.stmt_if(c, t, e)
        }
        St::Case {
            kind,
            check,
            items,
            default,
        } => {
            let base = rd(m, v.a);
            let ty = m.bits(2, false, false);
            let sel = m.expr(Expr::Range {
                base,
                msb: 1,
                lsb: 0,
                left: 3,
                right: 0,
                elem: 1,
                ty,
                span: span(),
            });
            let keys: Vec<u32> = (0..items.len())
                .map(|k| kw(m, 2, &format!("{k:x}")))
                .collect();
            let bodies: Vec<u32> = items.iter().map(|b| partial_st(m, v, b, rng)).collect();
            let default = default.as_ref().map(|d| partial_st(m, v, d, rng));
            let list: Vec<(&[u32], u32)> =
                (0..keys.len()).map(|k| (&keys[k..=k], bodies[k])).collect();
            stmt_case(m, *kind, *check, sel, &list, default)
        }
        St::For(var, n, body) => {
            let body = partial_st(m, v, body, rng);
            for_loop(m, v.of(*var), 4, &format!("{n:x}"), body)
        }
        St::Block(items) => {
            let items: Vec<u32> = items.iter().map(|b| partial_st(m, v, b, rng)).collect();
            m.stmt_block(&items)
        }
        other => build_st(m, v, other),
    }
}

/// The lowering of `ex`, as one entry of the pin text.
fn pin_entry(out: &mut String, name: &str, ex: &Exchange) {
    use std::fmt::Write as _;
    match lower(ex, &OPTS, None) {
        Ok(l) => writeln!(out, "== {name} ok\n{}", text(&l).trim_end()).unwrap(),
        Err(d) => writeln!(
            out,
            "== {name} err {:?}",
            d.iter()
                .map(|d| (d.code().as_str().to_owned(), d.message.clone()))
                .collect::<Vec<_>>()
        )
        .unwrap(),
    }
}

/// The Word IR of random procedures, and of the scaling shapes, as the lowering wrote it when
/// the state was a plain map that was copied at each branch and merged in full: 500 procedures
/// with whole-variable writes, 300 with partial writes (part selects, bits with a constant or a
/// computed index) nested up to depth 6 in `if`, `case` and `unique`, and the shapes of
/// `scaling`. A change of the state that does not change the IR leaves this digest as it is.
/// When the lowering changes on purpose, write the text with `SC_DUMP=<file>`, review the diff
/// and put the new digest here.
const DIGEST: &str = "657762a7084fbfbd40781e984ac1969c682594c57aa759b08442224a6c9d6f10";

#[test]
fn state_propagation_keeps_the_ir() {
    let mut out = String::new();
    let mut rng = Rng(0xdead_beef_0bad_f00d);
    for round in 0..500 {
        let kind = round % 3;
        let func = Gen {
            rng: &mut rng,
            ff: false,
            checks: true,
            in_fn: true,
        }
        .st(3, 0);
        let st = Gen {
            rng: &mut rng,
            ff: kind == 2,
            checks: true,
            in_fn: false,
        }
        .st(5, 0);
        let ex = program(kind, &func, |m, v| build_st(m, v, &st));
        pin_entry(&mut out, &format!("whole {round}"), &ex);
    }
    let mut rng = Rng(0x1234_5678_9abc_def1);
    let mut brng = Rng(0x0fed_cba9_8765_4321);
    for round in 0..300 {
        let kind = round % 3;
        let func = Gen {
            rng: &mut rng,
            ff: false,
            checks: true,
            in_fn: true,
        }
        .st(3, 0);
        let st = Gen {
            rng: &mut rng,
            ff: kind == 2,
            checks: true,
            in_fn: false,
        }
        .st(6, 0);
        let ex = program(kind, &func, |m, v| partial_st(m, v, &st, &mut brng));
        pin_entry(&mut out, &format!("partial {round}"), &ex);
    }
    for n in 1..40 {
        pin_entry(&mut out, &format!("vars {n}"), &super::scaling::vars(n));
        pin_entry(&mut out, &format!("bits {n}"), &super::scaling::bits(n));
    }
    if let Ok(path) = std::env::var("SC_DUMP") {
        std::fs::write(path, &out).unwrap();
    }
    assert_eq!(blake3::hash(out.as_bytes()).to_hex().as_str(), DIGEST);
}

/// `case (idx)` over `rows` constant labels of a 5-bit index, each row giving input `d<k>` (or
/// the constant `k + 1` when `consts`) to `y`, and 0 by default.
fn table_case(rows: u32, consts: bool) -> Exchange {
    table_case_with(rows, if consts { rows } else { 0 })
}

/// [`table_case`] where the first `consts` rows are constants and the others are inputs.
fn table_case_with(rows: u32, consts: u32) -> Exchange {
    let mut b = ExBuilder::new();
    let (t8, t5) = (b.bits(8, false, false), b.bits(5, false, false));
    let mut m = b.module("t");
    let idx = m.input("idx", t5);
    let data: Vec<u32> = (0..rows).map(|k| m.input(&format!("d{k}"), t8)).collect();
    let y = m.output("y", t8);
    let mut keys = Vec::new();
    let mut bodies = Vec::new();
    for k in 0..rows {
        keys.push(kw(&mut m, 5, &format!("{k:x}")));
        let r = if k < consts {
            kw(&mut m, 8, &format!("{:x}", k + 1))
        } else {
            rd(&mut m, data[k as usize])
        };
        bodies.push(asg(&mut m, y, r));
    }
    let sel = rd(&mut m, idx);
    let items: Vec<(&[u32], u32)> = (0..rows as usize)
        .map(|k| (&keys[k..=k], bodies[k]))
        .collect();
    let zero = kw(&mut m, 8, "0");
    let dflt = asg(&mut m, y, zero);
    let body = stmt_case(&mut m, CaseKind::Case, Check::None, sel, &items, Some(dflt));
    m.proc_comb(body);
    m.done();
    b.finish(&[0])
}

/// `case (idx)` over 20 labels where row `k` is bit `k` of one 32-bit input: a shifter, no rows.
fn bit_table_case() -> Exchange {
    let mut b = ExBuilder::new();
    let (t1, t5, t32) = (
        b.bits(1, false, false),
        b.bits(5, false, false),
        b.bits(32, false, false),
    );
    let mut m = b.module("t");
    let idx = m.input("idx", t5);
    let v = m.input("v", t32);
    let y = m.output("y", t1);
    let mut keys = Vec::new();
    let mut bodies = Vec::new();
    for k in 0..20u32 {
        keys.push(kw(&mut m, 5, &format!("{k:x}")));
        let r = bit(&mut m, v, 32, k);
        bodies.push(asg(&mut m, y, r));
    }
    let sel = rd(&mut m, idx);
    let items: Vec<(&[u32], u32)> = (0..20usize).map(|k| (&keys[k..=k], bodies[k])).collect();
    let zero = kw(&mut m, 1, "0");
    let dflt = asg(&mut m, y, zero);
    let body = stmt_case(&mut m, CaseKind::Case, Check::None, sel, &items, Some(dflt));
    m.proc_comb(body);
    m.done();
    b.finish(&[0])
}

#[test]
fn a_table_of_bits_of_one_vector_has_no_array_mark() {
    let l = lowered(&bit_table_case());
    assert_eq!(l.diags, Vec::new());
    assert_eq!(marked_reads(&l).1, 0, "{}", text(&l));
}

/// The `onehot_mux` ops of the top and how many carry the array mark.
fn marked_reads(l: &Lowered) -> (usize, usize) {
    let reads: Vec<_> =
        l.ir.ops_of(l.tops[0])
            .into_iter()
            .filter(|o| l.ir.op_kind(*o) == OpKind::OnehotMux)
            .collect();
    let marked = reads.iter().filter(|o| l.ir.is_array_read(**o)).count();
    (reads.len(), marked)
}

#[test]
fn a_case_over_one_index_is_a_table_read_with_the_array_mark() {
    // 20 distinct labels of one index with variable rows: one `onehot_mux`, marked.
    let l = lowered(&table_case(20, false));
    assert_eq!(l.diags, Vec::new());
    assert_eq!(marked_reads(&l), (1, 1), "{}", text(&l));
}

#[test]
fn a_table_of_constants_has_no_array_mark() {
    let l = lowered(&table_case(20, true));
    assert_eq!(marked_reads(&l).1, 0, "{}", text(&l));
}

#[test]
fn a_table_with_one_variable_entry_has_no_array_mark() {
    let l = lowered(&table_case_with(20, 19));
    assert_eq!(marked_reads(&l).1, 0, "{}", text(&l));
}

#[test]
fn a_case_below_the_row_threshold_has_no_array_mark() {
    let l = lowered(&table_case(8, false));
    assert_eq!(marked_reads(&l), (1, 0), "{}", text(&l));
}

#[test]
fn the_array_marks_knob_off_leaves_a_table_read_unmarked() {
    let opts = crate::lower::LowerOptions {
        array_marks: false,
        ..crate::lower::eval::OPTS
    };
    let l = crate::lower::lower(&table_case(20, false), &opts, None).unwrap();
    assert_eq!(marked_reads(&l), (1, 0), "{}", text(&l));
}
