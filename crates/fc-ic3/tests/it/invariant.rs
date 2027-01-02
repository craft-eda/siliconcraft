//! The rule of `check_invariant` for clauses over any node, against a search by evaluation.

use std::collections::BTreeSet;

use fc_ic3::{Config, Fault, Ic3Error, InvariantError, check_invariant};
use fc_oracle::{Limits as OracleLimits, Rng, Verdict, generate};
use fc_ts::{Init, Invariant, Lit, Outcome, Ts, TsBuilder, lit_value};
use sc_kernel::Job;
use sc_sat::BatSolver;

use crate::common::{cfg, run};

/// The node values of the allowed cycles that start in `state`, one for each input vector.
fn allowed_cycles(ts: &Ts, state: &[bool]) -> Vec<Vec<bool>> {
    let mut out = Vec::new();
    for x in 0..1u32 << ts.num_inputs() {
        let inputs: Vec<bool> = (0..ts.num_inputs()).map(|i| x >> i & 1 == 1).collect();
        let mut values = Vec::new();
        ts.eval(state, &inputs, &mut values).unwrap();
        if ts.allowed(&values) {
            out.push(values);
        }
    }
    out
}

fn states(ts: &Ts) -> impl Iterator<Item = Vec<bool>> {
    let n = ts.num_regs();
    (0..1u32 << n).map(move |s| (0..n).map(|i| s >> i & 1 == 1).collect())
}

fn is_initial(ts: &Ts, state: &[bool]) -> bool {
    let forced = ts.forced_init(state).unwrap();
    forced
        .iter()
        .zip(state)
        .all(|(f, s)| f.is_none_or(|f| f == *s))
}

fn satisfies(values: &[bool], inv: &Invariant) -> bool {
    inv.clauses
        .iter()
        .all(|c| c.iter().any(|&l| lit_value(values, l)))
}

/// The three rules, by evaluation of every state and every input.
fn rule(ts: &Ts, property: usize, inv: &Invariant) -> Result<(), InvariantError> {
    let inside: Vec<Vec<bool>> = states(ts)
        .flat_map(|s| allowed_cycles(ts, &s))
        .filter(|v| satisfies(v, inv))
        .collect();
    let all_in = |state: &[bool]| allowed_cycles(ts, state).iter().all(|v| satisfies(v, inv));
    if !states(ts).filter(|s| is_initial(ts, s)).all(|s| all_in(&s)) {
        return Err(InvariantError::InitNotIncluded);
    }
    if !inside.iter().all(|v| all_in(&ts.next_state(v))) {
        return Err(InvariantError::NotInductive);
    }
    if inside.iter().any(|v| lit_value(v, ts.safety()[property])) {
        return Err(InvariantError::NotSafe);
    }
    Ok(())
}

/// The node values of every allowed cycle that an allowed path reaches.
fn reached(ts: &Ts) -> Vec<Vec<bool>> {
    let mut todo: Vec<Vec<bool>> = states(ts).filter(|s| is_initial(ts, s)).collect();
    let mut seen: BTreeSet<Vec<bool>> = todo.iter().cloned().collect();
    let mut out = Vec::new();
    while let Some(s) = todo.pop() {
        for v in allowed_cycles(ts, &s) {
            let next = ts.next_state(&v);
            if seen.insert(next.clone()) {
                todo.push(next);
            }
            out.push(v);
        }
    }
    out
}

#[test]
fn the_check_follows_the_rule_for_clauses_over_any_node() {
    // Random clauses over all nodes, most of them true in every reached cycle. The verdict of the
    // check, and the query that refuses, are those of the evaluation; what is accepted holds.
    let mut counts = [0u32; 4];
    for seed in 0..1200 {
        let ts = generate(seed).ts;
        if ts.safety().is_empty() || ts.num_regs() > 6 || ts.num_inputs() > 3 {
            continue;
        }
        let verdicts = fc_oracle::check(&ts, &OracleLimits::default())
            .unwrap()
            .safety;
        let cycles = reached(&ts);
        let mut rng = Rng::new(seed);
        for round in 0..3 {
            let mut inv = Invariant::default();
            for _ in 0..60 {
                let clause: Vec<Lit> = (0..rng.range(1, 3))
                    .map(|_| Lit::new(rng.below(ts.num_nodes()), rng.chance(50)))
                    .collect();
                let one = Invariant {
                    clauses: vec![clause],
                };
                if rng.chance(round) || cycles.iter().all(|v| satisfies(v, &one)) {
                    inv.clauses.extend(one.clauses);
                }
            }
            for (k, verdict) in verdicts.iter().enumerate() {
                let got = check_invariant(&ts, k as u32, &inv, &BatSolver::new, &Job::default());
                assert_eq!(got, rule(&ts, k, &inv), "seed {seed} property {k}");
                match got {
                    Ok(()) => {
                        assert_eq!(*verdict, Verdict::Holds, "seed {seed} property {k}");
                        counts[0] += 1;
                    }
                    Err(InvariantError::InitNotIncluded) => counts[1] += 1,
                    Err(InvariantError::NotInductive) => counts[2] += 1,
                    Err(_) => counts[3] += 1,
                }
            }
        }
    }
    println!("accepted, refused by query 1, 2, 3: {counts:?}");
    assert!(counts.iter().all(|&c| c > 50), "{counts:?}");
}

#[test]
fn a_false_clause_over_a_node_that_reads_an_input_is_refused() {
    // r takes the input, and bad is r. "The input is 0" is false in the next cycle, whatever
    // the input of this one is. A check with one set of inputs for both cycles accepts it.
    let mut b = TsBuilder::new(1, 1);
    let (i, r) = (b.input(0), b.reg(0));
    b.set_next(0, i);
    b.set_init(0, Init::Free);
    let g = b.and(i, !r);
    b.safety(r);
    b.assume(!g);
    let ts = b.build().unwrap();
    let check = |clauses: Vec<Vec<Lit>>| {
        check_invariant(
            &ts,
            0,
            &Invariant { clauses },
            &BatSolver::new,
            &Job::default(),
        )
    };
    assert_eq!(
        check(vec![vec![!r], vec![!i]]),
        Err(InvariantError::InitNotIncluded)
    );

    let mut b = TsBuilder::new(1, 2);
    let (i, r, started) = (b.input(0), b.reg(0), b.reg(1));
    b.set_next(0, i);
    b.set_next(1, Lit::TRUE);
    b.safety(r);
    // In the first cycle the input is 0.
    let early = b.and(i, !started);
    b.assume(!early);
    let ts = b.build().unwrap();
    let inv = Invariant {
        clauses: vec![vec![!r], vec![!i]],
    };
    assert_eq!(
        check_invariant(&ts, 0, &inv, &BatSolver::new, &Job::default()),
        Err(InvariantError::NotInductive)
    );
}

#[test]
fn a_clause_that_only_allowed_cycles_satisfy_is_accepted() {
    // The input is 0 by an assumption, so "the input is 0" is true in every allowed cycle.
    let mut b = TsBuilder::new(1, 1);
    let (i, r) = (b.input(0), b.reg(0));
    b.set_next(0, i);
    b.safety(r);
    b.assume(!i);
    let ts = b.build().unwrap();
    let inv = Invariant {
        clauses: vec![vec![!r], vec![!i]],
    };
    assert_eq!(
        check_invariant(&ts, 0, &inv, &BatSolver::new, &Job::default()),
        Ok(())
    );
}

#[test]
fn a_mistake_in_the_encoder_of_the_engine_is_refused_by_the_check() {
    // The engine reads a wrong second operand of some gates, so it proves and refutes things
    // about another system. The check and the replay read the system by themselves.
    let (mut refused, mut replayed) = (0, 0);
    for seed in 0..1500 {
        let ts = generate(seed).ts;
        let Ok(rep) = fc_oracle::check(&ts, &OracleLimits::default()) else {
            continue;
        };
        for (k, want) in rep.safety.iter().enumerate() {
            let c = Config {
                property: k as u32,
                fault: Some(Fault::WrongGate),
                ..cfg()
            };
            match (run(&ts, &c), want) {
                (Err(Ic3Error::InvariantRejected(_)), _) => refused += 1,
                (Err(Ic3Error::TraceRejected(_)), _) => replayed += 1,
                (Ok((Outcome::Holds(_), _)), Verdict::Holds)
                | (Ok((Outcome::Fails(_), _)), Verdict::Fails { .. })
                | (Ok((Outcome::Unknown { .. }, _)), _) => {}
                (o, v) => panic!("seed {seed} property {k}: {o:?} but {v:?}"),
            }
        }
    }
    println!("refused invariants {refused}, refused traces {replayed}");
    assert!(refused > 50 && replayed > 50, "{refused} {replayed}");
}

/// A small system whose roots are of every kind: the bad literals and the assumptions are
/// constants, inputs, registers or gates, some registers are read by an assumption or by an
/// initial literal only, and some by nothing.
fn odd_roots(rng: &mut Rng) -> Ts {
    let (inputs, regs) = (rng.range(1, 3), rng.range(2, 5));
    let mut b = TsBuilder::new(inputs, regs);
    let mut pool: Vec<Lit> = vec![Lit::TRUE];
    pool.extend((0..inputs).map(|i| b.input(i)));
    let first = pool.len();
    pool.extend((0..regs).map(|r| b.reg(r)));
    // The registers without an initial literal come first: a literal may read them.
    let plain = rng.range(1, regs);
    let state = pool[first..first + plain as usize].to_vec();
    let pick =
        |rng: &mut Rng, of: &[Lit]| of[rng.below(of.len() as u32) as usize].not_if(rng.chance(50));
    for r in 0..regs {
        let init = match rng.below(6) {
            0 | 1 if r >= plain => {
                let (x, y) = (pick(rng, &state), pick(rng, &state));
                Init::Lit(b.and(x, y))
            }
            2 => Init::Free,
            3 => Init::One,
            _ => Init::Zero,
        };
        b.set_init(r, init);
    }
    for _ in 0..rng.range(1, 6) {
        let (x, y) = (pick(rng, &pool), pick(rng, &pool));
        pool.push(b.and(x, y));
    }
    for r in 0..regs {
        let next = pick(rng, &pool);
        b.set_next(r, next);
    }
    for _ in 0..rng.below(4) {
        // Often a clause, so that the assumptions leave some cycles.
        let (x, y) = (pick(rng, &pool), pick(rng, &pool));
        let a = if rng.chance(70) { b.or(x, y) } else { x };
        b.assume(a);
    }
    for _ in 0..3 {
        let bad = pick(rng, &pool);
        b.safety(bad);
    }
    b.build().unwrap()
}

/// The check has only the part of the system that its constraints reach. A part that is missing
/// would refuse a right invariant, a claim that is missing would accept a wrong one: with roots
/// of every kind the verdict and the query are those of the evaluation.
#[test]
fn the_check_follows_the_rule_for_roots_of_every_kind() {
    let mut counts = [0u32; 4];
    for seed in 0..4000 {
        let mut rng = Rng::new(seed);
        let ts = odd_roots(&mut rng);
        let cycles = reached(&ts);
        for _ in 0..3 {
            let mut inv = Invariant::default();
            for _ in 0..[0, 1, 3, 12, 40][rng.below(5) as usize] {
                // Now and then an empty clause or one over the constant.
                let least = u32::from(rng.chance(98));
                let clause: Vec<Lit> = (0..rng.range(least, 3))
                    .map(|_| Lit::new(rng.below(ts.num_nodes()), rng.chance(50)))
                    .collect();
                let one = Invariant {
                    clauses: vec![clause],
                };
                if rng.chance(3) || cycles.iter().all(|v| satisfies(v, &one)) {
                    inv.clauses.extend(one.clauses);
                }
            }
            for k in 0..ts.safety().len() {
                let got = check_invariant(&ts, k as u32, &inv, &BatSolver::new, &Job::default());
                assert_eq!(got, rule(&ts, k, &inv), "seed {seed} property {k} {inv:?}");
                counts[match got {
                    Ok(()) => 0,
                    Err(InvariantError::InitNotIncluded) => 1,
                    Err(InvariantError::NotInductive) => 2,
                    Err(_) => 3,
                }] += 1;
            }
        }
    }
    println!("accepted, refused by query 1, 2, 3: {counts:?}");
    assert!(counts.iter().all(|&c| c > 300), "{counts:?}");
}
