//! Mutation controls of the run: a seeded fault in the x rules must change the verdict.
#![allow(clippy::unwrap_used, reason = "test code")]

use crate::common;

use common::{IFX, job, runner};
use sc_equiv::model::rules::{Mutation, Rules};
use sc_equiv::run::run_frontend_with_rules;
use sc_equiv::testing::CountingMeter;
use sc_equiv::verdict::RunStatus;

/// `if (1'bx) y = a; else y = b;` against `y = a`: gold is x where `a` and `b` differ, so the
/// exact rules compare only the states with `a == b`. A fault that takes the else branch makes
/// gold `b` and the difference shows.
#[test]
fn if_on_x_takes_else_fails_a_run() {
    let status = |rules: &Rules| {
        let d = tempfile::tempdir().unwrap();
        let r = run_frontend_with_rules(
            &job(d.path(), "run_ifx", IFX),
            &runner(d.path(), "accept"),
            &CountingMeter::new(u64::MAX),
            rules,
        );
        (r.verdict.status(), r.diagnostics)
    };
    let (s, d) = status(&Rules::exact());
    assert_eq!(s, RunStatus::Equivalent, "{d:?}");
    let (s, d) = status(&Rules::mutated(Mutation::IfOnXTakesElse));
    assert_ne!(s, RunStatus::Equivalent, "{d:?}");
    assert_eq!(s, RunStatus::Different, "{d:?}");
}
