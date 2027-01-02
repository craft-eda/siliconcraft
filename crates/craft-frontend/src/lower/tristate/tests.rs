//! Tests of the lowering of tri-state drivers.

#![allow(
    clippy::too_many_lines,
    clippy::many_single_char_names,
    reason = "one test per rule, with operands a, b and c"
)]

use std::collections::BTreeMap;

use craft_api::diag::{Diagnostic, Severity};
use craft_db::Design;
use craft_word::{OpKind, VerifyOptions};

use crate::codes::{RTL0201, RTL0202, RTL0245, RTL0246, RTL0247, RTL0248, RTL0249, RTL0261};
use crate::exchange::build::{ExBuilder, ModBuilder, span};
use crate::exchange::model::{BinOp, Edge, Exchange, Expr, VarKind};
use crate::lower::eval::{Built, Dc, OPTS, eval};
use crate::lower::{Lowered, lower};

fn lowered(ex: &Exchange) -> Lowered {
    let l = lower(ex, &OPTS, None).unwrap_or_else(|d| panic!("lowering failed: {d:#?}"));
    let r = craft_word::verify(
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
            .map(|o| {
                l.ir.str(craft_word::StrId::new(l.ir.op_attr(o)[0]))
                    .to_owned()
            })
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

/// `k ? 'z : y` (or `k ? y : 'z` when `z_first` is false) where `k` is a constant 1-bit value:
/// the arm that is not taken reads `y` itself.
fn const_cond_self(m: &mut ModBuilder<'_>, y: u32, k: &str, z_first: bool) -> u32 {
    let (t1, t4) = (m.bits(1, false, true), m.bits(4, false, true));
    let c = m.konst(t1, k);
    let z = m.xconst(t4, "0", "0", "f");
    let ry = m.refv(y);
    if z_first {
        m.cond(c, z, ry)
    } else {
        m.cond(c, ry, z)
    }
}

#[test]
fn constant_condition_that_takes_the_z_arm_is_an_idle_driver() {
    // assign y = 1 ? 'z : y;  and  assign y = 0 ? y : 'z;  (IEEE 1800-2023 11.4.11): the arm
    // that is not taken is not read, so the driver is idle and there is no loop through `y`.
    for (k, z_first) in [("1", true), ("0", false)] {
        let ex = tri_module(|m, _, _, y| {
            let p = const_cond_self(m, y, k, z_first);
            let l = m.refv(y);
            m.assign(l, p);
        });
        let l = lowered(&ex);
        assert_eq!(l.diags, Vec::new(), "k={k}");
        assert_eq!(built(&l).count(OpKind::Tristate), 1, "k={k}");
        for dc in [Dc::Zero, Dc::Ones] {
            let y = run(&l, &[("en", 1), ("d", 5)], dc)["y"];
            assert_eq!(y, if dc == Dc::Ones { 15 } else { 0 }, "k={k} {dc:?}");
        }
    }
}

#[test]
fn constant_condition_that_takes_the_data_arm_drives_it() {
    // assign y = 1 ? d : 'z;  and  assign y = 0 ? 'z : d;
    for (k, z_first) in [("1", false), ("0", true)] {
        let ex = tri_module(|m, _, d, y| {
            let (t1, t4) = (m.bits(1, false, true), m.bits(4, false, true));
            let c = m.konst(t1, k);
            let z = m.xconst(t4, "0", "0", "f");
            let rd = m.refv(d);
            let p = if z_first {
                m.cond(c, z, rd)
            } else {
                m.cond(c, rd, z)
            };
            let l = m.refv(y);
            m.assign(l, p);
        });
        let l = lowered(&ex);
        for dv in 0..16u128 {
            assert_eq!(run(&l, &[("en", 0), ("d", dv)], Dc::Zero)["y"], dv, "k={k}");
        }
    }
}

#[test]
fn idle_constant_driver_leaves_the_net_to_the_other_drivers() {
    // assign y = 1 ? 'z : y;  assign y = en ? d : 'z;  gives d when en is 1.
    let ex = tri_module(|m, en, d, y| {
        let p = const_cond_self(m, y, "1", true);
        let l = m.refv(y);
        m.assign(l, p);
        let p = pattern(m, en, d, false);
        let l = m.refv(y);
        m.assign(l, p);
    });
    let l = lowered(&ex);
    for dv in 0..16u128 {
        assert_eq!(run(&l, &[("en", 1), ("d", dv)], Dc::Zero)["y"], dv);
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

/// What the bus resolves to for the enables `en` and the data `d`: each bit is that of the enabled
/// drivers when they agree in it, and that of `dc` when none is enabled or two enabled drivers
/// differ in it (IEEE 1800-2023 6.6.1, Table 6-2).
fn resolved(en: &[u128], d: &[u128], dc: Dc) -> u128 {
    let on = || en.iter().zip(d).filter(|(e, _)| **e == 1).map(|(_, d)| *d);
    let (ones, zeros) = (
        on().fold(15, |all, d| all & d),
        on().fold(0, |all, d| all | d),
    );
    let is_on = on().next().is_some();
    let known = if is_on { ones | (!zeros & 15) } else { 0 };
    let free = if dc == Dc::Ones { 15 } else { 0 };
    (zeros & known) | (free & !known)
}

/// Runs the bus of `n` drivers over every enable pattern, with data that differs per driver,
/// and compares the output with `resolved`.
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
                resolved(&en, &d, dc),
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
    assert_eq!(b.count(OpKind::Undef), 1, "the conflict is one free value");
    check_bus(&l, 2);
    let notes = merge_notes(&l);
    assert_eq!(notes.len(), 1, "{:#?}", l.diags);
    assert_eq!(notes[0].severity(), Severity::Note);
    assert_eq!(
        notes[0].message,
        "bits [3:0] of `y` have 2 tri-state drivers; the enabled drivers give their data, and a bit is a free value when no driver is enabled or two enabled drivers differ in it: the continuous assignment at test.sv:3..13, the continuous assignment at test.sv:20..30"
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
        assert_eq!(b.count(OpKind::Undef), 1);
        let wide = |o: &&craft_word::OpId| l.ir.op_args(**o).len() == 3;
        assert_eq!(
            b.ops(OpKind::Or).iter().filter(wide).count(),
            1,
            "the enable is the or of three"
        );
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
    // Two drivers enabled with different data: x in the standard, a free value here that
    // `refine_undef` refines; the evaluation picks 0 or all ones.
    assert_eq!(go(1, 1, 5, 10, Dc::Zero), 0);
    assert_eq!(go(1, 1, 5, 10, Dc::Ones), 15);
    assert_eq!(go(1, 1, 10, 5, Dc::Zero), 0);
    // A bit in which they agree is known, also beside one in which they differ.
    assert_eq!(go(1, 1, 5, 7, Dc::Zero), 5);
    assert_eq!(go(1, 1, 5, 7, Dc::Ones), 7);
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
            .map(craft_word::ValueId::new)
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

/// The targets of one assignment: ranges `(high, low)` of one net, the first at the top.
type Targets<'a> = &'a [(i64, i64)];

/// `assign {y[r0], y[r1], ..} = e ? <bits of d> : 'z;` for each target list, with `y` and `d` of
/// 4 bits.
fn targets_driven(assigns: &[Targets<'_>]) -> Exchange {
    let mut b = ExBuilder::new();
    let (t1, t4) = (b.bits(1, false, true), b.bits(4, false, true));
    let mut m = b.module("t");
    let (e, d, y) = (m.input("e", t1), m.input("d", t4), m.output("y", t4));
    let select = |m: &mut ModBuilder<'_>, v: u32, (msb, lsb): (i64, i64)| {
        let ty = m.bits(u32::try_from(msb - lsb + 1).unwrap(), false, true);
        let base = m.refv(v);
        m.expr(Expr::Range {
            base,
            msb,
            lsb,
            left: 3,
            right: 0,
            elem: 1,
            ty,
            span: span(),
        })
    };
    for ranges in assigns {
        let width: i64 = ranges.iter().map(|(hi, lo)| hi - lo + 1).sum();
        let ty = m.bits(u32::try_from(width).unwrap(), false, true);
        let items = ranges.iter().map(|r| select(&mut m, d, *r)).collect();
        let data = m.expr(Expr::Concat {
            items,
            ty,
            span: span(),
        });
        let z = m.xconst(ty, "0", "0", &format!("{:x}", (1u32 << width) - 1));
        let c = m.refv(e);
        let rhs = m.cond(c, data, z);
        let items = ranges.iter().map(|r| select(&mut m, y, *r)).collect();
        let lhs = m.expr(Expr::Concat {
            items,
            ty,
            span: span(),
        });
        m.assign(lhs, rhs);
    }
    m.done();
    b.finish(&[0])
}

/// One assignment that drives the same bits twice is one `RTL0202`, whatever the place of the
/// bits in the net and whatever else drives the net: nothing else is reported, and nothing
/// overflows.
#[test]
fn an_assignment_that_drives_its_bits_twice_is_one_rtl0202() {
    let cases: [(&[Targets<'_>], &str); 8] = [
        (&[&[(3, 3), (3, 3)]], "[3:3]"),
        (&[&[(1, 1), (1, 1)]], "[1:1]"),
        (&[&[(3, 2), (3, 2)]], "[3:2]"),
        (&[&[(1, 0), (1, 0)]], "[1:0]"),
        (&[&[(3, 0), (3, 0)]], "[3:0]"),
        (&[&[(3, 2), (3, 2)], &[(1, 0)]], "[3:2]"),
        // Another driver of the same bits, before or after: no merge, and no second error.
        (&[&[(3, 0)], &[(3, 0), (3, 0)]], "[3:0]"),
        (&[&[(2, 1), (2, 1)], &[(2, 1)]], "[2:1]"),
    ];
    for (assigns, bits) in cases {
        let d = errors(&targets_driven(assigns));
        assert_eq!(d.len(), 1, "{assigns:?}: {d:#?}");
        assert_eq!(d[0].code(), RTL0202, "{assigns:?}");
        let start = format!("bits {bits} of `y` have more than one driver:");
        assert!(d[0].message.starts_with(&start), "{}", d[0].message);
    }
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
    let text = |l: &Lowered| craft_word::print(&l.ir, &Design::new());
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
    let text = |l: &Lowered| craft_word::print(&l.ir, &Design::new());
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
fn two_instances_on_one_bus_merge() {
    let l = lowered(&two_instances(true));
    let b = built(&l);
    // The callee exports its enable, the top merges the two instances like two assigns.
    assert_eq!(b.count(OpKind::Inst), 2);
    assert_eq!(b.count(OpKind::Tristate), 1);
    assert_eq!(b.count(OpKind::Mux), 1);
    assert_eq!(b.count(OpKind::Or), 1);
    check_bus(&l, 2);
    let notes = merge_notes(&l);
    assert_eq!(notes.len(), 1, "{:#?}", l.diags);
    assert_eq!(
        notes[0].message,
        "bits [3:0] of `y` have 2 tri-state drivers; the enabled drivers give their data, and a bit is a free value when no driver is enabled or two enabled drivers differ in it: the instance `u0` at test.sv:5..9, the instance `u1` at test.sv:11..15"
    );
    // The top is not instantiated, so its output is the only one it has; the callee has the
    // enable after its declared output.
    let outs = |m| -> Vec<String> {
        l.ir.ops_of(m)
            .into_iter()
            .filter(|o| l.ir.op_kind(*o) == OpKind::Output)
            .map(|o| {
                l.ir.str(craft_word::StrId::new(l.ir.op_attr(o)[0]))
                    .to_owned()
            })
            .collect()
    };
    assert_eq!(outs(l.tops[0]), ["y"]);
    let inst = b.ops(OpKind::Inst)[0];
    let callee = craft_word::WModuleId::new(l.ir.op_attr(inst)[0]);
    assert_eq!(outs(callee), ["y", "y#en"]);
    assert_eq!(l.ir.op_results(inst).len(), 2);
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

/// A top with `n` instances of `callee` on one net `y`, with the inputs `e0 ..` and `d0 ..`.
fn top_of(mut b: ExBuilder, callee: u32, n: usize) -> Exchange {
    let (t1, t4) = (b.bits(1, false, true), b.bits(4, false, true));
    let mut top = b.module("top");
    let ins: Vec<(u32, u32)> = (0..n)
        .map(|i| {
            (
                top.input(&format!("e{i}"), t1),
                top.input(&format!("d{i}"), t4),
            )
        })
        .collect();
    let y = top.output("y", t4);
    for (n, (e, d)) in ins.into_iter().enumerate() {
        let conns: Vec<Option<u32>> = [e, d, y].iter().map(|v| Some(top.refv(*v))).collect();
        top.inst(&format!("u{n}"), callee, &conns);
    }
    let t = top.done();
    b.finish(&[t])
}

fn top_of_two(b: ExBuilder, callee: u32) -> Exchange {
    top_of(b, callee, 2)
}

#[test]
fn three_instances_on_one_bus_merge() {
    let mut b = ExBuilder::new();
    let drv = driver_module(&mut b, "drv", Ok(()), false);
    let l = lowered(&top_of(b, drv, 3));
    let b = built(&l);
    assert_eq!(b.count(OpKind::Inst), 3);
    assert_eq!(b.count(OpKind::Tristate), 1);
    assert_eq!(b.count(OpKind::Mux), 2, "a chain of two muxes");
    let wide = |o: &&craft_word::OpId| l.ir.op_args(**o).len() == 3;
    assert_eq!(b.ops(OpKind::Or).iter().filter(wide).count(), 1);
    check_bus(&l, 3);
    assert_eq!(merge_notes(&l).len(), 1);
}

#[test]
fn two_instances_golden() {
    let mut b = ExBuilder::new();
    let drv = driver_module(&mut b, "drv", Ok(()), false);
    let l = lowered(&top_of(b, drv, 2));
    let path = std::path::Path::new(crate::manifest_dir())
        .join("tests/word/built/tristate_instances.word");
    let want = std::fs::read_to_string(&path).unwrap_or_default();
    assert_eq!(craft_word::print(&l.ir, &Design::new()), want);
}

#[test]
fn instances_two_levels_down_merge() {
    // top: two `outer` on y; outer -> mid -> drv, and every level passes the output up.
    let mut b = ExBuilder::new();
    let drv = driver_module(&mut b, "drv", Ok(()), false);
    let mid = driver_module(&mut b, "mid", Err(drv), false);
    let outer = driver_module(&mut b, "outer", Err(mid), false);
    let l = lowered(&top_of(b, outer, 2));
    let b = built(&l);
    assert_eq!(b.count(OpKind::Tristate), 1);
    check_bus(&l, 2);
    // A middle level that merges two instances of its own exports the or of the enables.
    let mut b = ExBuilder::new();
    let drv = driver_module(&mut b, "drv", Ok(()), false);
    let pair = {
        let (t1, t4) = (b.bits(1, false, true), b.bits(4, false, true));
        let mut m = b.module("pair");
        let ins: Vec<(u32, u32)> = (0..2)
            .map(|i| (m.input(&format!("e{i}"), t1), m.input(&format!("d{i}"), t4)))
            .collect();
        let y = m.output("y", t4);
        for (n, (e, d)) in ins.into_iter().enumerate() {
            let conns: Vec<Option<u32>> = [e, d, y].iter().map(|v| Some(m.refv(*v))).collect();
            m.inst(&format!("i{n}"), drv, &conns);
        }
        m.done()
    };
    // top: pair p (e0,d0,e1,d1) and a drv q (e2,d2) on y.
    let (t1, t4) = (b.bits(1, false, true), b.bits(4, false, true));
    let mut top = b.module("top");
    let ins: Vec<u32> = (0..3)
        .flat_map(|i| {
            [
                top.input(&format!("e{i}"), t1),
                top.input(&format!("d{i}"), t4),
            ]
        })
        .collect();
    let y = top.output("y", t4);
    let c: Vec<Option<u32>> = [ins[0], ins[1], ins[2], ins[3], y]
        .iter()
        .map(|v| Some(top.refv(*v)))
        .collect();
    top.inst("p", pair, &c);
    let c: Vec<Option<u32>> = [ins[4], ins[5], y]
        .iter()
        .map(|v| Some(top.refv(*v)))
        .collect();
    top.inst("q", drv, &c);
    let t = top.done();
    let l = lowered(&b.finish(&[t]));
    assert_eq!(built(&l).count(OpKind::Tristate), 1);
    check_bus(&l, 3);
}

#[test]
fn tristate_halves_are_rtl0246() {
    // The output is a concat of two tri-state halves with two enables: no single enable.
    let message = "bits [3:0] of `y` have more than one tri-state driver: the instance `u0` at test.sv:0..0 and the instance `u1` at test.sv:0..0; the instance `u0` gives no enable because it is not driven by one tri-state driver or one instance output that has an enable";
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
}

#[test]
fn merged_bus_lowers_to_golden() {
    // Three drivers of a wire, the first one the net declaration assignment.
    let l = lowered(&bus(3, VarKind::Wire, How::DeclFirst));
    let path =
        std::path::Path::new(crate::manifest_dir()).join("tests/word/built/tristate_merge3.word");
    let want = std::fs::read_to_string(&path).unwrap_or_default();
    assert_eq!(craft_word::print(&l.ir, &Design::new()), want);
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
fn an_instance_and_an_assign_driving_one_bus_merge() {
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
    let l = lowered(&ex);
    assert_eq!(built(&l).count(OpKind::Tristate), 1);
    let notes = merge_notes(&l);
    assert_eq!(notes.len(), 1, "{:#?}", l.diags);
    // The assignment comes before the instance in the driver order.
    assert!(
        notes[0].message.ends_with(
            "the continuous assignment at test.sv:11..15, the instance `u0` at test.sv:5..9"
        ),
        "{}",
        notes[0].message
    );
    for pat in 0..4u32 {
        let (en0, en1) = (u128::from(pat & 1), u128::from(pat >> 1));
        for dc in [Dc::Zero, Dc::Ones] {
            let got = run(&l, &[("e0", en0), ("d0", 5), ("e1", en1), ("d1", 10)], dc)["y"];
            assert_eq!(
                got,
                resolved(&[en1, en0], &[10, 5], dc),
                "{en0} {en1} {dc:?}"
            );
        }
    }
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
    // The extract of the driver for `w`, and the extract of its data for `y`: the extract of the
    // tri-state value for `y` is gone.
    assert_eq!(bl.count(OpKind::Extract), 2);
    let want = |e0: u128, e1: u128, dc: Dc| {
        let dcv = if dc == Dc::Ones { 15 } else { 0 };
        let y = if e0 == 1 && e1 == 1 {
            // 1010 and 0011 agree in the bits 1 and 2, and the others are free.
            0b0010 | (dcv & 0b1001)
        } else if e0 == 1 {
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

fn outs_of(l: &Lowered, m: craft_word::WModuleId) -> Vec<String> {
    l.ir.ops_of(m)
        .into_iter()
        .filter(|o| l.ir.op_kind(*o) == OpKind::Output)
        .map(|o| {
            l.ir.str(craft_word::StrId::new(l.ir.op_attr(o)[0]))
                .to_owned()
        })
        .collect()
}

/// Two instances of `callee` on the net `y` of `top`, whose inputs per instance are `e<i>`,
/// `d<i>` (4 bits) and `x<i>`. `conns` picks what each port of the callee connects to: 0 for
/// `e`, 1 for `d`, 2 for `x`, 3 for the bus `y`, 4 for a private output `a<i>`, 5 for nothing.
/// `other` is a second top.
fn two_on_bus(mut b: ExBuilder, callee: u32, conns: &[u8], other: Option<u32>) -> Exchange {
    let (t1, t4) = (b.bits(1, false, true), b.bits(4, false, true));
    let mut top = b.module("top");
    let ins: Vec<[u32; 3]> = (0..2)
        .map(|i| {
            [
                top.input(&format!("e{i}"), t1),
                top.input(&format!("d{i}"), t4),
                top.input(&format!("x{i}"), t1),
            ]
        })
        .collect();
    let y = top.output("y", t4);
    let outs: Vec<u32> = (0..2).map(|i| top.output(&format!("a{i}"), t4)).collect();
    for (n, v) in ins.iter().enumerate() {
        let c: Vec<Option<u32>> = conns
            .iter()
            .map(|k| match k {
                0..=2 => Some(top.refv(v[usize::from(*k)])),
                3 => Some(top.refv(y)),
                4 => Some(top.refv(outs[n])),
                _ => None,
            })
            .collect();
        top.inst(&format!("u{n}"), callee, &c);
    }
    let t = top.done();
    match other {
        Some(o) => b.finish(&[t, o]),
        None => b.finish(&[t]),
    }
}

#[test]
fn a_plain_output_before_the_tristate_output_merges() {
    // drv: inputs en, d; outputs a = d (plain), y = en ? d : 'z.
    let mut b = ExBuilder::new();
    let (t1, t4) = (b.bits(1, false, true), b.bits(4, false, true));
    let drv = {
        let mut m = b.module("drv");
        let (en, d) = (m.input("en", t1), m.input("d", t4));
        let (a, y) = (m.output("a", t4), m.output("y", t4));
        let (l, r) = (m.refv(a), m.refv(d));
        m.assign(l, r);
        let p = pattern(&mut m, en, d, false);
        let l = m.refv(y);
        m.assign(l, p);
        m.done()
    };
    let l = lowered(&two_on_bus(b, drv, &[0, 1, 4, 3], None));
    let bl = built(&l);
    assert_eq!(bl.count(OpKind::Tristate), 1);
    let callee = craft_word::WModuleId::new(l.ir.op_attr(bl.ops(OpKind::Inst)[0])[0]);
    assert_eq!(outs_of(&l, callee), ["a", "y", "y#en"]);
    let got = run(&l, &[("e0", 0), ("d0", 5), ("e1", 1), ("d1", 9)], Dc::Zero);
    assert_eq!((got["a0"], got["a1"], got["y"]), (5, 9, 9));
    let got = run(&l, &[("e0", 1), ("d0", 5), ("e1", 1), ("d1", 9)], Dc::Zero);
    // 0101 and 1001 agree in the bits 0 and 1, and the others are free: 0 for `Dc::Zero`.
    assert_eq!(got["y"], 1);
}

#[test]
fn a_top_that_is_also_instantiated_exports_nothing() {
    let mut b = ExBuilder::new();
    let drv = driver_module(&mut b, "drv", Ok(()), false);
    // The tops are `top` and `drv`; `top` instantiates `drv` twice on one bus.
    let d = errors(&two_on_bus(b, drv, &[0, 1, 3], Some(drv)));
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0].code(), RTL0246);
    // Raised in `top` (the instances u0 and u1 are its), not in `drv`.
    assert_eq!(
        d[0].message,
        "bits [3:0] of `y` have more than one tri-state driver: the instance `u0` at test.sv:0..0 and the instance `u1` at test.sv:0..0; the instance `u0` gives no enable because module `drv` is also a top, so it exports no enable"
    );
    assert_eq!(d[0].payload["variable"], "y");
}

#[test]
fn an_input_named_like_the_enable_port_blocks_the_export() {
    // drv has an input `y#en`: a second port of that name would be WRD0105.
    let mut b = ExBuilder::new();
    let (t1, t4) = (b.bits(1, false, true), b.bits(4, false, true));
    let drv = {
        let mut m = b.module("drv");
        let (en, _x, d) = (m.input("en", t1), m.input("y#en", t1), m.input("d", t4));
        let y = m.output("y", t4);
        let p = pattern(&mut m, en, d, false);
        let l = m.refv(y);
        m.assign(l, p);
        m.done()
    };
    let d = errors(&two_on_bus(b, drv, &[0, 2, 1, 3], None));
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0].code(), RTL0246);
    assert_eq!(
        d[0].message,
        "bits [3:0] of `y` have more than one tri-state driver: the instance `u0` at test.sv:0..0 and the instance `u1` at test.sv:0..0; the instance `u0` gives no enable because a port named `y#en` already exists in its module"
    );
}

#[test]
fn a_declared_output_named_like_the_enable_port_is_never_the_enable() {
    // c has a declared output `y#en`, a copy of input x; its `y` exports nothing, and mid,
    // which passes `y` up, must not take `y#en` for an enable.
    let mut b = ExBuilder::new();
    let (t1, t4) = (b.bits(1, false, true), b.bits(4, false, true));
    let c = {
        let mut m = b.module("c");
        let (en, d, x) = (m.input("en", t1), m.input("d", t4), m.input("x", t1));
        let (y, ye) = (m.output("y", t4), m.output("y#en", t1));
        let p = pattern(&mut m, en, d, false);
        let l = m.refv(y);
        m.assign(l, p);
        let (l, r) = (m.refv(ye), m.refv(x));
        m.assign(l, r);
        m.done()
    };
    let mid = {
        let mut m = b.module("mid");
        let (en, d, x) = (m.input("en", t1), m.input("d", t4), m.input("x", t1));
        let y = m.output("y", t4);
        let conns: Vec<Option<u32>> = [en, d, x, y]
            .iter()
            .map(|v| Some(m.refv(*v)))
            .chain([None])
            .collect();
        m.inst("c0", c, &conns);
        m.done()
    };
    let d = errors(&two_on_bus(b, mid, &[0, 1, 2, 3], None));
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0].code(), RTL0246);
    // Raised in `top`, where the two `mid` instances meet; `mid` has one `c0` only.
    assert_eq!(
        d[0].message,
        "bits [3:0] of `y` have more than one tri-state driver: the instance `u0` at test.sv:0..0 and the instance `u1` at test.sv:0..0; the instance `u0` gives no enable because it is not driven by one tri-state driver or one instance output that has an enable"
    );
}

#[test]
fn an_instance_whose_data_input_reads_a_z_net_is_rtl0261() {
    // top: wire [3:0] b;  drv u0 (.en(e0), .d(b), .y(y));  drv u1 (.en(e1), .d(d1), .y(y));
    let mut b = ExBuilder::new();
    let drv = driver_module(&mut b, "drv", Ok(()), false);
    let (t1, t4) = (b.bits(1, false, true), b.bits(4, false, true));
    let mut top = b.module("top");
    let (e0, e1, d1) = (
        top.input("e0", t1),
        top.input("e1", t1),
        top.input("d1", t4),
    );
    let undriven = top.var("b", VarKind::Wire, t4);
    let y = top.output("y", t4);
    for (n, (e, d)) in [(e0, undriven), (e1, d1)].into_iter().enumerate() {
        let c: Vec<Option<u32>> = [e, d, y].iter().map(|v| Some(top.refv(*v))).collect();
        top.inst(&format!("u{n}"), drv, &c);
    }
    let t = top.done();
    let d = errors(&b.finish(&[t]));
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0].code(), RTL0261);
    assert_eq!(
        d[0].message,
        "the data of the instance `u0` at test.sv:0..0, one of the tri-state drivers of `y`, reads its input port `d`, whose connection reads `b`, which can be z"
    );
    assert_eq!(
        d[0].payload,
        serde_json::json!({ "variable": "y", "port": "d", "reads": "b" })
    );
}

#[test]
fn a_callee_whose_data_reads_a_z_net_exports_no_enable() {
    // bad: wire [3:0] inner;  assign y = en ? inner : 'z;   two instances on one bus.
    let mut b = ExBuilder::new();
    let (t1, t4) = (b.bits(1, false, true), b.bits(4, false, true));
    let bad = {
        let mut m = b.module("bad");
        let (en, _d) = (m.input("en", t1), m.input("d", t4));
        let inner = m.var("inner", VarKind::Wire, t4);
        let y = m.output("y", t4);
        let p = pattern(&mut m, en, inner, false);
        let l = m.refv(y);
        m.assign(l, p);
        m.done()
    };
    // The undriven `inner` also gives its warning (RTL0203); the error is the only error.
    let d: Vec<Diagnostic> = errors(&two_on_bus(b, bad, &[0, 1, 3], None))
        .into_iter()
        .filter(|x| x.severity() == Severity::Error)
        .collect();
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0].code(), RTL0246);
    assert_eq!(
        d[0].message,
        "bits [3:0] of `y` have more than one tri-state driver: the instance `u0` at test.sv:0..0 and the instance `u1` at test.sv:0..0; the instance `u0` gives no enable because the data of its tri-state driver reads a net that can be z"
    );
}

#[test]
fn an_unpacked_tristate_port_is_rtl0246() {
    // arr: output tri [3:0] a [0:1];  assign a[0] = e0 ? d : 'z;  assign a[1] = e1 ? d : 'z;
    let mut b = ExBuilder::new();
    let (t1, t4, t8) = (
        b.bits(1, false, true),
        b.bits(4, false, true),
        b.bits(8, false, true),
    );
    let arr_ty = b.array(t4, 0, 1);
    let arr = {
        let mut m = b.module("arr");
        let (e0, e1, d) = (m.input("e0", t1), m.input("e1", t1), m.input("d", t4));
        let a = m.output("a", arr_ty);
        let t32 = m.bits(32, true, false);
        for (k, e) in [e0, e1].into_iter().enumerate() {
            let p = pattern(&mut m, e, d, false);
            let base = m.refv(a);
            let index = m.konst(t32, &k.to_string());
            let target = m.expr(Expr::Index {
                base,
                index,
                left: 0,
                right: 1,
                elem: 4,
                ty: t4,
                span: span(),
            });
            m.assign(target, p);
        }
        m.done()
    };
    let mut top = b.module("top");
    let ins: Vec<[u32; 3]> = (0..2)
        .map(|i| {
            [
                top.input(&format!("p{i}"), t1),
                top.input(&format!("q{i}"), t1),
                top.input(&format!("d{i}"), t4),
            ]
        })
        .collect();
    let y = top.output("y", t8);
    for (n, v) in ins.iter().enumerate() {
        let c: Vec<Option<u32>> = [v[0], v[1], v[2], y]
            .iter()
            .map(|q| Some(top.refv(*q)))
            .collect();
        top.inst(&format!("u{n}"), arr, &c);
    }
    let t = top.done();
    let d = errors(&b.finish(&[t]));
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0].code(), RTL0246);
    assert_eq!(
        d[0].message,
        "bits [7:0] of `y` have more than one tri-state driver: the instance `u0` at test.sv:0..0 and the instance `u1` at test.sv:0..0; the instance `u0` gives no enable because the port has several leaves (an unpacked type), which have no single enable"
    );
}

/// `two` has outputs `y0 = e0 ? d : 'z` and `y1 = e1 ? d : 'z`; a top has two instances, with
/// the buses `p` (on `y0`) and `q` (on `y1`). With `lead`, `two` has a tri-state output `w`
/// first, whose data reads an undriven net, so it exports no enable.
fn two_outputs(lead: bool) -> Exchange {
    let mut b = ExBuilder::new();
    let (t1, t4) = (b.bits(1, false, true), b.bits(4, false, true));
    let two = {
        let mut m = b.module("two");
        let (e0, e1, d) = (m.input("e0", t1), m.input("e1", t1), m.input("d", t4));
        let w = lead.then(|| m.output("w", t4));
        let (y0, y1) = (m.output("y0", t4), m.output("y1", t4));
        if let Some(w) = w {
            let inner = m.var("inner", VarKind::Wire, t4);
            let p = pattern(&mut m, e0, inner, false);
            let l = m.refv(w);
            m.assign(l, p);
        }
        for (e, y) in [(e0, y0), (e1, y1)] {
            let p = pattern(&mut m, e, d, false);
            let l = m.refv(y);
            m.assign(l, p);
        }
        m.done()
    };
    let mut top = b.module("top");
    let ins: Vec<[u32; 3]> = (0..2)
        .map(|i| {
            [
                top.input(&format!("e{i}"), t1),
                top.input(&format!("f{i}"), t1),
                top.input(&format!("d{i}"), t4),
            ]
        })
        .collect();
    let (p, q) = (top.output("p", t4), top.output("q", t4));
    let side: Vec<u32> = (0..2).map(|i| top.output(&format!("w{i}"), t4)).collect();
    for (n, v) in ins.iter().enumerate() {
        let mut ports = vec![v[0], v[1], v[2]];
        if lead {
            ports.push(side[n]);
        }
        ports.extend([p, q]);
        let c: Vec<Option<u32>> = ports.iter().map(|x| Some(top.refv(*x))).collect();
        top.inst(&format!("u{n}"), two, &c);
    }
    let t = top.done();
    b.finish(&[t])
}

#[test]
fn a_callee_with_two_exported_outputs_merges_both() {
    let l = lowered(&two_outputs(false));
    let bl = built(&l);
    assert_eq!(bl.count(OpKind::Tristate), 2);
    let callee = craft_word::WModuleId::new(l.ir.op_attr(bl.ops(OpKind::Inst)[0])[0]);
    assert_eq!(outs_of(&l, callee), ["y0", "y1", "y0#en", "y1#en"]);
    assert_eq!(merge_notes(&l).len(), 2);
    // p follows (e0, e1) and q follows (f0, f1): the enables are not swapped.
    let ins = |e0, e1, f0, f1| {
        [
            ("e0", e0),
            ("e1", e1),
            ("f0", f0),
            ("f1", f1),
            ("d0", 5),
            ("d1", 9),
        ]
    };
    for (e0, e1, f0, f1, p, q) in [
        (1, 0, 0, 1, 5, 9),
        (0, 1, 1, 0, 9, 5),
        (1, 1, 0, 0, 1, 0),
        (0, 0, 1, 1, 0, 1),
    ] {
        let got = run(&l, &ins(e0, e1, f0, f1), Dc::Zero);
        assert_eq!((got["p"], got["q"]), (p, q), "{e0}{e1}{f0}{f1}");
    }
}

#[test]
fn a_tristate_output_without_an_enable_before_an_exported_one() {
    // The enable of `y0` is output 3 of `two` (after w, y0, y1), not exported port 0.
    let l = lowered(&two_outputs(true));
    let bl = built(&l);
    let callee = craft_word::WModuleId::new(l.ir.op_attr(bl.ops(OpKind::Inst)[0])[0]);
    assert_eq!(outs_of(&l, callee), ["w", "y0", "y1", "y0#en", "y1#en"]);
    assert_eq!(merge_notes(&l).len(), 2);
    for (e0, e1, f0, f1, p, q) in [(1, 0, 0, 1, 5, 9), (0, 1, 1, 0, 9, 5), (1, 1, 0, 0, 1, 0)] {
        let got = run(
            &l,
            &[
                ("e0", e0),
                ("e1", e1),
                ("f0", f0),
                ("f1", f1),
                ("d0", 5),
                ("d1", 9),
            ],
            Dc::Zero,
        );
        assert_eq!((got["p"], got["q"]), (p, q), "{e0}{e1}{f0}{f1}");
    }
}

/// `en ? d : 'z` for a `d` of type `ty`, `zmask` the hex z mask of its width.
fn pattern_of(m: &mut ModBuilder<'_>, en: u32, d: u32, ty: u32, zmask: &str) -> u32 {
    let z = m.xconst(ty, "0", "0", zmask);
    let (c, rd) = (m.refv(en), m.refv(d));
    m.cond(c, rd, z)
}

/// `module xcvr(input clk, oe, input [7:0] rx, output [7:0] tx); logic [7:0] q;
/// always_ff @(posedge clk) q <= rx; assign tx = oe ? q : 'z; endmodule`.
fn xcvr(b: &mut ExBuilder) -> u32 {
    let (t1, t8) = (b.bits(1, false, true), b.bits(8, false, true));
    let mut m = b.module("xcvr");
    let (clk, oe, rx) = (m.input("clk", t1), m.input("oe", t1), m.input("rx", t8));
    let tx = m.output("tx", t8);
    let q = m.var("q", VarKind::Variable, t8);
    let (lq, rrx) = (m.refv(q), m.refv(rx));
    let body = m.stmt_assign(lq, rrx, true);
    let rclk = m.refv(clk);
    m.proc_ff(Edge::Pos, rclk, body);
    let p = pattern_of(&mut m, oe, q, t8, "ff");
    let l = m.refv(tx);
    m.assign(l, p);
    m.done()
}

#[test]
fn transceivers_that_read_their_own_bus_merge() {
    // top: wire [7:0] bus; xcvr a(.clk, .oe(ea), .rx(bus), .tx(bus)); xcvr b(.., .oe(eb), ..);
    let mut b = ExBuilder::new();
    let x = xcvr(&mut b);
    let (t1, t8) = (b.bits(1, false, true), b.bits(8, false, true));
    let mut top = b.module("top");
    let (clk, ea, eb) = (
        top.input("clk", t1),
        top.input("ea", t1),
        top.input("eb", t1),
    );
    let bus = top.output("bus", t8);
    for (n, e) in [("a", ea), ("b", eb)] {
        let c: Vec<Option<u32>> = [clk, e, bus, bus]
            .iter()
            .map(|v| Some(top.refv(*v)))
            .collect();
        top.inst(n, x, &c);
    }
    let t = top.done();
    let l = lowered(&b.finish(&[t]));
    let notes = merge_notes(&l);
    assert_eq!(notes.len(), 1, "{:#?}", l.diags);
    assert!(
        notes[0]
            .message
            .starts_with("bits [7:0] of `bus` have 2 tri-state drivers;"),
        "{}",
        notes[0].message
    );
}

#[test]
fn an_open_drain_that_reads_its_own_bus_merges() {
    // od(input drive_low, input sda_i, output sda_o); assign sda_o = drive_low ? 1'b0 : 'z;
    // top: od u0(.drive_low(l0), .sda_i(sda), .sda_o(sda)); od u1(.drive_low(l1), ..);
    let mut b = ExBuilder::new();
    let t1 = b.bits(1, false, true);
    let od = {
        let mut m = b.module("od");
        let (low, _sda_i) = (m.input("drive_low", t1), m.input("sda_i", t1));
        let sda_o = m.output("sda_o", t1);
        let (c, zero, z) = (m.refv(low), m.konst(t1, "0"), m.xconst(t1, "0", "0", "1"));
        let p = m.cond(c, zero, z);
        let l = m.refv(sda_o);
        m.assign(l, p);
        m.done()
    };
    let mut top = b.module("top");
    let (l0, l1) = (top.input("l0", t1), top.input("l1", t1));
    let sda = top.output("sda", t1);
    for (n, low) in [("u0", l0), ("u1", l1)] {
        let c: Vec<Option<u32>> = [low, sda, sda].iter().map(|v| Some(top.refv(*v))).collect();
        top.inst(n, od, &c);
    }
    let t = top.done();
    let l = lowered(&b.finish(&[t]));
    assert_eq!(merge_notes(&l).len(), 1, "{:#?}", l.diags);
    // The bus is one `tristate` whose enable is the `or` of the two exported enables.
    let bl = built(&l);
    assert_eq!(bl.count(OpKind::Tristate), 1);
    let or = bl.ops(OpKind::Or)[0];
    assert_eq!(l.ir.op_args(or).len(), 2);
}

#[test]
fn an_enable_that_reads_a_net_that_can_be_z_merges() {
    // top: wire w = e2 ? x : 'z;  drv u0(.en(w), .d(d0), .y(y));  drv u1(.en(e1), ..);
    // The enable is not data: only the data of an output is checked.
    let mut b = ExBuilder::new();
    let drv = driver_module(&mut b, "drv", Ok(()), false);
    let (t1, t4) = (b.bits(1, false, true), b.bits(4, false, true));
    let mut top = b.module("top");
    let (e1, e2, x) = (top.input("e1", t1), top.input("e2", t1), top.input("x", t1));
    let (d0, d1) = (top.input("d0", t4), top.input("d1", t4));
    let w = top.var("w", VarKind::Wire, t1);
    let p = pattern_of(&mut top, e2, x, t1, "1");
    top.set_init(w, p);
    let y = top.output("y", t4);
    for (n, (e, d)) in [(w, d0), (e1, d1)].into_iter().enumerate() {
        let c: Vec<Option<u32>> = [e, d, y].iter().map(|v| Some(top.refv(*v))).collect();
        top.inst(&format!("u{n}"), drv, &c);
    }
    let t = top.done();
    let l = lowered(&b.finish(&[t]));
    assert_eq!(merge_notes(&l).len(), 1, "{:#?}", l.diags);
}

/// `module dff8(input clk, input [7:0] d, output logic [7:0] q); always_ff @(posedge clk)
/// q <= d;` and a top whose bus feeds `d` and that drives the bus from `q` and from `x`:
/// `assign bus = ea ? q : 'z; assign bus = eb ? x : 'z;`. With `buffer`, `dff8` is
/// `assign q = d` instead, and `q` a net.
fn register_on_bus(buffer: bool) -> Exchange {
    let mut b = ExBuilder::new();
    let (t1, t8) = (b.bits(1, false, true), b.bits(8, false, true));
    let (dff, q_var) = {
        let mut m = b.module("dff8");
        let (clk, d) = (m.input("clk", t1), m.input("d", t8));
        let q = m.output("q", t8);
        let (lq, rd) = (m.refv(q), m.refv(d));
        if buffer {
            m.assign(lq, rd);
        } else {
            let body = m.stmt_assign(lq, rd, true);
            let rclk = m.refv(clk);
            m.proc_ff(Edge::Pos, rclk, body);
        }
        (m.done(), q)
    };
    let mut top = b.module("top");
    let (clk, ea, eb) = (
        top.input("clk", t1),
        top.input("ea", t1),
        top.input("eb", t1),
    );
    let x = top.input("x", t8);
    let bus = top.output("bus", t8);
    let q = top.var("q", VarKind::Wire, t8);
    let c: Vec<Option<u32>> = [clk, bus, q].iter().map(|v| Some(top.refv(*v))).collect();
    top.inst("r", dff, &c);
    for (e, d) in [(ea, q), (eb, x)] {
        let p = pattern_of(&mut top, e, d, t8, "ff");
        let l = top.refv(bus);
        top.assign(l, p);
    }
    let t = top.done();
    let mut ex = b.finish(&[t]);
    if !buffer {
        ex.modules[dff as usize].vars[q_var as usize].kind = VarKind::Variable;
    }
    ex
}

#[test]
fn a_register_fed_from_the_bus_may_drive_it() {
    let l = lowered(&register_on_bus(false));
    assert_eq!(merge_notes(&l).len(), 1, "{:#?}", l.diags);
    // Through a continuous assignment of the callee the z of the bus reaches `q`.
    let d = errors(&register_on_bus(true));
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0].code(), RTL0249);
    assert_eq!(
        d[0].message,
        "the data of the continuous assignment at test.sv:0..0, one of the tri-state drivers of `bus`, reads `q`, which can be z"
    );
}

/// `module mid(input en, [input [3:0] d,] output [3:0] y); drv u(.en(en), .d(<d>), .y(y));`
/// where `<d>` is the undriven `wire [3:0] fl` unless `pass`, then the input `d`.
fn mid_over_drv(b: &mut ExBuilder, pass: bool) -> u32 {
    let drv = driver_module(b, "drv", Ok(()), false);
    let (t1, t4) = (b.bits(1, false, true), b.bits(4, false, true));
    let mut m = b.module("mid");
    let en = m.input("en", t1);
    let d = if pass {
        m.input("d", t4)
    } else {
        m.var("fl", VarKind::Wire, t4)
    };
    let y = m.output("y", t4);
    let c: Vec<Option<u32>> = [en, d, y].iter().map(|v| Some(m.refv(*v))).collect();
    m.inst("u", drv, &c);
    m.done()
}

#[test]
fn a_pass_up_whose_data_reads_a_z_net_exports_no_enable() {
    let mut b = ExBuilder::new();
    let mid = mid_over_drv(&mut b, false);
    let d: Vec<Diagnostic> = errors(&two_on_bus(b, mid, &[0, 3], None))
        .into_iter()
        .filter(|x| x.severity() == Severity::Error)
        .collect();
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0].code(), RTL0246);
    assert_eq!(
        d[0].message,
        "bits [3:0] of `y` have more than one tri-state driver: the instance `u0` at test.sv:0..0 and the instance `u1` at test.sv:0..0; the instance `u0` gives no enable because the data of its tri-state driver reads a net that can be z"
    );
}

#[test]
fn a_pass_up_carries_the_inputs_that_its_data_reads() {
    // mid passes its input `d` to the data of drv: a z net on `d` one level up is RTL0261,
    // and a z net on `en` is no data.
    let build = |z_on_data: bool| {
        let mut b = ExBuilder::new();
        let mid = mid_over_drv(&mut b, true);
        let (t1, t4) = (b.bits(1, false, true), b.bits(4, false, true));
        let mut top = b.module("top");
        let (e0, e1) = (top.input("e0", t1), top.input("e1", t1));
        let (d0, d1) = (top.input("d0", t4), top.input("d1", t4));
        let (zb1, zb4) = (
            top.var("zb1", VarKind::Wire, t1),
            top.var("zb4", VarKind::Wire, t4),
        );
        let y = top.output("y", t4);
        let first = if z_on_data { (e0, zb4) } else { (zb1, d0) };
        for (n, (e, d)) in [first, (e1, d1)].into_iter().enumerate() {
            let c: Vec<Option<u32>> = [e, d, y].iter().map(|v| Some(top.refv(*v))).collect();
            top.inst(&format!("u{n}"), mid, &c);
        }
        let t = top.done();
        b.finish(&[t])
    };
    let d: Vec<Diagnostic> = errors(&build(true))
        .into_iter()
        .filter(|x| x.severity() == Severity::Error)
        .collect();
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0].code(), RTL0261);
    assert_eq!(d[0].severity(), Severity::Error);
    assert_eq!(
        d[0].message,
        "the data of the instance `u0` at test.sv:0..0, one of the tri-state drivers of `y`, reads its input port `d`, whose connection reads `zb4`, which can be z"
    );
    assert_eq!(
        d[0].payload,
        serde_json::json!({ "variable": "y", "port": "d", "reads": "zb4" })
    );
    let l = lowered(&build(false));
    assert_eq!(merge_notes(&l).len(), 1, "{:#?}", l.diags);
}

#[test]
fn a_top_that_is_also_instantiated_tells_its_parents_what_its_outputs_read() {
    // m: output [3:0] y; wire [3:0] w; assign y = w;  (w undriven)
    // top: m u(.y(n)); assign bus = e1 ? n : 'z; assign bus = e2 ? d : 'z;
    // `m` gives no enable when it is a top, but its outputs still read what they read.
    let build = |m_is_top: bool| {
        let mut b = ExBuilder::new();
        let t4 = b.bits(4, false, true);
        let m = {
            let mut m = b.module("m");
            let y = m.output("y", t4);
            let w = m.var("w", VarKind::Wire, t4);
            let (l, r) = (m.refv(y), m.refv(w));
            m.assign(l, r);
            m.done()
        };
        let t1 = b.bits(1, false, true);
        let mut top = b.module("top");
        let (e1, e2, d) = (top.input("e1", t1), top.input("e2", t1), top.input("d", t4));
        let bus = top.output("bus", t4);
        let n = top.var("n", VarKind::Wire, t4);
        let c = top.refv(n);
        top.inst("u", m, &[Some(c)]);
        for (e, x) in [(e1, n), (e2, d)] {
            let p = pattern_of(&mut top, e, x, t4, "f");
            let l = top.refv(bus);
            top.assign(l, p);
        }
        let t = top.done();
        if m_is_top {
            b.finish(&[t, m])
        } else {
            b.finish(&[t])
        }
    };
    for m_is_top in [false, true] {
        let d: Vec<Diagnostic> = errors(&build(m_is_top))
            .into_iter()
            .filter(|x| x.severity() == Severity::Error)
            .collect();
        assert_eq!(d.len(), 1, "m_is_top={m_is_top}: {d:#?}");
        assert_eq!(d[0].code(), RTL0249);
        assert_eq!(
            d[0].message,
            "the data of the continuous assignment at test.sv:0..0, one of the tri-state drivers of `bus`, reads `n`, which can be z"
        );
        assert_eq!(
            d[0].payload,
            serde_json::json!({ "variable": "bus", "reads": "n" })
        );
    }
}
