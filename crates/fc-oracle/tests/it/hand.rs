//! Systems with answers worked out by hand.

use fc_oracle::{Limits, LiveVerdict, OracleError, Verdict, check};
use fc_ts::{Init, Lit, Target, Ts, TsBuilder, replay};

fn ts(b: TsBuilder) -> Ts {
    b.build().expect("builds")
}

fn safety(t: &Ts) -> Verdict {
    let mut r = check(t, &Limits::default()).expect("small");
    assert_eq!(r.safety.len(), 1);
    r.safety.remove(0)
}

fn depth(t: &Ts) -> Option<usize> {
    match safety(t) {
        Verdict::Holds => None,
        Verdict::Fails { depth, trace } => {
            assert_eq!(trace.cycles(), depth + 1);
            assert_eq!(replay(t, Target::Safety(0), &trace), Ok(()));
            Some(depth)
        }
    }
}

/// `n` bits counting up from 0, bad at all ones.
fn free_counter(n: u32) -> Ts {
    let mut b = TsBuilder::new(0, n);
    let c: Vec<Lit> = (0..n).map(|r| b.reg(r)).collect();
    let mut carry = Lit::TRUE;
    for (r, &x) in c.iter().enumerate() {
        let s = b.xor(x, carry);
        carry = b.and(x, carry);
        b.set_next(r as u32, s);
    }
    let mut bad = Lit::TRUE;
    for &x in &c {
        bad = b.and(bad, x);
    }
    b.safety(bad);
    ts(b)
}

#[test]
fn counter_fails_at_two_to_the_n_minus_one() {
    for n in 1..=6 {
        assert_eq!(depth(&free_counter(n)), Some((1 << n) - 1), "n = {n}");
    }
}

#[test]
fn depth_zero() {
    let mut b = TsBuilder::new(0, 1);
    let r = b.reg(0);
    b.set_init(0, Init::Free);
    b.set_next(0, r);
    b.safety(r);
    assert_eq!(depth(&ts(b)), Some(0));
    let mut b = TsBuilder::new(0, 0);
    b.safety(Lit::TRUE);
    assert_eq!(depth(&ts(b)), Some(0));
    let mut b = TsBuilder::new(0, 0);
    b.safety(Lit::FALSE);
    assert_eq!(depth(&ts(b)), None);
}

#[test]
fn no_registers() {
    let mut b = TsBuilder::new(2, 0);
    let (x, y) = (b.input(0), b.input(1));
    let a = b.and(x, !y);
    b.safety(a);
    assert_eq!(depth(&ts(b)), Some(0));
    let mut b = TsBuilder::new(1, 0);
    let x = b.input(0);
    let a = b.and(x, !x);
    b.safety(a);
    let t = ts(b);
    assert_eq!(depth(&t), None);
    assert_eq!(check(&t, &Limits::default()).unwrap().reachable_states, 1);
}

#[test]
fn contradictory_assumptions_are_vacuous() {
    let mut b = TsBuilder::new(1, 1);
    let x = b.input(0);
    b.assume(x);
    b.assume(!x);
    b.safety(Lit::TRUE);
    b.justice(&[Lit::TRUE]);
    let r = check(&ts(b), &Limits::default()).unwrap();
    assert!(r.vacuous);
    assert_eq!(r.safety, [Verdict::Holds]);
    assert_eq!(r.liveness, [LiveVerdict::Holds]);
    assert_eq!(
        r.dead_end_states, 1,
        "the initial state has no allowed cycle"
    );
}

#[test]
fn assumptions_that_leave_some_initial_state_are_not_vacuous() {
    // f is free and assumed 0: only the initial state 0 has an allowed cycle; bad = f holds.
    let mut b = TsBuilder::new(0, 1);
    let f = b.reg(0);
    b.set_init(0, Init::Free);
    b.set_next(0, f);
    b.assume(!f);
    b.safety(f);
    let t = ts(b);
    let r = check(&t, &Limits::default()).unwrap();
    assert!(!r.vacuous);
    assert_eq!(r.safety, [Verdict::Holds]);
    assert_eq!(r.dead_end_states, 1, "the initial state f = 1");
}

#[test]
fn a_state_without_an_allowed_successor_ends_every_path() {
    // r goes 0 to 1. The assumption `!r` makes state 1 a dead end. Bad is `r`: it would be true
    // in cycle 1, but cycle 1 is not allowed, so safety holds. Justice {true} needs an infinite
    // path: none, so it holds too.
    let mut b = TsBuilder::new(0, 1);
    let r = b.reg(0);
    b.set_next(0, Lit::TRUE);
    b.assume(!r);
    b.safety(r);
    b.justice(&[Lit::TRUE]);
    let rep = check(&ts(b), &Limits::default()).unwrap();
    assert!(!rep.vacuous);
    assert_eq!(rep.dead_end_states, 1);
    assert_eq!(rep.reachable_states, 2);
    assert_eq!(rep.safety, [Verdict::Holds]);
    assert_eq!(rep.liveness, [LiveVerdict::Holds]);
}

#[test]
fn a_bad_cycle_needs_no_successor() {
    // Same system, but bad is `!r` (true in cycle 0, which is allowed): fails at depth 0 although
    // the only successor state is a dead end.
    let mut b = TsBuilder::new(0, 1);
    let r = b.reg(0);
    b.set_next(0, Lit::TRUE);
    b.assume(!r);
    b.safety(!r);
    assert_eq!(depth(&ts(b)), Some(0));
}

#[test]
fn literal_initial_value_follows_its_register() {
    // a is free, b starts as a: bad = a ^ b never holds, and there are two initial states.
    let mut b = TsBuilder::new(0, 2);
    let (a, bb) = (b.reg(0), b.reg(1));
    b.set_init(0, Init::Free);
    b.set_init(1, Init::Lit(!a));
    b.set_next(0, a);
    b.set_next(1, bb);
    let x = b.xor(a, bb);
    b.safety(x);
    let t = ts(b);
    // b starts as !a: a ^ b is always 1. Fails at depth 0 with a = 0 or 1.
    assert_eq!(depth(&t), Some(0));
    let mut b = TsBuilder::new(0, 2);
    let (a, bb) = (b.reg(0), b.reg(1));
    b.set_init(0, Init::Free);
    b.set_init(1, Init::Lit(a));
    b.set_next(0, a);
    b.set_next(1, bb);
    let x = b.xor(a, bb);
    b.safety(x);
    let t = ts(b);
    assert_eq!(depth(&t), None);
    assert_eq!(check(&t, &Limits::default()).unwrap().reachable_states, 2);
}

fn live(t: &Ts) -> Vec<LiveVerdict> {
    let r = check(t, &Limits::default()).unwrap();
    for (k, v) in r.liveness.iter().enumerate() {
        if let LiveVerdict::Fails { trace } = v {
            assert_eq!(
                replay(t, Target::Justice(k as u32), trace),
                Ok(()),
                "{trace:?}"
            );
            assert!(fc_oracle::is_counterexample(
                t,
                Target::Justice(k as u32),
                trace
            ));
        }
    }
    r.liveness
}

#[test]
fn toggle_fails_with_a_two_cycle_loop() {
    let mut b = TsBuilder::new(0, 1);
    let t = b.reg(0);
    b.set_next(0, !t);
    b.justice(&[t]);
    let t = ts(b);
    let v = live(&t);
    let LiveVerdict::Fails { trace } = &v[0] else {
        panic!("toggle fails")
    };
    assert_eq!(trace.loop_start, Some(0));
    assert_eq!(trace.cycles(), 2);
}

#[test]
fn saturating_counter_is_not_visited_again() {
    // c counts 0 1 2 3 and stays at 3. Justice {c == 0} holds (0 is visited once); {c == 3} fails.
    let mut b = TsBuilder::new(0, 2);
    let (c0, c1) = (b.reg(0), b.reg(1));
    let top = b.and(c0, c1);
    let n0 = b.or(!c0, top);
    let x = b.xor(c1, c0);
    let n1 = b.or(x, top);
    b.set_next(0, n0);
    b.set_next(1, n1);
    let zero = b.and(!c0, !c1);
    b.justice(&[zero]);
    b.justice(&[top]);
    assert_eq!(depth_none_or_fail(&live(&ts(b))), [false, true]);
}

fn depth_none_or_fail(v: &[LiveVerdict]) -> Vec<bool> {
    v.iter()
        .map(|x| matches!(x, LiveVerdict::Fails { .. }))
        .collect()
}

#[test]
fn fairness_decides() {
    // a' = a ^ x from 0. Justice {a}.
    let build = |fair: &dyn Fn(&mut TsBuilder, Lit, Lit)| {
        let mut b = TsBuilder::new(1, 1);
        let (x, a) = (b.input(0), b.reg(0));
        let n = b.xor(a, x);
        b.set_next(0, n);
        b.justice(&[a]);
        fair(&mut b, x, a);
        ts(b)
    };
    // No fairness: a lasso with a = 1 exists (x = 1 once, then x = 0 forever).
    assert_eq!(depth_none_or_fail(&live(&build(&|_, _, _| {}))), [true]);
    // Fairness !x is compatible with it (x = 0 in the loop).
    assert_eq!(
        depth_none_or_fail(&live(&build(&|b, x, _| b.fairness(!x)))),
        [true]
    );
    // Fairness x and justice a together: x = 1 forever toggles a, a is 1 every second cycle.
    assert_eq!(
        depth_none_or_fail(&live(&build(&|b, x, _| b.fairness(x)))),
        [true]
    );
    // Both x and !x are needed infinitely often and a must stay... still a lasso: fails.
    assert_eq!(
        depth_none_or_fail(&live(&build(&|b, x, _| {
            b.fairness(x);
            b.fairness(!x);
        }))),
        [true]
    );
    // A fairness literal that is never true: no fair path, justice holds.
    assert_eq!(
        depth_none_or_fail(&live(&build(&|b, _, _| b.fairness(Lit::FALSE)))),
        [false]
    );
    // x and !x in one literal is false as well.
    assert_eq!(
        depth_none_or_fail(&live(&build(&|b, x, _| {
            let f = b.and(x, !x);
            b.fairness(f);
        }))),
        [false]
    );
}

#[test]
fn fairness_can_rule_out_a_loop() {
    // s sticks at 1 once x is 1 (s' = s | x). Justice {!s} needs s = 0 infinitely often, so x = 0 forever.
    // Fairness {x} needs x = 1 infinitely often: together no fair path, so it holds.
    let build = |with_fair: bool| {
        let mut b = TsBuilder::new(1, 1);
        let (x, s) = (b.input(0), b.reg(0));
        let n = b.or(s, x);
        b.set_next(0, n);
        b.justice(&[!s]);
        if with_fair {
            b.fairness(x);
        }
        ts(b)
    };
    assert_eq!(depth_none_or_fail(&live(&build(false))), [true]);
    assert_eq!(depth_none_or_fail(&live(&build(true))), [false]);
}

#[test]
fn a_justice_set_needs_all_its_literals_in_one_loop() {
    // a toggles; b is stuck at 0 until x. Justice {a, b} needs both true somewhere in the loop: b is 1 after x.
    // Justice {a, !a} is met too: the literals need not be true in the same cycle. A constant false literal is never met.
    let mut b = TsBuilder::new(1, 2);
    let (x, a, bb) = (b.input(0), b.reg(0), b.reg(1));
    b.set_next(0, !a);
    let n = b.or(bb, x);
    b.set_next(1, n);
    b.justice(&[a, bb]);
    b.justice(&[a, !a]);
    b.justice(&[a, Lit::FALSE]);
    assert_eq!(depth_none_or_fail(&live(&ts(b))), [true, true, false]);
}

#[test]
fn an_empty_justice_set_needs_a_fair_infinite_path() {
    let mut b = TsBuilder::new(0, 1);
    let r = b.reg(0);
    b.set_next(0, r);
    b.justice(&[]);
    assert_eq!(depth_none_or_fail(&live(&ts(b))), [true]);
    let mut b = TsBuilder::new(0, 1);
    let r = b.reg(0);
    b.set_next(0, r);
    b.assume(Lit::FALSE);
    b.justice(&[]);
    assert_eq!(depth_none_or_fail(&live(&ts(b))), [false]);
}

#[test]
fn over_the_limits_is_an_error_not_an_answer() {
    let big = TsBuilder::new(0, 17);
    assert_eq!(
        check(&ts(big), &Limits::default()).unwrap_err(),
        OracleError::TooManyStateBits { bits: 17, max: 16 }
    );
    let big = TsBuilder::new(11, 0);
    assert_eq!(
        check(&ts(big), &Limits::default()).unwrap_err(),
        OracleError::TooManyInputBits { bits: 11, max: 10 }
    );
    let mut b = TsBuilder::new(4, 4);
    b.justice(&[Lit::TRUE]);
    let t = ts(b);
    let small = Limits {
        max_edges: 100,
        ..Limits::default()
    };
    assert_eq!(
        check(&t, &small).unwrap_err(),
        OracleError::TooManyEdges {
            edges: 256,
            max: 100
        }
    );
    assert!(check(&t, &Limits::default()).is_ok());
    let mut b = TsBuilder::new(0, 1);
    for _ in 0..129 {
        b.fairness(Lit::TRUE);
    }
    b.justice(&[]);
    assert_eq!(
        check(&ts(b), &Limits::default()).unwrap_err(),
        OracleError::TooManyLiveLits { lits: 129 }
    );
    // The limit is on the registers and inputs as given, so the boundary is accepted.
    assert!(check(&ts(TsBuilder::new(10, 16)), &Limits::default()).is_ok());
}

#[test]
fn a_lasso_beside_an_unrelated_counter_closes_on_the_cone() {
    // r toggles and is the justice property; a 3-bit counter beside it never repeats a state
    // within 8 cycles and is read by nothing. The loop r: 0 1 0 has a period of 2 but the whole
    // state is not repeated after 2 cycles. It closes on the cone only.
    let mut b = TsBuilder::new(0, 4);
    let r = b.reg(0);
    b.set_next(0, !r);
    let c: Vec<Lit> = (1..4).map(|i| b.reg(i)).collect();
    let mut carry = Lit::TRUE;
    for (i, &x) in c.iter().enumerate() {
        let n = b.xor(x, carry);
        carry = b.and(x, carry);
        b.set_next(1 + i as u32, n);
    }
    b.justice(&[r]);
    let t = ts(b);
    // The search proves the failure; its loop is over the whole state.
    assert!(matches!(live(&t).as_slice(), [LiveVerdict::Fails { .. }]));
    // A loop of two cycles on the register of the cone: both checkers take it, although the
    // counter beside it is in another state after two cycles.
    let trace = fc_ts::Trace {
        reg_ids: vec![0],
        init: vec![false],
        input_ids: vec![],
        inputs: vec![vec![], vec![]],
        loop_start: Some(0),
    };
    assert_eq!(replay(&t, Target::Justice(0), &trace), Ok(()));
    assert!(fc_oracle::is_counterexample(&t, Target::Justice(0), &trace));
    let full = trace.extend(&t);
    assert_eq!(full.reg_ids, [0, 1, 2, 3]);
    assert_eq!(replay(&t, Target::Justice(0), &full), Ok(()));
    assert!(fc_oracle::is_counterexample(&t, Target::Justice(0), &full));
}

#[test]
fn a_register_of_the_cone_that_does_not_close_is_refused_by_both_checkers() {
    // A 2-bit counter is the justice property (its high bit); a loop of two cycles from 0 does
    // not close because the counter needs four.
    let mut b = TsBuilder::new(0, 2);
    let (lo, hi) = (b.reg(0), b.reg(1));
    b.set_next(0, !lo);
    let n = b.xor(hi, lo);
    b.set_next(1, n);
    b.justice(&[hi]);
    let t = ts(b);
    let bad = fc_ts::Trace::full(vec![false, false], vec![vec![], vec![]], Some(0));
    assert_eq!(
        replay(&t, Target::Justice(0), &bad),
        Err(fc_ts::ReplayError::LoopNotClosed)
    );
    assert!(!fc_oracle::is_counterexample(&t, Target::Justice(0), &bad));
}

#[test]
fn a_trace_that_leaves_out_a_register_of_the_cone_is_refused_by_both_checkers() {
    let mut b = TsBuilder::new(0, 2);
    let (x, y) = (b.reg(0), b.reg(1));
    b.set_init(0, Init::One);
    b.set_init(1, Init::One);
    b.set_next(0, x);
    b.set_next(1, y);
    let both = b.and(x, y);
    b.safety(both);
    let t = ts(b);
    let ok = fc_ts::Trace::full(vec![true, true], vec![vec![]], None);
    assert_eq!(replay(&t, Target::Safety(0), &ok), Ok(()));
    assert!(fc_oracle::is_counterexample(&t, Target::Safety(0), &ok));
    let mut short = ok.clone();
    short.reg_ids.pop();
    short.init.pop();
    assert_eq!(
        replay(&t, Target::Safety(0), &short),
        Err(fc_ts::ReplayError::MissingReg { reg: 1 })
    );
    assert!(!fc_oracle::is_counterexample(&t, Target::Safety(0), &short));
}

#[test]
fn the_search_never_takes_more_than_the_hard_caps_whatever_the_limits_say() {
    // 32 inputs: `1u32 << 32` would wrap to 1 and the search would try one input vector.
    let mut b = TsBuilder::new(32, 0);
    let x = b.input(31);
    b.safety(x);
    let t = ts(b);
    let wide = Limits {
        max_state_bits: 64,
        max_input_bits: 64,
        max_edges: u64::MAX,
    };
    assert!(matches!(
        check(&t, &wide),
        Err(OracleError::TooManyInputBits { bits: 32, .. })
    ));
    let mut b = TsBuilder::new(0, 40);
    b.safety(Lit::FALSE);
    let t = ts(b);
    assert!(matches!(
        check(&t, &wide),
        Err(OracleError::TooManyStateBits { bits: 40, .. })
    ));
}

#[test]
fn the_checker_refuses_more_than_31_inputs_and_registers() {
    let mut b = TsBuilder::new(32, 0);
    let x = b.input(0);
    b.safety(x);
    let t = ts(b);
    let mut row = vec![false; 32];
    row[0] = true;
    let trace = fc_ts::Trace::full(vec![], vec![row], None);
    assert_eq!(replay(&t, Target::Safety(0), &trace), Ok(()));
    assert!(!fc_oracle::is_counterexample(&t, Target::Safety(0), &trace));
}
