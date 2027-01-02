//! Systems of more than 100 registers, with each option on and off. No oracle reads them: the
//! verdicts of the runs are compared with each other, and the engine checks every trace and
//! invariant it gives. The counts are printed (`--no-capture`).

use fc_ic3::{Config, Limits};
use fc_ts::{Init, Lit, Outcome, Ts, TsBuilder};

use crate::common::run;

/// A chain of `n` registers from a register that stays 0, and a counter of 5 bits with an
/// enable input (to 9 when it holds, to 20 when it fails), all in the cone of the property.
fn chain_counter(n: u32, fails: bool) -> Ts {
    let mut b = TsBuilder::new(1, n + 5);
    let en = b.input(0);
    let chain: Vec<Lit> = (0..n).map(|i| b.reg(i)).collect();
    let bits: Vec<Lit> = (n..n + 5).map(|i| b.reg(i)).collect();
    b.set_next(0, chain[0]);
    for i in 1..n {
        b.set_next(i, chain[i as usize - 1]);
    }
    let equals = |b: &mut TsBuilder, k: u32| {
        bits.iter()
            .enumerate()
            .fold(Lit::TRUE, |a, (i, &x)| b.and(a, x.not_if(k >> i & 1 == 0)))
    };
    let limit = if fails { 24 } else { 9 };
    let top = equals(&mut b, limit);
    let mut carry = b.and(en, !top);
    for (i, &x) in bits.iter().enumerate() {
        let next = b.xor(x, carry);
        b.set_next(n + i as u32, next);
        carry = b.and(x, carry);
    }
    let mut bad = equals(&mut b, if fails { 20 } else { 12 });
    for &r in &chain {
        bad = b.or(bad, r);
    }
    b.safety(bad);
    b.build().unwrap()
}

/// A ring of `n` registers with one token that moves when the input is 1; bad when two
/// neighbours have it.
fn ring(n: u32) -> Ts {
    let mut b = TsBuilder::new(1, n);
    let en = b.input(0);
    let r: Vec<Lit> = (0..n).map(|i| b.reg(i)).collect();
    for i in 0..n {
        let prev = r[((i + n - 1) % n) as usize];
        let next = b.mux(en, prev, r[i as usize]);
        b.set_next(i, next);
        b.set_init(i, if i == 0 { Init::One } else { Init::Zero });
    }
    let bad = b.and(r[5], r[6]);
    b.safety(bad);
    b.build().unwrap()
}

/// `pairs` pairs of 8-bit accumulators that add the same input word; the bad literal is that a
/// pair differs. With `bug`, one bit of the first pair takes another value for one input.
fn accumulators(pairs: u32, bug: bool) -> Ts {
    let mut b = TsBuilder::new(8, pairs * 16);
    let input: Vec<Lit> = (0..8).map(|i| b.input(i)).collect();
    let mut bad = Lit::FALSE;
    for p in 0..pairs {
        let a: Vec<Lit> = (0..8).map(|i| b.reg(p * 16 + i)).collect();
        let c: Vec<Lit> = (0..8).map(|i| b.reg(p * 16 + 8 + i)).collect();
        for (off, word) in [(0, &a), (8, &c)] {
            let mut carry = Lit::FALSE;
            for i in 0..8 {
                let x = b.xor(word[i], input[i]);
                let mut sum = b.xor(x, carry);
                if bug && p == 0 && off == 8 && i == 0 {
                    let hit = b.and(input[1], input[2]);
                    let hit = b.and(hit, input[3]);
                    let hit = b.and(hit, word[0]);
                    sum = b.xor(sum, hit);
                }
                let g = b.and(word[i], input[i]);
                let t = b.and(x, carry);
                carry = b.or(g, t);
                b.set_next(p * 16 + off + i as u32, sum);
            }
        }
        for i in 0..8 {
            let d = b.xor(a[i], c[i]);
            bad = b.or(bad, d);
        }
    }
    b.safety(bad);
    b.build().unwrap()
}

fn options() -> Vec<(&'static str, Config)> {
    let base = Config {
        self_check: false,
        limits: Limits {
            max_queries: Some(600_000),
            max_frames: Some(250),
            ..Limits::default()
        },
        ..Config::default()
    };
    vec![
        ("default", base.clone()),
        (
            "inn",
            Config {
                inn: true,
                ..base.clone()
            },
        ),
        (
            "pred_prop",
            Config {
                pred_prop: true,
                ..base.clone()
            },
        ),
        (
            "abs_trans",
            Config {
                abs_trans: true,
                ..base.clone()
            },
        ),
        (
            "abs_cst",
            Config {
                abs_cst: true,
                ..base.clone()
            },
        ),
        (
            "abs_trans+abs_cst",
            Config {
                abs_trans: true,
                abs_cst: true,
                ..base.clone()
            },
        ),
        (
            "pred_prop+abs_trans",
            Config {
                pred_prop: true,
                abs_trans: true,
                ..base
            },
        ),
    ]
}

fn compare(name: &str, ts: &Ts, holds: bool) {
    assert!(ts.num_regs() > 100);
    for (option, c) in options() {
        let (out, r) = run(ts, &c).unwrap_or_else(|e| panic!("{name} {option}: {e}"));
        println!(
            "{name} ({} registers) {option}: {} queries, {} frames, inn {} lits, pred bad {}, abs {} checks {} refined",
            ts.num_regs(),
            r.queries,
            r.frames,
            r.statistic.inn_lits,
            r.statistic.pred_bad,
            r.statistic.abs_cex,
            r.statistic.abs_refine,
        );
        match (&out, holds) {
            (Outcome::Holds(_), true) | (Outcome::Fails(_), false) => {}
            _ => panic!("{name} {option}: {out:?}, holds is {holds}"),
        }
    }
}

#[test]
fn a_chain_and_a_counter_that_hold() {
    compare("chain+counter holds", &chain_counter(110, false), true);
}

#[test]
fn a_chain_and_a_counter_that_fail() {
    compare("chain+counter fails", &chain_counter(110, true), false);
}

#[test]
fn a_ring_holds() {
    compare("ring", &ring(101), true);
}

#[test]
fn accumulator_pairs_hold() {
    compare("accumulators", &accumulators(7, false), true);
}

#[test]
fn accumulator_pairs_fail_with_a_bug() {
    compare("accumulators with a bug", &accumulators(7, true), false);
}
