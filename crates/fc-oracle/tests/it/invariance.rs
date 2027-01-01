//! Rewrites that must not change a verdict.

use crate::agreement::report;
use fc_oracle::transform::{add_unused, invert_registers, permute, two_copies};
use fc_oracle::{LiveVerdict, Report, Rng, Verdict, generate};
use fc_ts::{Target, Ts, replay};

/// Verdicts as comparable values: safety depth or none, liveness fail or not.
fn summary(r: &Report) -> (Vec<Option<usize>>, Vec<bool>) {
    (
        r.safety
            .iter()
            .map(|v| match v {
                Verdict::Holds => None,
                Verdict::Fails { depth, .. } => Some(*depth),
            })
            .collect(),
        r.liveness
            .iter()
            .map(|v| matches!(v, LiveVerdict::Fails { .. }))
            .collect(),
    )
}

/// Every counterexample of `r` replays on `ts`.
fn replays(ts: &Ts, r: &Report) {
    for (k, v) in r.safety.iter().enumerate() {
        if let Verdict::Fails { trace, .. } = v {
            assert_eq!(replay(ts, Target::Safety(k as u32), trace), Ok(()));
        }
    }
    for (k, v) in r.liveness.iter().enumerate() {
        if let LiveVerdict::Fails { trace } = v {
            assert_eq!(replay(ts, Target::Justice(k as u32), trace), Ok(()));
        }
    }
}

#[test]
fn transformations_keep_every_verdict() {
    let mut rng = Rng::new(99);
    let (mut copies, mut moved) = (0, 0);
    for seed in 0..1500 {
        let g = generate(seed);
        let base = summary(&report(&g.ts));
        let variants = [
            ("permute", permute(&g.ts, &mut rng)),
            ("invert", invert_registers(&g.ts, &mut rng, 50)),
            ("invert all", invert_registers(&g.ts, &mut rng, 100)),
            ("unused", add_unused(&g.ts, &mut rng, 1, 1)),
            (
                "all",
                add_unused(
                    &invert_registers(&permute(&g.ts, &mut rng), &mut rng, 50),
                    &mut rng,
                    2,
                    1,
                ),
            ),
        ];
        for (name, v) in &variants {
            let r = report(v);
            assert_eq!(summary(&r), base, "seed {seed}: {name}");
            replays(v, &r);
            moved += 1;
        }
        if g.ts.num_regs() <= 8
            && g.ts.num_inputs() <= 5
            && let Some(two) = two_copies(&g.ts)
        {
            let r = report(&two);
            let (s, l) = summary(&r);
            let (bs, bl) = &base;
            assert_eq!([&bs[..], &bs[..]].concat(), s, "seed {seed}: two copies");
            assert_eq!([&bl[..], &bl[..]].concat(), l, "seed {seed}: two copies");
            replays(&two, &r);
            copies += 1;
        }
    }
    assert!(copies > 300 && moved == 7500, "{copies} doubled systems");
}

#[test]
fn two_copies_is_refused_when_it_could_change_a_verdict() {
    let mut saw_assume = false;
    let mut saw_fair = false;
    for seed in 0..200 {
        let g = generate(seed);
        let constrained = !g.ts.assumptions().is_empty() || !g.ts.fairness().is_empty();
        assert_eq!(two_copies(&g.ts).is_none(), constrained);
        saw_assume |= !g.ts.assumptions().is_empty();
        saw_fair |= !g.ts.fairness().is_empty();
    }
    assert!(saw_assume && saw_fair);
}

#[test]
fn the_same_seed_gives_the_same_system() {
    for seed in [0, 1, 7, 100, 2999] {
        assert_eq!(generate(seed).ts, generate(seed).ts);
    }
    assert_ne!(generate(1).ts, generate(10).ts);
}
