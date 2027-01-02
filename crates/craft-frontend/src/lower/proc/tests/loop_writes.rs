//! The plan of the drivers takes the bits that each iteration of a `for` loop with constant
//! bounds writes, so loops that write disjoint bits of one variable do not conflict.

use super::*;

/// `y[index]` for the 12-bit output `y`.
fn y_at(m: &mut ModBuilder<'_>, y: u32, index: u32) -> u32 {
    let base = m.refv(y);
    let ty = m.bits(1, false, false);
    m.expr(Expr::Index {
        base,
        index,
        left: 11,
        right: 0,
        elem: 1,
        ty,
        span: span(),
    })
}

/// `3 * i + k` on 32 bits.
fn at(m: &mut ModBuilder<'_>, i: u32, k: &str) -> u32 {
    let (ri, three, kk) = (m.refv(i), kw(m, 32, "3"), kw(m, 32, k));
    let times = m.binary(BinOp::Mul, ri, three);
    m.binary(BinOp::Add, times, kk)
}

/// One module with the 4-bit input `a` and the 12-bit output `y`, and for each entry of `ks`
/// an `always_comb` with `for (i = 0; i < 4; i++) y[3 * i + k] = a[i]`.
fn procs(ks: &[&str]) -> Exchange {
    let mut b = ExBuilder::new();
    let (t4, t12) = (b.bits(4, false, false), b.bits(12, false, false));
    let mut m = b.module("t");
    let a = m.input("a", t4);
    let y = m.output("y", t12);
    for k in ks {
        let i = local_var(&mut m, "i", 32);
        let index = at(&mut m, i, k);
        let lhs = y_at(&mut m, y, index);
        let ri = m.refv(i);
        let rhs = {
            let base = m.refv(a);
            let ty = m.bits(1, false, false);
            m.expr(Expr::Index {
                base,
                index: ri,
                left: 3,
                right: 0,
                elem: 1,
                ty,
                span: span(),
            })
        };
        let body = m.stmt_assign(lhs, rhs, false);
        let lp = for_loop(&mut m, i, 32, "4", body);
        m.proc_comb(lp);
    }
    m.done();
    b.finish(&[0])
}

#[test]
fn loops_that_write_disjoint_bits_of_one_variable_do_not_conflict() {
    let l = lowered(&procs(&["0", "1", "2"]));
    assert_eq!(l.diags, Vec::new());
    assert_clean(&l);
    // Bit 3i+k of y is bit i of a.
    for a in 0..16u128 {
        let want: u128 = (0..4)
            .map(|i| if a >> i & 1 == 1 { 7u128 << (3 * i) } else { 0 })
            .sum();
        assert_eq!(run(&l, &[("a", a)])["y"], want, "a={a:#x}");
    }
}

#[test]
fn loops_that_write_the_same_bits_are_rtl0202() {
    // Bit 0 of every 3 bits is written by two procedures: one conflict for each iteration.
    let e = errors(&procs(&["0", "1", "0"]));
    let got: Vec<(&str, &str)> = e
        .iter()
        .map(|d| (d.code().as_str(), d.message.as_str()))
        .collect();
    let both = "have more than one driver: the `always_comb` procedure at test.sv:0..0 and the `always_comb` procedure at test.sv:0..0";
    let want: Vec<String> = [0, 3, 6, 9]
        .iter()
        .map(|b| format!("bits [{b}:{b}] of `y` {both}"))
        .collect();
    assert_eq!(got.len(), 4, "{e:#?}");
    for ((code, msg), w) in got.iter().zip(&want) {
        assert_eq!((*code, *msg), ("RTL0202", w.as_str()));
    }
}

/// `for (i = 0; i < 2; i++) for (j = 0; j < 2; j++) y[base + 2 * i + j] = a[0]`, in one
/// procedure for each base.
fn nested(bases: &[&str]) -> Exchange {
    let mut b = ExBuilder::new();
    let (t4, t12) = (b.bits(4, false, false), b.bits(12, false, false));
    let mut m = b.module("t");
    let a = m.input("a", t4);
    let y = m.output("y", t12);
    for base in bases {
        let (i, j) = (local_var(&mut m, "i", 32), local_var(&mut m, "j", 32));
        let (ri, two, rj, kb) = (
            m.refv(i),
            kw(&mut m, 32, "2"),
            m.refv(j),
            kw(&mut m, 32, base),
        );
        let times = m.binary(BinOp::Mul, ri, two);
        let sum = m.binary(BinOp::Add, times, rj);
        let index = m.binary(BinOp::Add, sum, kb);
        let lhs = y_at(&mut m, y, index);
        let rhs = bit(&mut m, a, 4, 0);
        let body = m.stmt_assign(lhs, rhs, false);
        let inner = for_loop(&mut m, j, 32, "2", body);
        let outer = for_loop(&mut m, i, 32, "2", inner);
        m.proc_comb(outer);
    }
    m.done();
    b.finish(&[0])
}

#[test]
fn nested_loops_write_exact_bits_too() {
    let l = lowered(&nested(&["0", "4", "8"]));
    assert_eq!(l.diags, Vec::new());
    assert_clean(&l);
    assert_eq!(run(&l, &[("a", 1)])["y"], 0xfff);
    // Overlapping ranges (4 bits from 0 and from 2) are still a conflict.
    let d = one_error(&nested(&["0", "2"]));
    assert_eq!(d.code(), RTL0202);
    assert!(d.message.starts_with("bits [3:2] of `y`"), "{}", d.message);
}
