//! The generator makes about as many systems that hold as systems that fail.

use crate::agreement::{SEEDS, report};
use fc_oracle::{Family, LiveVerdict, Verdict, generate};
use std::collections::BTreeMap;

#[test]
fn about_half_hold_and_half_fail() {
    // Per family: (properties that fail, properties in all).
    let mut by_family: BTreeMap<Family, (u32, u32)> = BTreeMap::new();
    let (mut fails, mut all) = (0u32, 0u32);
    for seed in 0..SEEDS {
        let g = generate(seed);
        let r = report(&g.ts);
        let verdicts = r
            .safety
            .iter()
            .map(|v| matches!(v, Verdict::Fails { .. }))
            .chain(
                r.liveness
                    .iter()
                    .map(|v| matches!(v, LiveVerdict::Fails { .. })),
            );
        for f in verdicts {
            let e = by_family.entry(g.family).or_default();
            e.0 += u32::from(f);
            e.1 += 1;
            fails += u32::from(f);
            all += 1;
        }
    }
    for (family, (f, n)) in &by_family {
        println!(
            "{family:?}: {f} of {n} fail ({:.0}%)",
            100.0 * f64::from(*f) / f64::from(*n)
        );
    }
    println!(
        "all: {fails} of {all} fail ({:.0}%)",
        100.0 * f64::from(fails) / f64::from(all)
    );
    let share = f64::from(fails) / f64::from(all);
    assert!((0.40..=0.60).contains(&share), "share {share}");
    for (family, (f, n)) in &by_family {
        let s = f64::from(*f) / f64::from(*n);
        assert!((0.15..=0.85).contains(&s), "{family:?} share {s}");
    }
}

#[test]
fn the_fault_of_a_shaped_family_decides_the_verdict() {
    let mut seen: BTreeMap<Family, (u32, u32)> = BTreeMap::new();
    for seed in 0..SEEDS {
        let g = generate(seed);
        let Some(faulty) = g.faulty else { continue };
        if matches!(g.family, Family::CounterLive) {
            continue; // a fairness literal can rule a lasso out whatever the fault
        }
        let r = report(&g.ts);
        for v in &r.safety {
            assert_eq!(
                matches!(v, Verdict::Fails { .. }),
                faulty,
                "seed {seed} {:?}",
                g.family
            );
            if let (Family::Saturating, Verdict::Fails { depth, .. }) = (g.family, v) {
                let n = g.ts.num_regs() - 1;
                assert_eq!(*depth, (1usize << n) - 1, "seed {seed}");
            }
        }
        let e = seen.entry(g.family).or_default();
        e.0 += u32::from(faulty);
        e.1 += 1;
    }
    assert_eq!(seen.len(), 7);
    assert!(
        seen.values().all(|&(f, n)| f > 20 && n - f > 20),
        "{seen:?}"
    );
}
