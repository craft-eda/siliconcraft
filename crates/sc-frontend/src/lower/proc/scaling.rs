//! The cost of the state propagation of a procedure against its size.
//!
//! Two shapes, each at N, 2N and 4N: `vars` writes N different variables, each followed by an
//! `if` on its own condition, and `bits` writes the N bits of one wide vector under N `if`s.
//! The state grows with the statements, so a cost per `if` that follows the size of the state
//! makes the run quadratic. `cargo nextest run -p sc-frontend --run-ignored all -- scaling
//! --no-capture` prints the times.

use std::time::{Duration, Instant};

use super::super::{LowerOptions, lower, lower_counted};
use crate::exchange::build::{ExBuilder, ModBuilder, span};
use crate::exchange::model::{Exchange, Expr};

const OPTS: LowerOptions = LowerOptions {
    array_warn_bits: u64::MAX,
    unroll_limit: 1 << 20,
    array_marks: false,
    array_min_rows: 16,
};

fn konst(m: &mut ModBuilder<'_>, w: u32, hex: &str) -> u32 {
    let t = m.bits(w, false, false);
    m.konst(t, hex)
}

/// `v[i]` of a variable of `w` bits, as a left or right side.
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

/// N variables `y_i`: `y_i = 0; if (c[i]) y_i = 1;`.
pub(super) fn vars(n: u32) -> Exchange {
    let mut b = ExBuilder::new();
    let (tn, t1) = (b.bits(n, false, false), b.bits(1, false, false));
    let mut m = b.module("t");
    let c = m.input("c", tn);
    let ys: Vec<u32> = (0..n).map(|i| m.output(&format!("y{i}"), t1)).collect();
    let mut items = Vec::new();
    for (i, y) in (0..n).zip(ys) {
        let (l0, k0) = (m.refv(y), konst(&mut m, 1, "0"));
        items.push(m.stmt_assign(l0, k0, false));
        let cond = bit(&mut m, c, n, i);
        let (l1, k1) = (m.refv(y), konst(&mut m, 1, "1"));
        let then_ = m.stmt_assign(l1, k1, false);
        items.push(m.stmt_if(cond, then_, None));
    }
    let body = m.stmt_block(&items);
    m.proc_comb(body);
    m.done();
    b.finish(&[0])
}

/// One vector `w` of N bits: `w = 0; if (c[i]) w[i] = 1;` for each bit.
pub(super) fn bits(n: u32) -> Exchange {
    let mut b = ExBuilder::new();
    let tn = b.bits(n, false, false);
    let mut m = b.module("t");
    let c = m.input("c", tn);
    let w = m.output("w", tn);
    let (l0, k0) = (m.refv(w), konst(&mut m, n, "0"));
    let mut items = vec![m.stmt_assign(l0, k0, false)];
    for i in 0..n {
        let cond = bit(&mut m, c, n, i);
        let lhs = bit(&mut m, w, n, i);
        let k1 = konst(&mut m, 1, "1");
        let then_ = m.stmt_assign(lhs, k1, false);
        items.push(m.stmt_if(cond, then_, None));
    }
    let body = m.stmt_block(&items);
    m.proc_comb(body);
    m.done();
    b.finish(&[0])
}

/// The best of three runs.
#[allow(clippy::disallowed_methods, reason = "a timing report, not a result")]
fn time(ex: &Exchange) -> Duration {
    (0..3)
        .map(|_| {
            let t = Instant::now();
            lower(ex, &OPTS, None).unwrap_or_else(|d| panic!("{d:#?}"));
            t.elapsed()
        })
        .min()
        .unwrap_or_default()
}

/// The times at N, 2N and 4N, and the factor from N to 4N (4 is linear, 16 is quadratic).
fn series(name: &str, make: fn(u32) -> Exchange, n: u32) -> f64 {
    let t: Vec<Duration> = [n, 2 * n, 4 * n].iter().map(|k| time(&make(*k))).collect();
    let f = t[2].as_secs_f64() / t[0].as_secs_f64();
    println!(
        "scaling {name}: N={n} {:?}, 2N {:?}, 4N {:?}, 4N/N = {f:.1}",
        t[0], t[1], t[2]
    );
    f
}

#[test]
#[ignore = "timing; run on its own"]
fn scaling_vars_report() {
    series("vars", vars, 2000);
}

#[test]
#[ignore = "timing; run on its own"]
fn scaling_bits_report() {
    series("bits", bits, 2000);
}

/// The lowering and the verification of one module of `n` writes find every value and op of the
/// module by its rank in a table over their IDs, never by a search or a hash: a lookup that is
/// answered by search costs a step per level of the module, and one that is hashed costs a
/// random access. The count is a work unit, so the test is deterministic.
#[test]
fn passes_find_values_in_a_table() {
    for n in [64, 1024] {
        let ex = vars(n);
        let probes = sc_word::Probes::counting();
        let l = lower_counted(&ex, &OPTS, None, &[], &|| Ok(()), probes.clone())
            .unwrap_or_else(|d| panic!("{d:#?}"));
        let r = sc_word::verify(
            &l.ir,
            &sc_db::Design::new().dp_regions,
            &sc_word::VerifyOptions::structural(0),
        );
        assert!(r.diags.is_empty(), "{:?}", r.diags);
        let sparse = probes.sparse.get();
        assert_eq!(sparse, 0, "{sparse} lookups by search or hash at n = {n}");
        // The counter of the IR is the one of the test: a lookup by search counts into it.
        let control = sc_word::ValueRank::counted(vec![0, 5_000_000], &l.ir.probes().sparse);
        assert_eq!(control.rank(3), None);
        assert_eq!(probes.sparse.get(), 1);
    }
}
