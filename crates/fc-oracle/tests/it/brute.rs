//! The search against the simplest possible answer: every input sequence up to a length.

use crate::agreement::report;
use fc_oracle::{Checker, LiveVerdict, Verdict, generate};
use fc_ts::{Target, Trace, Ts};

fn bits(n: u32, mut v: u32) -> Vec<bool> {
    (0..n)
        .map(|_| {
            let b = v & 1 == 1;
            v >>= 1;
            b
        })
        .collect()
}

/// Calls `f` with every trace of up to `max` cycles (every initial state, every inputs).
fn each_trace(ts: &Ts, max: usize, mut f: impl FnMut(&Trace)) {
    let (ni, nr) = (ts.num_inputs(), ts.num_regs());
    for init in 0..1u32 << nr {
        let mut seq: Vec<u32> = Vec::new();
        // Odometer over sequences of each length.
        for len in 1..=max {
            seq.clear();
            seq.resize(len, 0);
            loop {
                let t = Trace {
                    init: bits(nr, init),
                    inputs: seq.iter().map(|&v| bits(ni, v)).collect(),
                    loop_start: None,
                };
                f(&t);
                let mut i = 0;
                while i < len {
                    seq[i] += 1;
                    if seq[i] < 1 << ni {
                        break;
                    }
                    seq[i] = 0;
                    i += 1;
                }
                if i == len {
                    break;
                }
            }
        }
    }
}

#[test]
fn the_minimal_depth_is_the_least_failing_sequence() {
    const MAX: usize = 5;
    let mut checked = 0;
    let (mut holds, mut fails) = (0, 0);
    for seed in 0..3000 {
        let g = generate(seed);
        if g.ts.num_regs() > 4
            || g.ts.num_inputs() > 2
            || g.ts.safety().is_empty()
            || checked >= 400
        {
            continue;
        }
        checked += 1;
        let r = report(&g.ts);
        let chk = Checker::new(&g.ts);
        let mut least: Vec<Option<usize>> = vec![None; g.ts.safety().len()];
        each_trace(&g.ts, MAX, |t| {
            for (k, slot) in least.iter_mut().enumerate() {
                if chk.is_counterexample(Target::Safety(k as u32), t)
                    && slot.is_none_or(|d| t.cycles() - 1 < d)
                {
                    *slot = Some(t.cycles() - 1);
                }
            }
        });
        for (k, v) in r.safety.iter().enumerate() {
            match v {
                Verdict::Holds => {
                    holds += 1;
                    assert_eq!(
                        least[k], None,
                        "seed {seed} property {k} holds but a trace fails it"
                    );
                }
                Verdict::Fails { depth, .. } => {
                    fails += 1;
                    let want = if *depth < MAX { Some(*depth) } else { None };
                    assert_eq!(least[k], want, "seed {seed} property {k}");
                }
            }
        }
    }
    assert!(
        checked >= 300 && holds > 100 && fails > 100,
        "{checked} systems, {holds} hold, {fails} fail"
    );
}

#[test]
fn a_justice_property_that_holds_has_no_short_lasso() {
    const MAX: usize = 5;
    let mut checked = 0;
    let (mut holds, mut fails) = (0, 0);
    for seed in 0..3000 {
        let g = generate(seed);
        if g.ts.num_regs() > 4 || g.ts.num_inputs() > 2 || g.ts.num_justice() == 0 || checked >= 150
        {
            continue;
        }
        checked += 1;
        let r = report(&g.ts);
        let chk = Checker::new(&g.ts);
        let mut found = vec![false; r.liveness.len()];
        each_trace(&g.ts, MAX, |t| {
            for l in 0..t.cycles() {
                let lasso = Trace {
                    loop_start: Some(l),
                    ..t.clone()
                };
                for (k, f) in found.iter_mut().enumerate() {
                    *f |= chk.is_counterexample(Target::Justice(k as u32), &lasso);
                }
            }
        });
        for (k, v) in r.liveness.iter().enumerate() {
            match v {
                LiveVerdict::Holds => {
                    holds += 1;
                    assert!(
                        !found[k],
                        "seed {seed} property {k} holds but a short lasso exists"
                    );
                }
                LiveVerdict::Fails { .. } => fails += 1,
            }
        }
        // A lasso found by brute force means the oracle must say fails.
        for (k, &f) in found.iter().enumerate() {
            assert!(
                !f || matches!(r.liveness[k], LiveVerdict::Fails { .. }),
                "seed {seed}"
            );
        }
    }
    assert!(
        checked >= 100 && holds > 30 && fails > 30,
        "{checked} systems, {holds} hold, {fails} fail"
    );
}
