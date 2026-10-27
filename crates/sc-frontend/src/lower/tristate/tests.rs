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

use crate::codes::{RTL0201, RTL0202, RTL0214};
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

#[test]
fn two_tristate_drivers_is_rtl0214() {
    let mut ex = tri_module(|m, en, d, y| {
        for _ in 0..2 {
            let p = pattern(m, en, d, false);
            let l = m.refv(y);
            m.assign(l, p);
        }
    });
    ex.modules[0].assigns[0].span.start = 3;
    ex.modules[0].assigns[0].span.end = 9;
    ex.modules[0].assigns[1].span.start = 20;
    ex.modules[0].assigns[1].span.end = 30;
    let d = errors(&ex);
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0].code(), RTL0214);
    assert_eq!(d[0].severity(), Severity::Error);
    assert_eq!(
        d[0].message,
        "bits [3:0] of `y` have more than one tri-state driver: the continuous assignment at test.sv:3..9 and the continuous assignment at test.sv:20..30"
    );
    assert_eq!(
        d[0].payload,
        serde_json::json!({ "variable": "y", "low": 0, "high": 4 })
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
fn tristate_through_instances_is_rtl0214() {
    let d = errors(&two_instances(true));
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0].code(), RTL0214);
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
fn tristate_halves_and_levels_of_hierarchy_are_rtl0214() {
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
        (RTL0214, message)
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
        (RTL0214, message)
    );
}
