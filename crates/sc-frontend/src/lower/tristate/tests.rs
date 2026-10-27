//! Tests of the lowering of tri-state drivers.

#![allow(
    clippy::too_many_lines,
    clippy::many_single_char_names,
    reason = "one test per rule, with operands a, b and c"
)]

use std::collections::BTreeMap;

use sc_api::diag::{Diagnostic, Severity};
use sc_db::Design;
use sc_word::{OpKind, VerifyOptions};

use crate::codes::{RTL0201, RTL0202, RTL0245, RTL0246, RTL0247, RTL0248, RTL0249};
use crate::exchange::build::{ExBuilder, ModBuilder, span};
use crate::exchange::model::{BinOp, Exchange, Expr, VarKind};
use crate::lower::eval::{Built, Dc, OPTS, eval};
use crate::lower::{Lowered, lower};

fn lowered(ex: &Exchange) -> Lowered {
    let l = lower(ex, &OPTS, None).unwrap_or_else(|d| panic!("lowering failed: {d:#?}"));
    let r = sc_word::verify(
        &l.ir,
        &Design::new().dp_regions,
        &VerifyOptions::structural(0),
    );
    assert!(r.diags.is_empty(), "{:?}", r.diags);
    l
}

fn errors(ex: &Exchange) -> Vec<Diagnostic> {
    match lower(ex, &OPTS, None) {
        Ok(_) => panic!("lowering worked"),
        Err(d) => d,
    }
}

fn built(l: &Lowered) -> Built {
    Built {
        ir: l.ir.clone(),
        m: l.tops[0],
        reads: Vec::new(),
        diags: Vec::new(),
    }
}

fn run(l: &Lowered, ins: &[(&str, u128)], dc: Dc) -> BTreeMap<String, u128> {
    // Every input that the module has, 0 unless given.
    let names: Vec<String> =
        l.ir.ops_of(l.tops[0])
            .into_iter()
            .filter(|o| l.ir.op_kind(*o) == OpKind::Input)
            .map(|o| l.ir.str(sc_word::StrId::new(l.ir.op_attr(o)[0])).to_owned())
            .collect();
    let full: Vec<(&str, u128)> = names
        .iter()
        .map(|n| {
            let v = ins.iter().find(|(m, _)| m == n).map_or(0, |(_, v)| *v);
            (n.as_str(), v)
        })
        .collect();
    eval(&built(l), &full, dc)
}

/// The module with `en`, `d` and `y`; `f` adds the drivers of `y`. All are four-state, 4 bits
/// wide but `en`.
fn tri_module(f: impl FnOnce(&mut ModBuilder<'_>, u32, u32, u32)) -> Exchange {
    let mut b = ExBuilder::new();
    let (t1, t4) = (b.bits(1, false, true), b.bits(4, false, true));
    let mut m = b.module("t");
    let en = m.input("en", t1);
    let d = m.input("d", t4);
    let y = m.output("y", t4);
    f(&mut m, en, d, y);
    m.done();
    b.finish(&[0])
}

/// `en ? d : 'z` (or the other way round when `inverted`).
fn pattern(m: &mut ModBuilder<'_>, en: u32, d: u32, inverted: bool) -> u32 {
    let t4 = m.bits(4, false, true);
    let z = m.xconst(t4, "0", "0", "f");
    let (c, rd) = (m.refv(en), m.refv(d));
    if inverted {
        m.cond(c, z, rd)
    } else {
        m.cond(c, rd, z)
    }
}

#[test]
fn tristate_pattern_lowers() {
    // assign y = en ? d : 'z;  and the same as a net declaration assignment.
    let assign = tri_module(|m, en, d, y| {
        let p = pattern(m, en, d, false);
        let l = m.refv(y);
        m.assign(l, p);
    });
    let decl = tri_module(|m, en, d, y| {
        let p = pattern(m, en, d, false);
        m.set_init(y, p);
    });
    for ex in [assign, decl] {
        let l = lowered(&ex);
        assert_eq!(l.diags, Vec::new());
        let b = built(&l);
        assert_eq!(b.count(OpKind::Tristate), 1);
        assert_eq!(b.count(OpKind::Mux), 0, "the driver is not a mux");
        let t = b.ops(OpKind::Tristate)[0];
        let args = l.ir.op_args(t);
        let widths: Vec<u32> = args.iter().map(|a| l.ir.value_width(*a)).collect();
        assert_eq!(widths, [1, 4], "the enable and the data");
        for en in 0..2u128 {
            for d in 0..16u128 {
                for dc in [Dc::Zero, Dc::Ones] {
                    let y = run(&l, &[("en", en), ("d", d)], dc)["y"];
                    let want = if en == 1 {
                        d
                    } else if dc == Dc::Ones {
                        15
                    } else {
                        0
                    };
                    assert_eq!(y, want, "en={en} d={d} {dc:?}");
                }
            }
        }
    }
}

#[test]
fn tristate_inverted_enable() {
    // assign y = en ? 'z : d;  drives d when en is 0.
    let ex = tri_module(|m, en, d, y| {
        let p = pattern(m, en, d, true);
        let l = m.refv(y);
        m.assign(l, p);
    });
    let l = lowered(&ex);
    let b = built(&l);
    assert_eq!(b.count(OpKind::Tristate), 1);
    assert_eq!(
        b.count(OpKind::Not),
        1,
        "the enable is the not of the condition"
    );
    for en in 0..2u128 {
        for d in 0..16u128 {
            for dc in [Dc::Zero, Dc::Ones] {
                let y = run(&l, &[("en", en), ("d", d)], dc)["y"];
                let want = if en == 0 {
                    d
                } else if dc == Dc::Ones {
                    15
                } else {
                    0
                };
                assert_eq!(y, want, "en={en} d={d} {dc:?}");
            }
        }
    }
}

#[test]
fn tristate_condition_is_a_truth_value() {
    // A wide condition enables when it is not zero.
    let mut b = ExBuilder::new();
    let (t2, t4) = (b.bits(2, false, true), b.bits(4, false, true));
    let mut m = b.module("t");
    let en = m.input("en", t2);
    let d = m.input("d", t4);
    let y = m.output("y", t4);
    let z = m.xconst(t4, "0", "0", "f");
    let (c, rd) = (m.refv(en), m.refv(d));
    let p = m.cond(c, rd, z);
    let l = m.refv(y);
    m.assign(l, p);
    m.done();
    let l = lowered(&b.finish(&[0]));
    for en in 0..4u128 {
        let y = run(&l, &[("en", en), ("d", 9)], Dc::Zero)["y"];
        assert_eq!(y, if en == 0 { 0 } else { 9 }, "en={en}");
    }
}

/// How the drivers of the bus `y` of `bus` are written.
#[derive(Clone, Copy, PartialEq, Eq)]
enum How {
    /// Every driver is an `assign`.
    Assigns,
    /// The first driver is the net declaration assignment, the others are `assign`s.
    DeclFirst,
}

/// A module with inputs `e0 e1 ..`, `d0 d1 ..` and the net `y` (of kind `kind`, an output) driven
/// by `n` tri-state drivers `e_i ? d_i : 'z`, in this order. The spans of the drivers are
/// `3..9`, `20..30`, `40..50` and so on.
fn bus(n: usize, kind: VarKind, how: How) -> Exchange {
    let mut b = ExBuilder::new();
    let (t1, t4) = (b.bits(1, false, true), b.bits(4, false, true));
    let mut m = b.module("t");
    let ins: Vec<(u32, u32)> = (0..n)
        .map(|i| (m.input(&format!("e{i}"), t1), m.input(&format!("d{i}"), t4)))
        .collect();
    let y = m.output("y", t4);
    for (i, (en, d)) in ins.into_iter().enumerate() {
        let p = pattern(&mut m, en, d, false);
        if i == 0 && how == How::DeclFirst {
            m.set_init(y, p);
        } else {
            let l = m.refv(y);
            m.assign(l, p);
        }
    }
    m.done();
    let mut ex = b.finish(&[0]);
    let md = &mut ex.modules[0];
    md.vars[y as usize].kind = kind;
    let first = usize::from(how == How::DeclFirst);
    for (k, a) in md.assigns.iter_mut().enumerate() {
        let i = k + first;
        a.span.start = if i == 0 {
            3
        } else {
            20 * u32::try_from(i).unwrap()
        };
        a.span.end = a.span.start + 10;
    }
    ex
}

/// What the bus resolves to for the enables `en` and the data `d`: the data of the first driver
/// that is enabled, and `dc` when none is.
fn first_enabled(en: &[u128], d: &[u128], dc: Dc) -> u128 {
    en.iter()
        .zip(d)
        .find(|(e, _)| **e == 1)
        .map_or(if dc == Dc::Ones { 15 } else { 0 }, |(_, d)| *d)
}

/// Runs the bus of `n` drivers over every enable pattern, with data that differs per driver,
/// and compares the output with `first_enabled`.
fn check_bus(l: &Lowered, n: usize) {
    for pat in 0..(1u32 << n) {
        let en: Vec<u128> = (0..n).map(|i| u128::from((pat >> i) & 1)).collect();
        // Different data per driver, so that a contention shows which driver won.
        let d: Vec<u128> = (0..n).map(|i| [5u128, 10, 3][i]).collect();
        let names: Vec<(String, u128)> = (0..n)
            .flat_map(|i| [(format!("e{i}"), en[i]), (format!("d{i}"), d[i])])
            .collect();
        let ins: Vec<(&str, u128)> = names.iter().map(|(k, v)| (k.as_str(), *v)).collect();
        for dc in [Dc::Zero, Dc::Ones] {
            assert_eq!(
                run(l, &ins, dc)["y"],
                first_enabled(&en, &d, dc),
                "en={en:?} {dc:?}"
            );
        }
    }
}

fn merge_notes(l: &Lowered) -> Vec<&Diagnostic> {
    l.diags.iter().filter(|d| d.code() == RTL0247).collect()
}

#[test]
fn two_tristate_drivers_merge() {
    let l = lowered(&bus(2, VarKind::Wire, How::Assigns));
    let b = built(&l);
    // One driver of the net: the enables are or-ed, the data is a priority mux.
    assert_eq!(b.count(OpKind::Tristate), 1);
    assert_eq!(b.count(OpKind::Mux), 1);
    assert_eq!(b.count(OpKind::Or), 1);
    check_bus(&l, 2);
    let notes = merge_notes(&l);
    assert_eq!(notes.len(), 1, "{:#?}", l.diags);
    assert_eq!(notes[0].severity(), Severity::Note);
    assert_eq!(
        notes[0].message,
        "bits [3:0] of `y` have 2 tri-state drivers; the first driver in this order whose enable is set drives them, and they are a don't care when no driver is enabled: the continuous assignment at test.sv:3..13, the continuous assignment at test.sv:20..30"
    );
    assert_eq!(
        notes[0].payload,
        serde_json::json!({ "variable": "y", "low": 0, "high": 4, "drivers": 2 })
    );
}

#[test]
fn three_tristate_drivers_merge_in_driver_order() {
    for kind in [VarKind::Wire, VarKind::Tri] {
        let l = lowered(&bus(3, kind, How::Assigns));
        let b = built(&l);
        assert_eq!(b.count(OpKind::Tristate), 1);
        assert_eq!(b.count(OpKind::Mux), 2, "a chain of two muxes");
        let or = b.ops(OpKind::Or)[0];
        assert_eq!(l.ir.op_args(or).len(), 3, "the enable is the or of three");
        check_bus(&l, 3);
        assert_eq!(merge_notes(&l).len(), 1);
    }
}

#[test]
fn tristate_drivers_of_a_declaration_and_assigns_merge() {
    // wire [3:0] y = e0 ? d0 : 'z;  assign y = e1 ? d1 : 'z;  assign y = e2 ? d2 : 'z;
    let l = lowered(&bus(3, VarKind::Wire, How::DeclFirst));
    assert_eq!(built(&l).count(OpKind::Tristate), 1);
    check_bus(&l, 3);
    let notes = merge_notes(&l);
    assert_eq!(notes.len(), 1);
    assert!(
        notes[0]
            .message
            .contains("the net declaration assignment of `y` at"),
        "{}",
        notes[0].message
    );
}

#[test]
fn tristate_contention_and_all_off() {
    let l = lowered(&bus(2, VarKind::Wire, How::Assigns));
    let go =
        |e0, e1, d0, d1, dc| run(&l, &[("e0", e0), ("e1", e1), ("d0", d0), ("d1", d1)], dc)["y"];
    // Nothing enabled: a don't care, which the evaluation picks as 0 or all ones.
    assert_eq!(go(0, 0, 5, 10, Dc::Zero), 0);
    assert_eq!(go(0, 0, 5, 10, Dc::Ones), 15);
    // Two drivers enabled with the same data: that data (IEEE 1800-2023 Table 6-2).
    assert_eq!(go(1, 1, 6, 6, Dc::Zero), 6);
    assert_eq!(go(1, 1, 6, 6, Dc::Ones), 6);
    // Two drivers enabled with different data: x in the standard, a don't care here; the
    // lowering takes the first driver, whatever the don't care choice is.
    assert_eq!(go(1, 1, 5, 10, Dc::Zero), 5);
    assert_eq!(go(1, 1, 5, 10, Dc::Ones), 5);
    assert_eq!(go(1, 1, 10, 5, Dc::Zero), 10);
    // One driver enabled: its data.
    assert_eq!(go(0, 1, 5, 10, Dc::Zero), 10);
    assert_eq!(go(1, 0, 5, 10, Dc::Zero), 5);
}

#[test]
fn merged_drivers_leave_no_unused_driver_ops() {
    // Only the merged tristate is left, and the module verifies (see `lowered`).
    let l = lowered(&bus(3, VarKind::Wire, How::Assigns));
    let b = built(&l);
    assert_eq!(b.ops(OpKind::Tristate).len(), 1);
    let t = b.ops(OpKind::Tristate)[0];
    let outs = b.ops(OpKind::Output);
    assert_eq!(
        l.ir.op_args(outs[0]),
        l.ir.op_results(t)
            .map(sc_word::ValueId::new)
            .collect::<Vec<_>>()
    );
}

#[test]
fn tristate_drivers_of_a_uwire_or_a_variable_are_rtl0248() {
    for kind in [VarKind::Uwire, VarKind::Variable] {
        let d = errors(&bus(2, kind, How::Assigns));
        assert_eq!(d.len(), 1, "{d:#?}");
        assert_eq!(d[0].code(), RTL0248);
        assert_eq!(d[0].severity(), Severity::Error);
        assert_eq!(
            d[0].message,
            "bits [3:0] of `y` have more than one tri-state driver: the continuous assignment at test.sv:3..13 and the continuous assignment at test.sv:20..30"
        );
        assert_eq!(
            d[0].payload,
            serde_json::json!({ "variable": "y", "low": 0, "high": 4 })
        );
    }
}

#[test]
fn tristate_drivers_of_different_bits_are_rtl0245() {
    // y[3:0] and y[2:1] are both driven by tri-state drivers.
    let mut b = ExBuilder::new();
    let (t1, t2, t4) = (
        b.bits(1, false, true),
        b.bits(2, false, true),
        b.bits(4, false, true),
    );
    let mut m = b.module("t");
    let en = m.input("en", t1);
    let d4 = m.input("d4", t4);
    let d2 = m.input("d2", t2);
    let y = m.output("y", t4);
    let p = pattern(&mut m, en, d4, false);
    let l = m.refv(y);
    m.assign(l, p);
    let z = m.xconst(t2, "0", "0", "3");
    let (c, rd) = (m.refv(en), m.refv(d2));
    let p = m.cond(c, rd, z);
    let base = m.refv(y);
    let part = m.expr(Expr::Range {
        base,
        msb: 2,
        lsb: 1,
        left: 3,
        right: 0,
        elem: 1,
        ty: t2,
        span: span(),
    });
    m.assign(part, p);
    m.done();
    let mut ex = b.finish(&[0]);
    ex.modules[0].assigns[0].span.start = 3;
    ex.modules[0].assigns[0].span.end = 9;
    ex.modules[0].assigns[1].span.start = 20;
    ex.modules[0].assigns[1].span.end = 30;
    let d = errors(&ex);
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0].code(), RTL0245);
    assert_eq!(d[0].severity(), Severity::Error);
    assert_eq!(
        d[0].message,
        "bits [2:1] of `y` have more than one tri-state driver: the continuous assignment at test.sv:3..9 and the continuous assignment at test.sv:20..30"
    );
}

#[test]
fn tristate_drivers_of_disjoint_bits_are_fine() {
    // y[3:2] and y[1:0] each have one tri-state driver.
    let mut b = ExBuilder::new();
    let (t1, t2, t4) = (
        b.bits(1, false, true),
        b.bits(2, false, true),
        b.bits(4, false, true),
    );
    let mut m = b.module("t");
    let en = m.input("en", t1);
    let d = m.input("d", t2);
    let y = m.output("y", t4);
    for (hi, lo) in [(3, 2), (1, 0)] {
        let z = m.xconst(t2, "0", "0", "3");
        let (c, rd) = (m.refv(en), m.refv(d));
        let p = m.cond(c, rd, z);
        let base = m.refv(y);
        let part = m.expr(crate::exchange::model::Expr::Range {
            base,
            msb: hi,
            lsb: lo,
            left: 3,
            right: 0,
            elem: 1,
            ty: t2,
            span: span(),
        });
        m.assign(part, p);
    }
    m.done();
    let l = lowered(&b.finish(&[0]));
    assert_eq!(built(&l).count(OpKind::Tristate), 2);
    let y = run(&l, &[("en", 1), ("d", 2)], Dc::Zero)["y"];
    assert_eq!(y, 0b1010);
}

#[test]
fn tristate_and_plain_driver_is_rtl0202() {
    // A tri-state driver and an ordinary driver of the same bits are an ordinary conflict.
    let ex = tri_module(|m, en, d, y| {
        let p = pattern(m, en, d, false);
        let l = m.refv(y);
        m.assign(l, p);
        let (l, r) = (m.refv(y), m.refv(d));
        m.assign(l, r);
    });
    let d = errors(&ex);
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0].code(), RTL0202);
}

#[test]
fn z_outside_tristate_is_rtl0201() {
    // assign y = 'z;
    let ex = tri_module(|m, _, _, y| {
        let t4 = m.bits(4, false, true);
        let z = m.xconst(t4, "0", "0", "f");
        let l = m.refv(y);
        m.assign(l, z);
    });
    let d = errors(&ex);
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0].code(), RTL0201);
    assert_eq!(
        d[0].message,
        "a constant has z bits (mask 0xf) outside a tri-state driver"
    );
    // y = a | 4'bz000
    let ex = tri_module(|m, _, d, y| {
        let t4 = m.bits(4, false, true);
        let z = m.xconst(t4, "0", "0", "8");
        let rd = m.refv(d);
        let or = m.binary(BinOp::Or, rd, z);
        let l = m.refv(y);
        m.assign(l, or);
    });
    let d = errors(&ex);
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0].code(), RTL0201);
    assert_eq!(
        d[0].message,
        "a constant has z bits (mask 0x8) outside a tri-state driver"
    );
    // Some of the bits are z: not an idle arm.
    let ex = tri_module(|m, en, d, y| {
        let t4 = m.bits(4, false, true);
        let z = m.xconst(t4, "0", "0", "a");
        let (c, rd) = (m.refv(en), m.refv(d));
        let p = m.cond(c, rd, z);
        let l = m.refv(y);
        m.assign(l, p);
    });
    assert_eq!(errors(&ex)[0].code(), RTL0201);
    // Both arms z.
    let ex = tri_module(|m, en, _, y| {
        let t4 = m.bits(4, false, true);
        let (z1, z2) = (m.xconst(t4, "0", "0", "f"), m.xconst(t4, "0", "0", "f"));
        let c = m.refv(en);
        let p = m.cond(c, z1, z2);
        let l = m.refv(y);
        m.assign(l, p);
    });
    assert_eq!(errors(&ex)[0].code(), RTL0201);
    // A procedure has no tri-state driver.
    let ex = tri_module(|m, en, d, y| {
        let p = pattern(m, en, d, false);
        let l = m.refv(y);
        let s = m.stmt_assign(l, p, false);
        m.proc_comb(s);
    });
    let d = errors(&ex);
    assert_eq!(d[0].code(), RTL0201, "{d:#?}");
}

/// A net `w` of kind `kind` driven by `a & b` (by an `assign`, or by its declaration when
/// `decl`) and read by `y = w ^ c`.
fn net_module(kind: VarKind, decl: bool) -> Exchange {
    let mut b = ExBuilder::new();
    let t4 = b.bits(4, false, false);
    let mut m = b.module("t");
    let (a, bb, c) = (m.input("a", t4), m.input("b", t4), m.input("c", t4));
    let y = m.output("y", t4);
    let w = m.var("w", kind, t4);
    let (ra, rb) = (m.refv(a), m.refv(bb));
    let and = m.binary(BinOp::And, ra, rb);
    if decl {
        m.set_init(w, and);
    } else {
        let l = m.refv(w);
        m.assign(l, and);
    }
    let (rw, rc) = (m.refv(w), m.refv(c));
    let xor = m.binary(BinOp::Xor, rw, rc);
    let l = m.refv(y);
    m.assign(l, xor);
    m.done();
    b.finish(&[0])
}

#[test]
fn uwire_lowers_like_wire() {
    let text = |l: &Lowered| sc_word::print(&l.ir, &Design::new());
    for decl in [false, true] {
        let uw = lowered(&net_module(VarKind::Uwire, decl));
        let w = lowered(&net_module(VarKind::Wire, decl));
        assert_eq!(text(&uw), text(&w), "decl={decl}");
        assert_eq!(uw.diags, Vec::new(), "the net is driven, decl={decl}");
        for (a, b, c) in [(0u128, 0u128, 0u128), (15, 15, 0), (12, 10, 5), (3, 5, 15)] {
            let y = run(&uw, &[("a", a), ("b", b), ("c", c)], Dc::Zero)["y"];
            assert_eq!(y, (a & b) ^ c, "decl={decl}");
        }
    }
}

#[test]
fn tri_net_lowers_like_wire() {
    let text = |l: &Lowered| sc_word::print(&l.ir, &Design::new());
    for decl in [false, true] {
        let tri = lowered(&net_module(VarKind::Tri, decl));
        let w = lowered(&net_module(VarKind::Wire, decl));
        assert_eq!(text(&tri), text(&w), "decl={decl}");
    }
}

#[test]
fn replicated_z_is_an_idle_arm() {
    // en ? d : {4{1'bz}}   and   en ? d : {2'bzz, 2'bzz}
    for concat in [false, true] {
        let ex = tri_module(|m, en, d, y| {
            let t1 = m.bits(1, false, true);
            let t2 = m.bits(2, false, true);
            let t4 = m.bits(4, false, true);
            let idle = if concat {
                let (a, b) = (m.xconst(t2, "0", "0", "3"), m.xconst(t2, "0", "0", "3"));
                m.expr(Expr::Concat {
                    items: vec![a, b],
                    ty: t4,
                    span: span(),
                })
            } else {
                let bit = m.xconst(t1, "0", "0", "1");
                m.expr(Expr::Repl {
                    count: 4,
                    a: bit,
                    ty: t4,
                    span: span(),
                })
            };
            let (c, rd) = (m.refv(en), m.refv(d));
            let p = m.cond(c, rd, idle);
            let l = m.refv(y);
            m.assign(l, p);
        });
        let l = lowered(&ex);
        assert_eq!(built(&l).count(OpKind::Tristate), 1, "concat={concat}");
        for en in 0..2u128 {
            let y = run(&l, &[("en", en), ("d", 9)], Dc::Zero)["y"];
            assert_eq!(y, if en == 1 { 9 } else { 0 });
        }
    }
    // A replicated z elsewhere is still RTL0201.
    let ex = tri_module(|m, _, _, y| {
        let t1 = m.bits(1, false, true);
        let t4 = m.bits(4, false, true);
        let bit = m.xconst(t1, "0", "0", "1");
        let r = m.expr(Expr::Repl {
            count: 4,
            a: bit,
            ty: t4,
            span: span(),
        });
        let l = m.refv(y);
        m.assign(l, r);
    });
    let d = errors(&ex);
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0].code(), RTL0201);
}

/// A module `drv` with `y = en ? d : 'z` and a top with two instances on one net.
fn two_instances(tri_second: bool) -> Exchange {
    let mut b = ExBuilder::new();
    let (t1, t4) = (b.bits(1, false, true), b.bits(4, false, true));
    let mut drv = b.module("drv");
    let (en, d, y) = (drv.input("en", t1), drv.input("d", t4), drv.output("y", t4));
    let p = pattern(&mut drv, en, d, false);
    let l = drv.refv(y);
    drv.assign(l, p);
    let mdrv = drv.done();
    let mplain = if tri_second {
        0
    } else {
        let mut plain = b.module("plain");
        let (d, y) = (plain.input("d", t4), plain.output("y", t4));
        let (l, r) = (plain.refv(y), plain.refv(d));
        plain.assign(l, r);
        plain.done()
    };
    let mut top = b.module("top");
    let (e0, e1, d0, d1) = (
        top.input("e0", t1),
        top.input("e1", t1),
        top.input("d0", t4),
        top.input("d1", t4),
    );
    let y = top.output("y", t4);
    let conns = |top: &mut ModBuilder<'_>, en: u32, d: u32| {
        let (re, rd, ry) = (top.refv(en), top.refv(d), top.refv(y));
        vec![Some(re), Some(rd), Some(ry)]
    };
    let c0 = conns(&mut top, e0, d0);
    top.inst("u0", mdrv, &c0);
    if tri_second {
        let c1 = conns(&mut top, e1, d1);
        top.inst("u1", mdrv, &c1);
    } else {
        let (rd, ry) = (top.refv(d1), top.refv(y));
        top.inst("u1", mplain, &[Some(rd), Some(ry)]);
    }
    top.done();
    let top_index = if tri_second { 1 } else { 2 };
    let mut ex = b.finish(&[top_index]);
    ex.modules[top_index as usize].insts[0].span.start = 5;
    ex.modules[top_index as usize].insts[0].span.end = 9;
    ex.modules[top_index as usize].insts[1].span.start = 11;
    ex.modules[top_index as usize].insts[1].span.end = 15;
    ex
}

#[test]
fn tristate_through_instances_is_rtl0246() {
    let d = errors(&two_instances(true));
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0].code(), RTL0246);
    assert_eq!(
        d[0].message,
        "bits [3:0] of `y` have more than one tri-state driver: the instance `u0` at test.sv:5..9 and the instance `u1` at test.sv:11..15"
    );
    // A tri-state source and a plain one are an ordinary conflict.
    let d = errors(&two_instances(false));
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0].code(), RTL0202);
}

/// A module `name` with `y = en ? d : 'z` written either as one assignment or as two halves
/// (`y[3:2]` and `y[1:0]`), or by an instance of `inner`.
fn driver_module(b: &mut ExBuilder, name: &str, how: Result<(), u32>, halves: bool) -> u32 {
    let (t1, t2, t4) = (
        b.bits(1, false, true),
        b.bits(2, false, true),
        b.bits(4, false, true),
    );
    let mut m = b.module(name);
    let (en, d, y) = (m.input("en", t1), m.input("d", t4), m.output("y", t4));
    match how {
        Err(inner) => {
            let conns: Vec<Option<u32>> = [en, d, y].iter().map(|v| Some(m.refv(*v))).collect();
            m.inst("in0", inner, &conns);
        }
        Ok(()) if halves => {
            for (hi, lo) in [(3, 2), (1, 0)] {
                let z = m.xconst(t2, "0", "0", "3");
                let c = m.refv(en);
                let part = |m: &mut ModBuilder<'_>, v: u32| {
                    let base = m.refv(v);
                    m.expr(Expr::Range {
                        base,
                        msb: hi,
                        lsb: lo,
                        left: 3,
                        right: 0,
                        elem: 1,
                        ty: t2,
                        span: span(),
                    })
                };
                let data = part(&mut m, d);
                let p = m.cond(c, data, z);
                let target = part(&mut m, y);
                m.assign(target, p);
            }
        }
        Ok(()) => {
            let p = pattern(&mut m, en, d, false);
            let l = m.refv(y);
            m.assign(l, p);
        }
    }
    m.done()
}

/// A top with two instances of `callee` on one net `y`.
fn top_of_two(mut b: ExBuilder, callee: u32) -> Exchange {
    let (t1, t4) = (b.bits(1, false, true), b.bits(4, false, true));
    let mut top = b.module("top");
    let (e0, e1, d0, d1) = (
        top.input("e0", t1),
        top.input("e1", t1),
        top.input("d0", t4),
        top.input("d1", t4),
    );
    let y = top.output("y", t4);
    for (n, (e, d)) in [(e0, d0), (e1, d1)].into_iter().enumerate() {
        let conns: Vec<Option<u32>> = [e, d, y].iter().map(|v| Some(top.refv(*v))).collect();
        top.inst(&format!("u{n}"), callee, &conns);
    }
    let t = top.done();
    b.finish(&[t])
}

#[test]
fn tristate_halves_and_levels_of_hierarchy_are_rtl0246() {
    let message = "bits [3:0] of `y` have more than one tri-state driver: the instance `u0` at test.sv:0..0 and the instance `u1` at test.sv:0..0";
    // The output is a concat of two tri-state halves.
    let mut b = ExBuilder::new();
    let halves = driver_module(&mut b, "halves", Ok(()), true);
    let ex = top_of_two(b, halves);
    let l = lower(&ex, &OPTS, None);
    let d = l.expect_err("two tri-state sources");
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(
        (d[0].code().clone(), d[0].message.as_str()),
        (RTL0246, message)
    );
    // The tri-state driver is two levels down.
    let mut b = ExBuilder::new();
    let drv = driver_module(&mut b, "drv", Ok(()), false);
    let mid = driver_module(&mut b, "mid", Err(drv), false);
    let top = driver_module(&mut b, "outer", Err(mid), false);
    let ex = top_of_two(b, top);
    let d = lower(&ex, &OPTS, None).expect_err("two tri-state sources");
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(
        (d[0].code().clone(), d[0].message.as_str()),
        (RTL0246, message)
    );
}

#[test]
fn merged_bus_lowers_to_golden() {
    // Three drivers of a wire, the first one the net declaration assignment.
    let l = lowered(&bus(3, VarKind::Wire, How::DeclFirst));
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/word/built/tristate_merge3.word");
    let want = std::fs::read_to_string(&path).unwrap_or_default();
    assert_eq!(sc_word::print(&l.ir, &Design::new()), want);
}

/// A bus `y` with the drivers `e0 ? d0 : 'z` and `e1 ? d1 : 'z` and a plain driver `y = c`, as
/// an `assign` or as an `always_comb`.
fn bus_and_plain(procedure: bool) -> Exchange {
    let mut b = ExBuilder::new();
    let (t1, t4) = (b.bits(1, false, true), b.bits(4, false, true));
    let mut m = b.module("t");
    let (e0, d0) = (m.input("e0", t1), m.input("d0", t4));
    let (e1, d1) = (m.input("e1", t1), m.input("d1", t4));
    let c = m.input("c", t4);
    let y = m.output("y", t4);
    for (e, d) in [(e0, d0), (e1, d1)] {
        let p = pattern(&mut m, e, d, false);
        let l = m.refv(y);
        m.assign(l, p);
    }
    let (l, r) = (m.refv(y), m.refv(c));
    if procedure {
        let st = m.stmt_assign(l, r, false);
        m.proc_comb(st);
    } else {
        m.assign(l, r);
    }
    m.done();
    b.finish(&[0])
}

#[test]
fn two_tristate_drivers_and_a_plain_driver_are_one_rtl0202() {
    // The plain driver conflicts with the merge; nothing else is reported.
    for procedure in [false, true] {
        let d = errors(&bus_and_plain(procedure));
        assert_eq!(d.len(), 1, "procedure={procedure} {d:#?}");
        assert_eq!(d[0].code(), RTL0202, "procedure={procedure}");
        assert!(
            d[0].message
                .starts_with("bits [3:0] of `y` have more than one driver:"),
            "{}",
            d[0].message
        );
    }
}

/// `y` is driven by `e0 ? <data> : 'z` and `e1 ? d1 : 'z`, where the data reads the net `t`
/// made by `make`.
fn bus_reading(make: impl FnOnce(&mut ModBuilder<'_>, u32, u32) -> u32) -> Exchange {
    let mut b = ExBuilder::new();
    let (t1, t4) = (b.bits(1, false, true), b.bits(4, false, true));
    let mut m = b.module("t");
    let (e0, e1, e2) = (m.input("e0", t1), m.input("e1", t1), m.input("e2", t1));
    let (d1, d2) = (m.input("d1", t4), m.input("d2", t4));
    let y = m.output("y", t4);
    let t = make(&mut m, e2, d2);
    let z = m.xconst(t4, "0", "0", "f");
    let (c, rt) = (m.refv(e0), m.refv(t));
    let p = m.cond(c, rt, z);
    let l = m.refv(y);
    m.assign(l, p);
    let p = pattern(&mut m, e1, d1, false);
    let l = m.refv(y);
    m.assign(l, p);
    m.done();
    b.finish(&[0])
}

#[test]
fn tristate_data_that_reads_a_net_that_can_be_z_is_rtl0249() {
    let t4 = |m: &mut ModBuilder<'_>| m.bits(4, false, true);
    // wire [3:0] t = e2 ? d2 : 'z;
    let driven_z = bus_reading(|m, e2, d2| {
        let ty = t4(m);
        let t = m.var("t", VarKind::Wire, ty);
        let p = pattern(m, e2, d2, false);
        m.set_init(t, p);
        t
    });
    // wire [3:0] u;  never driven
    let undriven = bus_reading(|m, _, _| {
        let ty = t4(m);
        m.var("u", VarKind::Wire, ty)
    });
    // wire [3:0] t = e2 ? d2 : 'z;  wire [3:0] v = t;
    let through = bus_reading(|m, e2, d2| {
        let ty = t4(m);
        let t = m.var("t", VarKind::Wire, ty);
        let p = pattern(m, e2, d2, false);
        m.set_init(t, p);
        let v = m.var("v", VarKind::Wire, ty);
        let rt = m.refv(t);
        m.set_init(v, rt);
        v
    });
    for (ex, bad) in [(driven_z, "t"), (undriven, "u"), (through, "v")] {
        let d = errors(&ex);
        assert_eq!(d.len(), 1, "{bad}: {d:#?}");
        assert_eq!(d[0].code(), RTL0249, "{bad}");
        assert_eq!(d[0].severity(), Severity::Error);
        assert_eq!(
            d[0].message,
            format!(
                "the data of the continuous assignment at test.sv:0..0, one of the tri-state drivers of `y`, reads `{bad}`, which can be z"
            )
        );
        assert_eq!(
            d[0].payload,
            serde_json::json!({ "variable": "y", "reads": bad })
        );
    }
    // A net that a plain assignment drives from inputs is never z: the merge works.
    let ok = bus_reading(|m, _, d2| {
        let ty = t4(m);
        let t = m.var("t", VarKind::Wire, ty);
        let r = m.refv(d2);
        m.set_init(t, r);
        t
    });
    let l = lowered(&ok);
    assert_eq!(merge_notes(&l).len(), 1);
    // A single tri-state driver may read a z net: nothing is merged.
    let single = tri_module(|m, en, d, y| {
        let t4 = m.bits(4, false, true);
        let u = m.var("u", VarKind::Wire, t4);
        let z = m.xconst(t4, "0", "0", "f");
        let (c, ru) = (m.refv(en), m.refv(u));
        let p = m.cond(c, ru, z);
        let l = m.refv(y);
        m.assign(l, p);
        let _ = d;
    });
    assert!(lower(&single, &OPTS, None).is_ok());
}

#[test]
fn an_instance_and_an_assign_driving_one_bus_is_rtl0246() {
    // drv: y = en ? d : 'z;   top: drv u0 (.y(y)); assign y = e1 ? d1 : 'z;
    let mut b = ExBuilder::new();
    let (t1, t4) = (b.bits(1, false, true), b.bits(4, false, true));
    let mut drv = b.module("drv");
    let (en, d, y) = (drv.input("en", t1), drv.input("d", t4), drv.output("y", t4));
    let p = pattern(&mut drv, en, d, false);
    let l = drv.refv(y);
    drv.assign(l, p);
    let mdrv = drv.done();
    let mut top = b.module("top");
    let (e0, e1) = (top.input("e0", t1), top.input("e1", t1));
    let (d0, d1) = (top.input("d0", t4), top.input("d1", t4));
    let y = top.output("y", t4);
    let conns: Vec<Option<u32>> = [e0, d0, y].iter().map(|v| Some(top.refv(*v))).collect();
    top.inst("u0", mdrv, &conns);
    let p = pattern(&mut top, e1, d1, false);
    let l = top.refv(y);
    top.assign(l, p);
    let t = top.done();
    let mut ex = b.finish(&[t]);
    ex.modules[t as usize].insts[0].span.start = 5;
    ex.modules[t as usize].insts[0].span.end = 9;
    ex.modules[t as usize].assigns[0].span.start = 11;
    ex.modules[t as usize].assigns[0].span.end = 15;
    let d = errors(&ex);
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0].code(), RTL0246);
    assert_eq!(
        d[0].message,
        "bits [3:0] of `y` have more than one tri-state driver: the continuous assignment at test.sv:11..15 and the instance `u0` at test.sv:5..9"
    );
}

#[test]
fn a_concat_target_merges_and_leaves_no_dead_slice() {
    // assign {y, w} = e0 ? d8 : 'z;   assign y = e1 ? c : 'z;
    let mut b = ExBuilder::new();
    let (t1, t4, t8) = (
        b.bits(1, false, true),
        b.bits(4, false, true),
        b.bits(8, false, true),
    );
    let mut m = b.module("t");
    let (e0, e1) = (m.input("e0", t1), m.input("e1", t1));
    let (d8, c) = (m.input("d8", t8), m.input("c", t4));
    let (y, w) = (m.output("y", t4), m.output("w", t4));
    let z = m.xconst(t8, "0", "0", "ff");
    let (rc, rd) = (m.refv(e0), m.refv(d8));
    let p = m.cond(rc, rd, z);
    let (ly, lw) = (m.refv(y), m.refv(w));
    let cat = m.expr(Expr::Concat {
        items: vec![ly, lw],
        ty: t8,
        span: span(),
    });
    m.assign(cat, p);
    let p = pattern(&mut m, e1, c, false);
    let l = m.refv(y);
    m.assign(l, p);
    m.done();
    let l = lowered(&b.finish(&[0]));
    let bl = built(&l);
    // The driver of `w` and the merged driver of `y`.
    assert_eq!(bl.count(OpKind::Tristate), 2);
    // The slice of the driver for `w`, and the slice of its data for `y`: the slice of the
    // tri-state value for `y` is gone.
    assert_eq!(bl.count(OpKind::Slice), 2);
    let want = |e0: u128, e1: u128, dc: Dc| {
        let dcv = if dc == Dc::Ones { 15 } else { 0 };
        let y = if e0 == 1 {
            0xA
        } else if e1 == 1 {
            3
        } else {
            dcv
        };
        let w = if e0 == 1 { 5 } else { dcv };
        (y, w)
    };
    for e0 in 0..2u128 {
        for e1 in 0..2u128 {
            for dc in [Dc::Zero, Dc::Ones] {
                let r = run(&l, &[("e0", e0), ("e1", e1), ("d8", 0xA5), ("c", 3)], dc);
                assert_eq!((r["y"], r["w"]), want(e0, e1, dc), "e0={e0} e1={e1} {dc:?}");
            }
        }
    }
}

#[test]
fn one_assign_driving_a_range_twice_is_an_ordinary_conflict() {
    // assign {y, y} = e0 ? d8 : 'z;   assign y = e1 ? d1 : 'z;
    let mut b = ExBuilder::new();
    let (t1, t4, t8) = (
        b.bits(1, false, true),
        b.bits(4, false, true),
        b.bits(8, false, true),
    );
    let mut m = b.module("t");
    let (e0, e1) = (m.input("e0", t1), m.input("e1", t1));
    let (d8, d1) = (m.input("d8", t8), m.input("d1", t4));
    let y = m.output("y", t4);
    let z = m.xconst(t8, "0", "0", "ff");
    let (rc, rd) = (m.refv(e0), m.refv(d8));
    let p = m.cond(rc, rd, z);
    let (l1, l2) = (m.refv(y), m.refv(y));
    let cat = m.expr(Expr::Concat {
        items: vec![l1, l2],
        ty: t8,
        span: span(),
    });
    m.assign(cat, p);
    let p = pattern(&mut m, e1, d1, false);
    let l = m.refv(y);
    m.assign(l, p);
    m.done();
    let d = errors(&b.finish(&[0]));
    assert_eq!(d.len(), 1, "{d:#?}");
    for x in &d {
        assert_eq!(x.code(), RTL0202, "{d:#?}");
        assert!(
            x.message.contains("have more than one driver"),
            "{}",
            x.message
        );
    }
}
