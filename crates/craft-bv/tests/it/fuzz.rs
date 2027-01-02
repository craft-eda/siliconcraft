//! Random small formulas: the answer against all assignments.

use craft_bv::abstraction::{Config, RefineStats};
use craft_bv::eval::eval;
use craft_bv::generate::{Random, random};
use craft_bv::{Answer, Arena, Bv, Op, Options, TermId, solve, solve_with};
use craft_core::rng::{mix, step};
use craft_kernel::Job;
use craft_sat::{BatSolver, Budget};

/// True when some assignment makes all assertions 1.
pub(crate) fn satisfiable(f: &Random) -> bool {
    let widths: Vec<u32> = f.arena.vars().iter().map(|v| v.1).collect();
    let total: u32 = widths.iter().sum();
    (0..1u64 << total).any(|mut n| {
        let vars: Vec<Bv> = widths
            .iter()
            .map(|&w| {
                let v = Bv::from_u64(w, n);
                n >>= w;
                v
            })
            .collect();
        eval(&f.arena, &f.assertions, &vars).iter().all(Bv::is_one)
    })
}

/// Every formula of the seeds against all assignments; the counts of the refinement.
fn agree(options: &Options) -> RefineStats {
    let (mut sat, mut unsat) = (0, 0);
    let mut total = RefineStats::default();
    for seed in 0..6000 {
        // At most 10 bits of variables.
        let f = random(seed, 1 + (seed % 5) as u32, 2, 3 + (seed % 12) as usize);
        let mut s = BatSolver::new();
        let r = solve_with(
            &f.arena,
            &f.assertions,
            &mut s,
            Budget::UNLIMITED,
            &Job::default(),
            options,
        )
        .unwrap_or_else(|e| panic!("seed {seed}: {e:?}"));
        let want = satisfiable(&f);
        match r.answer {
            Answer::Sat(_) => assert!(want, "seed {seed}: sat, but no assignment exists"),
            Answer::Unsat { .. } => assert!(!want, "seed {seed}: unsat, but it has a model"),
            Answer::Unknown => panic!("seed {seed}: no budget was set"),
        }
        if want {
            sat += 1;
        } else {
            unsat += 1;
        }
        let c = r.stats.refined;
        total.abstracted += c.abstracted;
        total.rounds += c.rounds;
        total.lemmas += c.lemmas;
        total.value_insts += c.value_insts;
        total.expanded += c.expanded;
        assert_eq!(
            c.repeated, 0,
            "seed {seed}: a lemma that was added is violated"
        );
    }
    // The generator must reach both answers often, or the test shows little.
    assert!(
        sat > 600 && unsat > 600,
        "{sat} satisfiable, {unsat} unsatisfiable"
    );
    total
}

/// The abstraction from the smallest width that its lemmas allow.
fn small(c: Config) -> Options {
    Options::circuits(Some(Config { min_width: 3, ..c }))
}

#[test]
fn answers_agree_with_all_assignments() {
    assert_eq!(agree(&Options::circuits(None)), RefineStats::default());
}

#[test]
fn answers_agree_when_operators_are_refined_by_lemmas() {
    let c = agree(&small(Config {
        value_divisor: 0,
        ..Config::default()
    }));
    assert!(
        c.abstracted > 500 && c.lemmas > 200 && c.expanded > 100,
        "{c:?}"
    );
}

#[test]
fn answers_agree_when_operators_are_refined_by_values() {
    let c = agree(&small(Config {
        value_divisor: 1,
        ..Config::default()
    }));
    assert!(c.value_insts > 100 && c.expanded > 5, "{c:?}");
}

#[test]
fn answers_agree_with_all_lemmas_in_one_round() {
    let c = agree(&small(Config {
        value_divisor: 1,
        eager: true,
        together: true,
        ..Config::default()
    }));
    assert!(c.lemmas > 200 && c.value_insts > 100, "{c:?}");
}

#[test]
fn answers_agree_when_the_rounds_are_limited() {
    let c = agree(&small(Config {
        value_divisor: 1,
        max_rounds: 1,
        ..Config::default()
    }));
    assert!(c.expanded > 100, "{c:?}");
}

/// Each variable is defined by a term over a few shared terms, so most definitions are in cycles,
/// and the cycles share terms.
#[test]
fn definitions_in_cycles_keep_the_answer() {
    const OPS: [Op; 7] = [
        Op::Udiv,
        Op::Urem,
        Op::Lshr,
        Op::Shl,
        Op::And,
        Op::Mul,
        Op::Xor,
    ];
    let (mut sat, mut unsat) = (0, 0);
    for seed in 0..20_000 {
        let mut s = mix(seed);
        let mut pick = |n: usize| (step(&mut s) % n as u64) as usize;
        let mut a = Arena::default();
        let mut t: Vec<TermId> = (0..4).map(|i| a.var(&format!("v{i}"), 2)).collect();
        for _ in 0..4 + pick(5) {
            let (x, y) = (t[pick(t.len())], t[pick(t.len())]);
            let r = a.intern(OPS[pick(OPS.len())], 2, [x.0, y.0, 0]);
            t.push(if pick(3) == 0 {
                a.intern(Op::Not, 2, [r.0, 0, 0])
            } else {
                r
            });
        }
        let assertions = (0..4)
            .map(|_| {
                let (v, d) = (t[pick(4)], t[4 + pick(t.len() - 4)]);
                a.intern(Op::Eq, 1, [v.0, d.0, 0])
            })
            .collect();
        let f = Random {
            arena: a,
            assertions,
        };
        let want = satisfiable(&f);
        let r = solve(
            &f.arena,
            &f.assertions,
            &mut BatSolver::new(),
            Budget::UNLIMITED,
            &Job::default(),
        );
        let r = r.unwrap_or_else(|e| panic!("seed {seed}: {e:?}"));
        assert_eq!(matches!(r.answer, Answer::Sat(_)), want, "seed {seed}");
        if want { sat += 1 } else { unsat += 1 }
    }
    assert!(
        sat > 2000 && unsat > 200,
        "{sat} satisfiable, {unsat} unsatisfiable"
    );
}
