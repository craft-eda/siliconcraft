//! `fc_ts::replay` and the oracle's own checker agree, on thousands of systems and traces.

use fc_oracle::{Checker, Limits, LiveVerdict, Report, Rng, Verdict, check, generate};
use fc_ts::{Target, Trace, Ts, replay};

pub(crate) const SEEDS: u64 = 3000;

pub(crate) fn report(ts: &Ts) -> Report {
    check(ts, &Limits::default()).expect("generated systems are small")
}

/// Every counterexample of a report, with its target.
fn counterexamples(r: &Report) -> Vec<(Target, &Trace)> {
    let mut v = Vec::new();
    for (k, x) in r.safety.iter().enumerate() {
        if let Verdict::Fails { trace, .. } = x {
            v.push((Target::Safety(k as u32), trace));
        }
    }
    for (k, x) in r.liveness.iter().enumerate() {
        if let LiveVerdict::Fails { trace } = x {
            v.push((Target::Justice(k as u32), trace));
        }
    }
    v
}

#[test]
fn oracle_traces_replay_and_have_the_minimal_shape() {
    let (mut safety, mut lasso) = (0, 0);
    for seed in 0..SEEDS {
        let g = generate(seed);
        let r = report(&g.ts);
        let chk = Checker::new(&g.ts);
        for (k, x) in r.safety.iter().enumerate() {
            if let Verdict::Fails { depth, trace } = x {
                safety += 1;
                assert_eq!(trace.cycles(), depth + 1, "seed {seed}");
                assert_eq!(
                    replay(&g.ts, Target::Safety(k as u32), trace),
                    Ok(()),
                    "seed {seed}"
                );
                assert!(
                    chk.is_counterexample(Target::Safety(k as u32), trace),
                    "seed {seed}"
                );
            }
        }
        for (k, x) in r.liveness.iter().enumerate() {
            if let LiveVerdict::Fails { trace } = x {
                lasso += 1;
                assert_eq!(
                    replay(&g.ts, Target::Justice(k as u32), trace),
                    Ok(()),
                    "seed {seed}: {trace:?}"
                );
                assert!(
                    chk.is_counterexample(Target::Justice(k as u32), trace),
                    "seed {seed}"
                );
            }
        }
    }
    assert!(
        safety > 1000 && lasso > 200,
        "{safety} safety traces, {lasso} lassos"
    );
}

/// A changed copy of a trace: one bit flipped, a cycle cut or added, the loop start moved.
fn corrupt(t: &Trace, rng: &mut Rng) -> Trace {
    let mut c = t.clone();
    match rng.below(10) {
        0 if !c.init.is_empty() => {
            let i = rng.below(c.init.len() as u32) as usize;
            c.init[i] = !c.init[i];
        }
        1 => {
            let rows: Vec<usize> = (0..c.inputs.len())
                .filter(|&i| !c.inputs[i].is_empty())
                .collect();
            if !rows.is_empty() {
                let row = rows[rng.below(rows.len() as u32) as usize];
                let bit = rng.below(c.inputs[row].len() as u32) as usize;
                c.inputs[row][bit] = !c.inputs[row][bit];
            }
        }
        2 => {
            c.inputs.pop();
        }
        3 => {
            let row = c.inputs.last().cloned().unwrap_or_default();
            c.inputs.push(row);
        }
        4 => {
            c.loop_start = match c.loop_start {
                Some(l) => Some((l + 1) % (c.inputs.len() + 1)),
                None => Some(0),
            };
        }
        5 => c.loop_start = None,
        6 => {
            if let Some(row) = c.inputs.first_mut() {
                row.push(false);
            }
        }
        7 if !c.reg_ids.is_empty() => {
            // Leave one register out of the listing.
            let i = rng.below(c.reg_ids.len() as u32) as usize;
            c.reg_ids.remove(i);
            c.init.remove(i);
        }
        8 if !c.input_ids.is_empty() => {
            let i = rng.below(c.input_ids.len() as u32) as usize;
            c.input_ids.remove(i);
            for row in &mut c.inputs {
                row.remove(i);
            }
        }
        9 if c.reg_ids.len() > 1 => c.reg_ids.swap(0, 1),
        _ => {}
    }
    c
}

#[test]
fn replay_and_the_oracle_checker_agree_on_corrupted_traces() {
    let mut rng = Rng::new(0xC0FFEE);
    let (mut accepted, mut refused) = (0u32, 0u32);
    for seed in 0..SEEDS {
        let g = generate(seed);
        let r = report(&g.ts);
        let chk = Checker::new(&g.ts);
        let n_safety = g.ts.safety().len() as u32;
        let n_justice = g.ts.num_justice();
        for (target, trace) in counterexamples(&r) {
            for _ in 0..6 {
                let t = corrupt(trace, &mut rng);
                // Try the same trace against every property: shapes differ, verdicts must agree.
                for target in (0..n_safety)
                    .map(Target::Safety)
                    .chain((0..n_justice).map(Target::Justice))
                    .chain([target])
                {
                    let a = replay(&g.ts, target, &t).is_ok();
                    let b = chk.is_counterexample(target, &t);
                    assert_eq!(a, b, "seed {seed} {target:?} {t:?}");
                    if a {
                        accepted += 1;
                    } else {
                        refused += 1;
                    }
                }
            }
        }
    }
    assert!(
        accepted > 500 && refused > 5000,
        "{accepted} accepted, {refused} refused"
    );
}

#[test]
fn replay_and_the_oracle_checker_agree_on_random_traces() {
    let mut rng = Rng::new(0xFACE);
    let (mut accepted, mut total) = (0u32, 0u32);
    for seed in 0..SEEDS {
        let g = generate(seed);
        let chk = Checker::new(&g.ts);
        let (ni, nr) = (g.ts.num_inputs(), g.ts.num_regs());
        for _ in 0..8 {
            let cycles = rng.range(1, 6) as usize;
            let t = Trace::full(
                (0..nr).map(|_| rng.chance(50)).collect(),
                (0..cycles)
                    .map(|_| (0..ni).map(|_| rng.chance(50)).collect())
                    .collect(),
                None,
            );
            let lasso = Trace {
                loop_start: Some(rng.below(cycles as u32) as usize),
                ..t.clone()
            };
            for (target, t) in (0..g.ts.safety().len() as u32)
                .map(|k| (Target::Safety(k), &t))
                .chain((0..g.ts.num_justice()).map(|k| (Target::Justice(k), &lasso)))
            {
                let a = replay(&g.ts, target, t).is_ok();
                assert_eq!(
                    a,
                    chk.is_counterexample(target, t),
                    "seed {seed} {target:?} {t:?}"
                );
                accepted += u32::from(a);
                total += 1;
            }
        }
    }
    assert!(accepted > 100 && total > 20_000, "{accepted} of {total}");
}
