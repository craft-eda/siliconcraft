//! Formulas with wide products, quotients and remainders, with and without the abstraction.

use craft_bv::abstraction::Config;
use craft_bv::{Answer, Options, Outcome, parse, solve_with};
use craft_kernel::Job;
use craft_sat::{BatSolver, Budget};

fn run(text: &str, options: &Options) -> Outcome {
    let s = parse::parse(&format!("(set-logic QF_BV){text}(check-sat)")).unwrap();
    solve_with(
        &s.arena,
        &s.assertions,
        &mut BatSolver::new(),
        Budget::UNLIMITED,
        &Job::default(),
        options,
    )
    .unwrap()
}

fn refine_from(width: u32) -> Options {
    Options::circuits(Some(Config {
        min_width: width,
        ..Config::default()
    }))
}

fn decided(o: &Outcome) -> bool {
    match o.answer {
        Answer::Sat(_) => true,
        Answer::Unsat { .. } => false,
        Answer::Unknown => panic!("no budget was set"),
    }
}

/// Formulas of a width, each with the answer and the least number of lemmas the proof needs.
fn formulas(w: u32) -> Vec<(String, bool)> {
    let decl = format!(
        "(declare-const a (_ BitVec {w}))(declare-const b (_ BitVec {w}))(declare-const c (_ BitVec {w}))"
    );
    let zero = format!("(_ bv0 {w})");
    let body = |s: &str| format!("{decl}{s}");
    vec![
        // The remainder is below a divisor that is not 0.
        (
            body(&format!(
                "(assert (distinct b {zero}))(assert (bvuge (bvurem a b) b))"
            )),
            false,
        ),
        // The quotient is not above the dividend.
        (
            body(&format!(
                "(assert (distinct b {zero}))(assert (bvugt (bvudiv a b) a))"
            )),
            false,
        ),
        // A quotient of 0 for a divisor that is not 0 means that the dividend is below it.
        (
            body(&format!(
                "(assert (distinct b {zero}))(assert (= (bvudiv a b) {zero}))(assert (bvuge a b))"
            )),
            false,
        ),
        // A product of two odd numbers is odd.
        (
            body(
                "(assert (= ((_ extract 0 0) a) #b1))(assert (= ((_ extract 0 0) b) #b1))(assert (= ((_ extract 0 0) (bvmul a b)) #b0))",
            ),
            false,
        ),
        // A product with a power of 2 is a shift.
        (
            body(&format!(
                "(assert (= b (bvshl (_ bv1 {w}) c)))(assert (distinct (bvmul a b) (bvshl a c)))"
            )),
            false,
        ),
        // A product and a quotient that are both needed in a model.
        (
            body(&format!(
                "(assert (bvugt (bvmul a b) (_ bv1000 {w})))(assert (bvult a (_ bv40 {w})))(assert (bvugt (bvudiv (bvmul a b) a) c))"
            )),
            true,
        ),
        // The dividend of a division is a product plus the remainder.
        (
            body(&format!(
                "(assert (= (bvudiv a b) c))(assert (distinct b {zero}))(assert (bvult (bvurem a b) (bvmul b (bvurem a b))))(assert (bvugt c (_ bv3 {w})))"
            )),
            true,
        ),
    ]
}

#[test]
fn answers_of_wide_formulas_are_the_same_with_and_without_the_abstraction() {
    for w in [8, 12] {
        for (n, (f, want)) in formulas(w).into_iter().enumerate() {
            let plain = run(&f, &Options::circuits(None));
            assert_eq!(decided(&plain), want, "plain, formula {n} at width {w}");
            let refined = run(&f, &refine_from(8));
            assert_eq!(decided(&refined), want, "refined, formula {n} at width {w}");
            assert_eq!(refined.stats.refined.repeated, 0);
        }
    }
}

#[test]
fn a_lemma_decides_what_the_operator_would_cost() {
    // The second and third formula are unsatisfiable by the lemmas alone. The rewriter decides the
    // first one.
    for (n, (f, _)) in formulas(64).into_iter().enumerate().skip(1).take(2) {
        let r = run(&f, &refine_from(33)).stats.refined;
        assert!(r.abstracted >= 1 && r.lemmas >= 1, "formula {n}: {r:?}");
        assert_eq!(r.expanded, 0, "formula {n}: the operator was bit-blasted");
    }
}
