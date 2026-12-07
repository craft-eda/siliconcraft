//! Continuous drivers of one variable that write the same range with the same constant:
//! merged with `RTL0265`; every other duplicate is `RTL0202`.

use super::*;
use crate::codes::RTL0265;
use crate::lower::driver::counters::WORK;

/// The ops of a kind that are alive in the first top module.
fn live(l: &Lowered, kind: OpKind) -> usize {
    l.ir.ops_of(l.tops[0])
        .into_iter()
        .filter(|o| l.ir.op_kind(*o) == kind)
        .count()
}

fn loc(s: u32, e: u32) -> Location {
    Location::Span {
        file: "test.sv".into(),
        start: s,
        end: e,
    }
}

/// A module `t` with a four-state output `y` of kind `kind` and `w` bits, and `assign
/// y[hi:lo] = value` for each entry of `parts` `(hi, lo, hex value, x mask)`; assignment `k` is
/// at `10 * (k + 1)`, 5 long.
fn ties_of(kind: VarKind, w: u32, parts: &[(u32, u32, &str, &str)]) -> Exchange {
    let mut b = ExBuilder::new();
    let ty = b.bits(w, false, true);
    let mut m = b.module("t");
    let y = m.output("y", ty);
    for (hi, lo, value, x) in parts {
        let lhs = if *hi == w - 1 && *lo == 0 {
            m.refv(y)
        } else {
            part(&mut m, y, w, *hi, *lo)
        };
        let t = m.bits(hi - lo + 1, false, true);
        let rhs = m.xconst(t, value, x, "0");
        m.assign(lhs, rhs);
    }
    m.done();
    let mut ex = b.finish(&[0]);
    ex.modules[0].vars[y as usize].kind = kind;
    for k in 0..parts.len() {
        let s = 10 * (u32::try_from(k).unwrap() + 1);
        set_assign_span(&mut ex, 0, k, at(s, s + 5));
    }
    ex
}

/// `ties_of` for a variable.
fn ties(w: u32, parts: &[(u32, u32, &str, &str)]) -> Exchange {
    ties_of(VarKind::Variable, w, parts)
}

#[test]
fn identical_constant_drivers_merge_with_a_warning() {
    let l = lowered(&ties(4, &[(3, 0, "5", "0"), (3, 0, "5", "0")]));
    let w = of(&l.diags, &RTL0265);
    assert_eq!(w.len(), 1, "{:#?}", l.diags);
    assert_eq!(w[0].severity(), Severity::Warning);
    assert_eq!(
        w[0].message,
        "bits [3:0] of `y` are driven by 2 continuous drivers of the same constant, merged into \
         one driver; IEEE 1800-2023 6.5 forbids multiple continuous assignments to a variable: \
         the continuous assignment at test.sv:10..15, the continuous assignment at test.sv:20..25"
    );
    assert_eq!(w[0].locations, vec![loc(10, 15), loc(20, 25)]);
    assert_eq!(of(&l.diags, &RTL0202).len(), 0);
    assert_eq!(run(&l, &[])["y"], 5);
    // One driver: the constant of the second assignment is gone.
    assert_eq!(live(&l, OpKind::Const), 1);
    assert_clean(&l);
}

#[test]
fn three_identical_drivers_merge_into_one_warning() {
    let l = lowered(&ties(
        4,
        &[(3, 0, "5", "0"), (3, 0, "5", "0"), (3, 0, "5", "0")],
    ));
    let w = of(&l.diags, &RTL0265);
    assert_eq!(w.len(), 1, "{:#?}", l.diags);
    assert!(
        w[0].message
            .starts_with("bits [3:0] of `y` are driven by 3 continuous drivers"),
        "{}",
        w[0].message
    );
    assert_eq!(w[0].locations, vec![loc(10, 15), loc(20, 25), loc(30, 35)]);
    assert_eq!(run(&l, &[])["y"], 5);
    assert_eq!(live(&l, OpKind::Const), 1);
}

#[test]
fn three_drivers_with_one_different_are_rtl0202() {
    let d = errors(&ties(
        4,
        &[(3, 0, "5", "0"), (3, 0, "5", "0"), (3, 0, "6", "0")],
    ));
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0].code(), RTL0202);
    assert_eq!(d[0].locations, vec![loc(10, 15), loc(30, 35)]);
}

#[test]
fn a_different_constant_stays_rtl0202() {
    let d = errors(&ties(4, &[(3, 0, "5", "0"), (3, 0, "6", "0")]));
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0].code(), RTL0202);
    assert!(
        d[0].message
            .starts_with("bits [3:0] of `y` have more than one driver")
    );
}

/// A variable `y` of 4 bits with the given right sides, each assigned to the whole of it.
fn variable_with(f: impl FnOnce(&mut ModBuilder<'_>, u32, u32) -> Vec<u32>) -> Exchange {
    let mut b = ExBuilder::new();
    let t4 = b.bits(4, false, false);
    let mut m = b.module("t");
    let a = m.input("a", t4);
    let y = m.output("y", t4);
    for rhs in f(&mut m, a, t4) {
        let lhs = m.refv(y);
        m.assign(lhs, rhs);
    }
    m.done();
    let mut ex = b.finish(&[0]);
    ex.modules[0].vars[y as usize].kind = VarKind::Variable;
    ex
}

#[test]
fn a_constant_and_a_non_constant_driver_stay_rtl0202() {
    let d = errors(&variable_with(|m, a, t4| vec![m.konst(t4, "5"), m.refv(a)]));
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0].code(), RTL0202);

    // The same constant twice and a third driver that is not one.
    let d = errors(&variable_with(|m, a, t4| {
        vec![m.konst(t4, "5"), m.konst(t4, "5"), m.refv(a)]
    }));
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0].code(), RTL0202);
}

#[test]
fn a_procedural_and_a_continuous_constant_stay_rtl0202() {
    let mut b = ExBuilder::new();
    let t4 = b.bits(4, false, false);
    let mut m = b.module("t");
    let y = m.output("y", t4);
    let (l0, r0) = (m.refv(y), m.konst(t4, "5"));
    m.assign(l0, r0);
    let (l1, r1) = (m.refv(y), m.konst(t4, "5"));
    let s = m.stmt_assign(l1, r1, false);
    m.proc_comb(s);
    m.done();
    let mut ex = b.finish(&[0]);
    ex.modules[0].vars[y as usize].kind = VarKind::Variable;
    let d = errors(&ex);
    assert!(d.iter().any(|d| d.code() == RTL0202), "{d:#?}");
    assert!(d.iter().all(|d| d.code() != RTL0265));
}

/// A module with `n` assignments `assign y = '{default: 1'b0}` of a 2-bit variable, all at one
/// place, the shape of a generate loop.
fn loop_of_tie_offs(n: usize) -> Exchange {
    let mut b = ExBuilder::new();
    let t1 = b.bits(1, false, false);
    let t2 = b.bits(2, false, false);
    let mut m = b.module("t");
    let y = m.output("y", t2);
    for _ in 0..n {
        let (z0, z1) = (m.konst(t1, "0"), m.konst(t1, "0"));
        let rhs = m.expr(Expr::Concat {
            items: vec![z0, z1],
            ty: t2,
            span: span(),
        });
        let lhs = m.refv(y);
        m.assign(lhs, rhs);
    }
    m.done();
    let mut ex = b.finish(&[0]);
    ex.modules[0].vars[y as usize].kind = VarKind::Variable;
    for k in 0..n {
        set_assign_span(&mut ex, 0, k, at(7, 9));
    }
    ex
}

#[test]
fn a_generate_loop_of_one_tie_off_merges_into_one_driver() {
    let l = lowered(&loop_of_tie_offs(4));
    let w = of(&l.diags, &RTL0265);
    assert_eq!(w.len(), 1, "{:#?}", l.diags);
    assert!(
        w[0].message
            .starts_with("bits [1:0] of `y` are driven by 4 continuous drivers"),
        "{}",
        w[0].message
    );
    assert_eq!(w[0].locations.len(), 4);
    assert_eq!(w[0].payload["drivers"], 4);
    assert_eq!(run(&l, &[])["y"], 0);
    // One driver: the two bit constants of one concatenation, not eight.
    assert_eq!(live(&l, OpKind::Const), 2);
}

#[test]
fn the_work_of_the_merge_grows_linearly_with_the_drivers() {
    let work = |n: usize| {
        let ex = loop_of_tie_offs(n);
        WORK.with(|w| w.set((0, 0)));
        let l = lowered(&ex);
        assert_eq!(of(&l.diags, &RTL0265).len(), 1);
        WORK.with(std::cell::Cell::get)
    };
    let (small, large) = (work(500), work(2000));
    // One constant is evaluated per driver, and each pair records two members.
    assert_eq!(small.0, 500);
    assert_eq!(large.0, 2000);
    assert!(large.1 <= 2 * 2000, "{large:?}");
    assert!(large.1 <= 5 * small.1, "{small:?} {large:?}");
}

#[test]
fn any_partial_overlap_stays_rtl0202_even_when_the_shared_bits_agree() {
    // y[3:0] = 4'h6 (0110) and y[5:2] = 4'h9 (1001): bits 3:2 are 01 in both.
    let d = errors(&ties(6, &[(3, 0, "6", "0"), (5, 2, "9", "0")]));
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0].code(), RTL0202);
    assert!(
        d[0].message
            .starts_with("bits [3:2] of `y` have more than one driver"),
        "{}",
        d[0].message
    );
    // A range inside another one, with the same bits.
    let d = errors(&ties(4, &[(3, 0, "0", "0"), (1, 0, "0", "0")]));
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0].code(), RTL0202);
    // Disjoint ranges are no duplicates and no conflict.
    let l = lowered(&ties(8, &[(3, 0, "6", "0"), (7, 4, "6", "0")]));
    assert!(of(&l.diags, &RTL0265).is_empty(), "{:#?}", l.diags);
    assert_eq!(run(&l, &[])["y"], 0x66);
}

#[test]
fn x_constants_stay_rtl0202() {
    // Both drive x on every bit.
    let d = errors(&ties(4, &[(3, 0, "0", "f"), (3, 0, "0", "f")]));
    assert!(d.iter().any(|d| d.code() == RTL0202), "{d:#?}");
    assert!(d.iter().all(|d| d.code() != RTL0265));
    // One x bit that both have, and every other bit equal.
    let d = errors(&ties(4, &[(3, 0, "5", "2"), (3, 0, "5", "2")]));
    assert!(d.iter().any(|d| d.code() == RTL0202), "{d:#?}");
}

#[test]
fn z_constants_stay_rtl0202() {
    let mut b = ExBuilder::new();
    let t4 = b.bits(4, false, true);
    let mut m = b.module("t");
    let y = m.output("y", t4);
    for _ in 0..2 {
        let (l, r) = (m.refv(y), m.xconst(t4, "0", "0", "f"));
        m.assign(l, r);
    }
    m.done();
    let mut ex = b.finish(&[0]);
    ex.modules[0].vars[y as usize].kind = VarKind::Variable;
    let d = errors(&ex);
    assert!(d.iter().any(|d| d.code() == RTL0202), "{d:#?}");
}

#[test]
fn conversions_are_compared_on_their_final_bits() {
    let conv = |m: &mut ModBuilder<'_>, a: u32, ty: u32| {
        m.expr(Expr::Conv {
            kind: ConvKind::Resize,
            a,
            ty,
            span: span(),
        })
    };
    // A signed 2-bit 2'b10 extended to 4 bits is 4'b1110: the same as 4'he.
    let l = lowered(&{
        let mut b = ExBuilder::new();
        let (s2, t4) = (b.bits(2, true, false), b.bits(4, false, false));
        let mut m = b.module("t");
        let y = m.output("y", t4);
        let c = m.konst(s2, "2");
        let e = conv(&mut m, c, t4);
        let (l0, r1) = (m.refv(y), m.konst(t4, "e"));
        m.assign(l0, e);
        let l1 = m.refv(y);
        m.assign(l1, r1);
        m.done();
        let mut ex = b.finish(&[0]);
        ex.modules[0].vars[y as usize].kind = VarKind::Variable;
        ex
    });
    assert_eq!(of(&l.diags, &RTL0265).len(), 1, "{:#?}", l.diags);
    assert_eq!(run(&l, &[])["y"], 0xe);
    // The same constant, unsigned, extends with zeros: 4'b0010 is not 4'he.
    let d = errors(&{
        let mut b = ExBuilder::new();
        let (u2, t4) = (b.bits(2, false, false), b.bits(4, false, false));
        let mut m = b.module("t");
        let y = m.output("y", t4);
        let c = m.konst(u2, "2");
        let e = conv(&mut m, c, t4);
        let (l0, r1) = (m.refv(y), m.konst(t4, "e"));
        m.assign(l0, e);
        let l1 = m.refv(y);
        m.assign(l1, r1);
        m.done();
        let mut ex = b.finish(&[0]);
        ex.modules[0].vars[y as usize].kind = VarKind::Variable;
        ex
    });
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0].code(), RTL0202);
    // A truncation: 8'hf5 cut to 4 bits is 4'h5.
    let l = lowered(&{
        let mut b = ExBuilder::new();
        let (t8, t4) = (b.bits(8, false, false), b.bits(4, false, false));
        let mut m = b.module("t");
        let y = m.output("y", t4);
        let c = m.konst(t8, "f5");
        let e = conv(&mut m, c, t4);
        let (l0, r1) = (m.refv(y), m.konst(t4, "5"));
        m.assign(l0, e);
        let l1 = m.refv(y);
        m.assign(l1, r1);
        m.done();
        let mut ex = b.finish(&[0]);
        ex.modules[0].vars[y as usize].kind = VarKind::Variable;
        ex
    });
    assert_eq!(of(&l.diags, &RTL0265).len(), 1, "{:#?}", l.diags);
    assert_eq!(run(&l, &[])["y"], 5);
}

#[test]
fn two_equal_constants_on_a_uwire_are_an_error() {
    // A uwire allows one driver (IEEE 1800-2023 6.6.2).
    let d = errors(&ties_of(
        VarKind::Uwire,
        4,
        &[(3, 0, "5", "0"), (3, 0, "5", "0")],
    ));
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0].code(), RTL0202);
}

#[test]
fn two_equal_constants_on_a_wire_or_tri_merge_with_a_note() {
    use crate::codes::RTL0277;
    for kind in [VarKind::Wire, VarKind::Tri] {
        let l = lowered(&ties_of(kind, 4, &[(3, 0, "5", "0"), (3, 0, "5", "0")]));
        let n = of(&l.diags, &RTL0277);
        assert_eq!(n.len(), 1, "{:#?}", l.diags);
        assert_eq!(n[0].severity(), Severity::Note);
        assert!(of(&l.diags, &RTL0265).is_empty(), "{:#?}", l.diags);
        assert!(of(&l.diags, &RTL0202).is_empty(), "{:#?}", l.diags);
        assert_eq!(run(&l, &[])["y"], 5);
        assert_eq!(live(&l, OpKind::Const), 1);
        assert_clean(&l);

        // Differing constants on a wire or tri still conflict with RTL0202.
        let d = errors(&ties_of(kind, 4, &[(3, 0, "5", "0"), (3, 0, "6", "0")]));
        assert_eq!(d.len(), 1, "{d:#?}");
        assert_eq!(d[0].code(), RTL0202);
    }
}

#[test]
fn a_net_declaration_assignment_and_an_assign_are_not_merged() {
    let mut b = ExBuilder::new();
    let t4 = b.bits(4, false, false);
    let mut m = b.module("t");
    let y = m.output("y", t4);
    let init = m.konst(t4, "5");
    m.set_init(y, init);
    let (l, r) = (m.refv(y), m.konst(t4, "5"));
    m.assign(l, r);
    m.done();
    let d = errors(&b.finish(&[0]));
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0].code(), RTL0202);
    assert!(d.iter().all(|d| d.code() != RTL0265));
}
