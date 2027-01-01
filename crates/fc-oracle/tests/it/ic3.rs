//! A toy IC3 over explicit states, with bugs of the kind an engine gets wrong, as a test of the
//! generator: each bug must give a wrong verdict on some generated system, the lifting bug on
//! many. The engine is slow and small on purpose: a cube is a mask and a value, a query is a loop.

use crate::agreement::report;
use fc_oracle::{Verdict, generate};
use fc_ts::{Ts, lit_value};

/// The transition relation of a system with at most a few registers and inputs, written out.
struct X {
    n: usize,
    /// Allowed successors of a state.
    succ: Vec<Vec<u32>>,
    /// For each state and input vector: the next state and whether the cycle is allowed.
    all: Vec<Vec<(u32, bool)>>,
    init: Vec<bool>,
    /// Bad with the assumptions, and bad in any cycle.
    bad: Vec<Vec<bool>>,
    bad_any: Vec<Vec<bool>>,
}

fn explicit(ts: &Ts) -> X {
    let (n, ni) = (ts.num_regs() as usize, ts.num_inputs() as usize);
    let mut x = X {
        n,
        succ: vec![vec![]; 1 << n],
        all: vec![vec![]; 1 << n],
        init: vec![false; 1 << n],
        bad: vec![vec![false; 1 << n]; ts.safety().len()],
        bad_any: vec![vec![false; 1 << n]; ts.safety().len()],
    };
    let mut v = Vec::new();
    for s in 0..1usize << n {
        let regs: Vec<bool> = (0..n).map(|r| s >> r & 1 == 1).collect();
        let forced = ts.forced_init(&regs).unwrap();
        x.init[s] = forced
            .iter()
            .zip(&regs)
            .all(|(f, r)| f.is_none_or(|f| f == *r));
        for i in 0..1usize << ni {
            let inp: Vec<bool> = (0..ni).map(|r| i >> r & 1 == 1).collect();
            ts.eval(&regs, &inp, &mut v).unwrap();
            let ok = ts.allowed(&v);
            let t = ts
                .next_state(&v)
                .iter()
                .enumerate()
                .fold(0u32, |a, (k, &b)| a | u32::from(b) << k);
            x.all[s].push((t, ok));
            if ok {
                x.succ[s].push(t);
            }
            for (k, &b) in ts.safety().iter().enumerate() {
                if lit_value(&v, b) {
                    x.bad_any[k][s] = true;
                    x.bad[k][s] |= ok;
                }
            }
        }
        x.succ[s].sort_unstable();
        x.succ[s].dedup();
    }
    x
}

/// The bugs. `None` is the engine as it should be.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Bug {
    None,
    /// Generalisation does not keep the cube out of the initial states.
    NoInitCheckInGeneralise,
    /// Generalisation drops a literal without asking whether the cube stays relatively inductive.
    GeneraliseWithoutRelativeCheck,
    /// The relative check of a generalisation looks at frame 1 whatever the level.
    GeneraliseAtWrongFrame,
    /// A predecessor cube is widened by a fixed input that ignores the assumptions.
    LiftIgnoresAssumptions,
    /// The transition relation leaves the assumptions out.
    TransitionIgnoresAssumptions,
    /// The bad states leave the assumptions out.
    BadIgnoresAssumptions,
    /// A clause moves to the next frame without the inductive check.
    PushWithoutCheck,
    /// The loop stops as soon as a frame has one clause.
    ConvergeEarly,
}

type Cube = (u32, u32);

fn inc(c: Cube, s: u32) -> bool {
    s & c.0 == c.1
}

/// `Some(true)` fails, `Some(false)` holds, `None` gave up.
fn ic3(x: &X, p: usize, bug: Bug) -> Option<bool> {
    let ns = 1u32 << x.n;
    let full = ns - 1;
    let bad = if bug == Bug::BadIgnoresAssumptions {
        &x.bad_any[p]
    } else {
        &x.bad[p]
    };
    let succs: Vec<Vec<u32>> = (0..ns as usize)
        .map(|s| {
            if bug == Bug::TransitionIgnoresAssumptions {
                x.all[s].iter().map(|e| e.0).collect()
            } else {
                x.succ[s].clone()
            }
        })
        .collect();
    if (0..ns).any(|s| x.init[s as usize] && bad[s as usize]) {
        return Some(true);
    }
    // blocked[i]: the cubes blocked at frame i (and so at every lower one).
    let mut fr: Vec<Vec<Cube>> = vec![vec![], vec![]];
    let in_frame = |fr: &Vec<Vec<Cube>>, i: usize, s: u32| -> bool {
        if i == 0 {
            x.init[s as usize]
        } else {
            !fr[i..].iter().flatten().any(|&c| inc(c, s))
        }
    };
    let hits_init = |c: Cube| (0..ns).any(|s| x.init[s as usize] && inc(c, s));
    // A state of frame `i - 1` outside `c` that reaches `c`, if there is one.
    let rel = |fr: &Vec<Vec<Cube>>, c: Cube, i: usize| -> Option<u32> {
        (0..ns).find(|&s| {
            !inc(c, s) && in_frame(fr, i - 1, s) && succs[s as usize].iter().any(|&t| inc(c, t))
        })
    };
    let mut k = 1usize;
    let mut steps = 0;
    loop {
        while let Some(s) = (0..ns).find(|&s| in_frame(&fr, k, s) && bad[s as usize]) {
            let mut obligations: Vec<(usize, Cube)> = vec![(k, (full, s))];
            while let Some(&(lvl, c)) = obligations.iter().min_by_key(|o| o.0) {
                steps += 1;
                if steps > 1500 {
                    return None;
                }
                if hits_init(c) || lvl == 0 {
                    return Some(true);
                }
                if let Some(pre) = rel(&fr, c, lvl) {
                    let mut pc = (full, pre);
                    // Lift: drop registers while one input sends every state of the cube into `c`.
                    for b in 0..x.n {
                        let mk = pc.0 & !(1 << b);
                        let cand = (mk, pc.1 & mk);
                        let inputs = x.all[0].len();
                        let good = (0..inputs).any(|i| {
                            (0..ns).filter(|&s| inc(cand, s)).all(|s| {
                                let (t, ok) = x.all[s as usize][i];
                                inc(c, t)
                                    && (ok
                                        || bug == Bug::LiftIgnoresAssumptions
                                        || bug == Bug::TransitionIgnoresAssumptions)
                            }) && x.all[pre as usize][i].1
                        });
                        if good {
                            pc = cand;
                        }
                    }
                    obligations.push((lvl - 1, pc));
                } else {
                    let mut g = c;
                    for b in 0..x.n {
                        if g.0 >> b & 1 == 0 {
                            continue;
                        }
                        let mk = g.0 & !(1 << b);
                        let cand = (mk, g.1 & mk);
                        if bug != Bug::NoInitCheckInGeneralise && hits_init(cand) {
                            continue;
                        }
                        let at = if bug == Bug::GeneraliseAtWrongFrame {
                            1
                        } else {
                            lvl
                        };
                        if bug == Bug::GeneraliseWithoutRelativeCheck
                            || rel(&fr, cand, at).is_none()
                        {
                            g = cand;
                        }
                    }
                    fr[lvl].push(g);
                    if let Some(q) = obligations.iter().position(|o| *o == (lvl, c)) {
                        obligations.remove(q);
                    }
                }
            }
        }
        k += 1;
        fr.push(vec![]);
        for i in 1..k {
            let cubes = std::mem::take(&mut fr[i]);
            let (mut stay, mut go) = (vec![], vec![]);
            for c in cubes {
                let mut tmp = fr.clone();
                tmp[i].extend(stay.iter().chain(&go).copied());
                tmp[i].push(c);
                if bug == Bug::PushWithoutCheck || rel(&tmp, c, i + 1).is_none() {
                    go.push(c);
                } else {
                    stay.push(c);
                }
            }
            fr[i] = stay;
            fr[i + 1].extend(go);
            if fr[i].is_empty() || (bug == Bug::ConvergeEarly && fr[i].len() <= 1) {
                return Some(false);
            }
        }
        if k > 30 {
            return None;
        }
    }
}

const BUGS: [Bug; 8] = [
    Bug::NoInitCheckInGeneralise,
    Bug::GeneraliseWithoutRelativeCheck,
    Bug::GeneraliseAtWrongFrame,
    Bug::LiftIgnoresAssumptions,
    Bug::TransitionIgnoresAssumptions,
    Bug::BadIgnoresAssumptions,
    Bug::PushWithoutCheck,
    Bug::ConvergeEarly,
];

#[test]
fn the_toy_engine_is_right_and_every_bug_is_caught() {
    // Caught: a wrong verdict, or no verdict (a frame that never converges).
    let mut wrong = [0u32; 8];
    let mut gave_up = [0u32; 8];
    let (mut props, mut clean_wrong, mut clean_gave_up) = (0u32, 0u32, 0u32);
    for seed in 0..2800 {
        let g = generate(seed);
        if g.ts.safety().is_empty() || g.ts.num_regs() > 8 || g.ts.num_inputs() > 3 {
            continue;
        }
        let r = report(&g.ts);
        let x = explicit(&g.ts);
        for (p, v) in r.safety.iter().enumerate() {
            let fails = matches!(v, Verdict::Fails { .. });
            props += 1;
            match ic3(&x, p, Bug::None) {
                None => clean_gave_up += 1,
                Some(f) => clean_wrong += u32::from(f != fails),
            }
            for (i, &bug) in BUGS.iter().enumerate() {
                match ic3(&x, p, bug) {
                    None => gave_up[i] += 1,
                    Some(f) => wrong[i] += u32::from(f != fails),
                }
            }
        }
    }
    println!("{props} properties; engine wrong {clean_wrong}, gave up {clean_gave_up}");
    for (i, b) in BUGS.iter().enumerate() {
        println!(
            "  {b:?}: wrong on {}, no verdict on {}",
            wrong[i], gave_up[i]
        );
    }
    assert!(props > 1500, "{props}");
    assert_eq!(
        clean_wrong, 0,
        "the engine without a bug must agree with the oracle"
    );
    assert!(
        clean_gave_up * 50 < props,
        "{clean_gave_up} of {props} gave up"
    );
    for (i, b) in BUGS.iter().enumerate() {
        assert!(wrong[i] + gave_up[i] >= 1, "{b:?} was not caught");
    }
    // The assumption bugs give wrong verdicts, many of them; the lifting bug too.
    for (i, b) in BUGS.iter().enumerate() {
        if matches!(
            b,
            Bug::LiftIgnoresAssumptions
                | Bug::TransitionIgnoresAssumptions
                | Bug::BadIgnoresAssumptions
        ) {
            let least = if *b == Bug::LiftIgnoresAssumptions {
                15
            } else {
                50
            };
            assert!(wrong[i] >= least, "{b:?}: wrong on {}", wrong[i]);
        }
    }
}
