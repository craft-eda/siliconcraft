//! Systems of our own shape: deep counterexamples, deep induction, inputs in the bad literal,
//! initial values that are free or a literal, assumptions in the lift.

use fc_ic3::{Config, Fault, Ic3Error};
use fc_ts::{Init, Lit, Outcome, Proof, Ts, TsBuilder};

use crate::common::{agree, cfg, run};

fn build(b: TsBuilder) -> Ts {
    b.build().expect("a valid system")
}

/// An n-bit counter from zero; `enable` gives it an input that lets it count.
fn counter(n: u32, enable: bool) -> (TsBuilder, Vec<Lit>) {
    let mut b = TsBuilder::new(u32::from(enable), n);
    let bits: Vec<Lit> = (0..n).map(|i| b.reg(i)).collect();
    let mut carry = if enable { b.input(0) } else { Lit::TRUE };
    for (i, &bit) in bits.iter().enumerate() {
        let next = b.xor(bit, carry);
        b.set_next(i as u32, next);
        carry = b.and(bit, carry);
    }
    (b, bits)
}

fn equals(b: &mut TsBuilder, bits: &[Lit], value: u32) -> Lit {
    let mut all = Lit::TRUE;
    for (i, &bit) in bits.iter().enumerate() {
        let want = if value >> i & 1 == 1 { bit } else { !bit };
        all = b.and(all, want);
    }
    all
}

#[test]
fn a_deep_counterexample() {
    let (mut b, bits) = counter(5, false);
    let bad = equals(&mut b, &bits, 31);
    b.safety(bad);
    let ts = build(b);
    assert_eq!(agree(&ts, 0, &cfg()), Ok(false));
}

#[test]
fn the_counterexample_is_as_short_as_the_oracle_says_with_an_input() {
    let (mut b, bits) = counter(4, true);
    let bad = equals(&mut b, &bits, 13);
    b.safety(bad);
    let ts = build(b);
    assert_eq!(agree(&ts, 0, &cfg()), Ok(false));
}

#[test]
fn deep_induction_a_saturating_counter() {
    // Counts to 9 and stays: 12 is not reached, and the proof needs a bound on the value.
    let mut b = TsBuilder::new(0, 4);
    let bits: Vec<Lit> = (0..4).map(|i| b.reg(i)).collect();
    let at9 = equals(&mut b, &bits, 9);
    let mut carry = Lit::TRUE;
    for (i, &bit) in bits.iter().enumerate() {
        let inc = b.xor(bit, carry);
        carry = b.and(bit, carry);
        let next = b.mux(at9, bit, inc);
        b.set_next(i as u32, next);
    }
    let bad = equals(&mut b, &bits, 12);
    b.safety(bad);
    let ts = build(b);
    assert_eq!(agree(&ts, 0, &cfg()), Ok(true));
    let (out, rep) = run(&ts, &cfg()).unwrap();
    let Outcome::Holds(Proof::Invariant(inv)) = out else {
        panic!("holds with an invariant");
    };
    assert!(!inv.clauses.is_empty());
    assert!(rep.frames >= 3, "needs several frames: {rep:?}");
}

#[test]
fn bad_depends_on_an_input_and_holds() {
    let mut b = TsBuilder::new(1, 1);
    let r = b.reg(0);
    let i = b.input(0);
    b.set_next(0, r);
    let bad = b.and(i, r);
    b.safety(bad);
    let ts = build(b);
    assert_eq!(agree(&ts, 0, &cfg()), Ok(true));
}

#[test]
fn bad_depends_on_two_inputs_at_cycle_zero() {
    let mut b = TsBuilder::new(2, 0);
    let (i, j) = (b.input(0), b.input(1));
    let bad = b.and(i, j);
    b.safety(bad);
    let ts = build(b);
    let (out, _) = run(&ts, &cfg()).unwrap();
    let Outcome::Fails(t) = out else {
        panic!("fails")
    };
    assert_eq!(t.cycles(), 1);
    assert_eq!(t.input_ids, vec![0, 1]);
    assert_eq!(t.inputs[0], vec![true, true]);
}

#[test]
fn bad_at_step_zero_from_the_initial_value() {
    let mut b = TsBuilder::new(0, 1);
    let r = b.reg(0);
    b.set_init(0, Init::One);
    b.set_next(0, r);
    b.safety(r);
    let ts = build(b);
    assert_eq!(agree(&ts, 0, &cfg()), Ok(false));
}

#[test]
fn a_free_initial_value_is_both_values() {
    // The register is free and stays: bad when it is 1.
    let mut b = TsBuilder::new(0, 1);
    let r = b.reg(0);
    b.set_init(0, Init::Free);
    b.set_next(0, r);
    b.safety(r);
    let ts = build(b);
    assert_eq!(agree(&ts, 0, &cfg()), Ok(false));
    // With the assumption that it is 0 it holds: the initial state with 1 is not allowed.
    let mut b = TsBuilder::new(0, 1);
    let r = b.reg(0);
    b.set_init(0, Init::Free);
    b.set_next(0, r);
    b.assume(!r);
    b.safety(r);
    let ts = build(b);
    assert_eq!(agree(&ts, 0, &cfg()), Ok(true));
}

#[test]
fn an_initial_value_that_is_a_literal() {
    // r1 starts as r0, and r0 is free. Both stay. bad = r0 != r1 holds; flip r1 and it fails.
    for flip in [false, true] {
        let mut b = TsBuilder::new(0, 2);
        let (r0, r1) = (b.reg(0), b.reg(1));
        b.set_init(0, Init::Free);
        b.set_init(1, Init::Lit(r0));
        b.set_next(0, r0);
        b.set_next(1, if flip { !r1 } else { r1 });
        let bad = b.xor(r0, r1);
        b.safety(bad);
        let ts = build(b);
        assert_eq!(agree(&ts, 0, &cfg()), Ok(!flip), "flip {flip}");
    }
}

#[test]
fn a_literal_initial_value_in_the_generalisation() {
    // The lemma "r1 = r0" has no initial state in its cube, but a cube of one register has.
    // Three registers: r2 is a copy of r1 one cycle late, and starts as r0.
    let mut b = TsBuilder::new(0, 3);
    let (r0, r1, r2) = (b.reg(0), b.reg(1), b.reg(2));
    b.set_init(0, Init::Free);
    b.set_init(1, Init::Lit(r0));
    b.set_init(2, Init::Lit(r0));
    b.set_next(0, r0);
    b.set_next(1, r1);
    b.set_next(2, r1);
    let d1 = b.xor(r0, r1);
    let d2 = b.xor(r1, r2);
    let bad = b.or(d1, d2);
    b.safety(bad);
    let ts = build(b);
    assert_eq!(agree(&ts, 0, &cfg()), Ok(true));
}

#[test]
fn no_allowed_initial_state_everything_holds() {
    let mut b = TsBuilder::new(0, 1);
    let r = b.reg(0);
    b.set_next(0, r);
    b.assume(Lit::FALSE);
    b.safety(r);
    let ts = build(b);
    assert_eq!(agree(&ts, 0, &cfg()), Ok(true));
}

#[test]
fn the_assumption_stops_the_counter() {
    let (mut b, bits) = counter(3, true);
    let i = b.input(0);
    b.assume(!i);
    let bad = equals(&mut b, &bits, 5);
    b.safety(bad);
    let ts = build(b);
    assert_eq!(agree(&ts, 0, &cfg()), Ok(true));
}

#[test]
fn constant_bad_literals() {
    let mut b = TsBuilder::new(0, 1);
    b.safety(Lit::FALSE);
    b.safety(Lit::TRUE);
    let ts = build(b);
    assert_eq!(agree(&ts, 0, &cfg()), Ok(true));
    assert_eq!(agree(&ts, 1, &cfg()), Ok(false));
}

#[test]
fn the_property_is_chosen_by_index() {
    let (mut b, bits) = counter(3, false);
    let near = equals(&mut b, &bits, 2);
    let far = equals(&mut b, &bits, 7);
    b.safety(near);
    b.safety(far);
    let ts = build(b);
    let (o0, _) = run(
        &ts,
        &Config {
            property: 0,
            ..cfg()
        },
    )
    .unwrap();
    let (o1, _) = run(
        &ts,
        &Config {
            property: 1,
            ..cfg()
        },
    )
    .unwrap();
    let (Outcome::Fails(t0), Outcome::Fails(t1)) = (o0, o1) else {
        panic!("both fail");
    };
    assert_eq!((t0.cycles(), t1.cycles()), (3, 8));
    let e = run(
        &ts,
        &Config {
            property: 2,
            ..cfg()
        },
    )
    .unwrap_err();
    assert!(matches!(e, Ic3Error::BadInput(_)));
}

#[test]
fn registers_outside_the_cone_still_give_a_full_trace() {
    // Register 1 is not in the cone of the property and starts as 1; register 2 is free.
    let mut b = TsBuilder::new(1, 3);
    let (r0, r1, r2) = (b.reg(0), b.reg(1), b.reg(2));
    let i = b.input(0);
    b.set_next(0, i);
    b.set_init(1, Init::One);
    b.set_next(1, r1);
    b.set_init(2, Init::Free);
    b.set_next(2, r2);
    b.safety(r0);
    let ts = build(b);
    let (out, _) = run(&ts, &cfg()).unwrap();
    let Outcome::Fails(t) = out else {
        panic!("fails")
    };
    // The trace lists the cone (register 0, input 0); `extend` gives the rest allowed values.
    assert_eq!(t.reg_ids, vec![0]);
    assert_eq!(t.input_ids, vec![0]);
    let full = t.extend(&ts);
    assert_eq!(full.init, vec![false, true, false]);
    assert_eq!(fc_ts::replay(&ts, fc_ts::Target::Safety(0), &full), Ok(()));
}

/// The register `q` must be 1 in every allowed cycle, and it becomes 0 after one cycle, so no
/// path has two cycles. `p` is 1 from the second cycle on: bad only in a cycle that is not
/// allowed, so the property holds. A lift that forgets the assumption drops `q` from the
/// state, and the counterexample that follows is not one.
fn lift_needs_the_assumption() -> Ts {
    let mut b = TsBuilder::new(0, 2);
    let (p, q) = (b.reg(0), b.reg(1));
    b.set_init(0, Init::Zero);
    b.set_next(0, Lit::TRUE);
    b.set_init(1, Init::Free);
    b.set_next(1, Lit::FALSE);
    b.assume(q);
    b.safety(p);
    build(b)
}

#[test]
fn the_lift_keeps_the_assumptions() {
    let ts = lift_needs_the_assumption();
    assert_eq!(agree(&ts, 0, &cfg()), Ok(true));
}

#[test]
fn a_lift_that_drops_the_assumptions_is_caught_by_the_replay() {
    let ts = lift_needs_the_assumption();
    let bad = Config {
        self_check: false,
        fault: Some(Fault::LiftIgnoresAssumptions),
        ..Config::default()
    };
    let e = run(&ts, &bad).unwrap_err();
    assert!(matches!(e, Ic3Error::TraceRejected(_)), "{e}");
}

#[test]
fn a_lift_that_drops_the_assumptions_is_caught_by_the_self_check() {
    let ts = lift_needs_the_assumption();
    let bad = Config {
        fault: Some(Fault::LiftIgnoresAssumptions),
        ..cfg()
    };
    let caught = std::panic::catch_unwind(|| run(&ts, &bad).is_err());
    assert!(caught.is_err(), "the self-check of the lift must panic");
}

/// For the comparison by hand with rIC3: writes models to `$FC_IC3_MODELS`.
#[test]
#[ignore = "writes files for a comparison by hand"]
fn write_models_for_the_comparison() {
    let Ok(dir) = std::env::var("FC_IC3_MODELS") else {
        return;
    };
    let mut models: Vec<(String, Ts)> = Vec::new();
    let (mut b, bits) = counter(7, false);
    let bad = equals(&mut b, &bits, 127);
    b.safety(bad);
    models.push(("counter7_fails.aag".into(), build(b)));
    let mut b = TsBuilder::new(0, 6);
    let bits: Vec<Lit> = (0..6).map(|i| b.reg(i)).collect();
    let at40 = equals(&mut b, &bits, 40);
    let mut carry = Lit::TRUE;
    for (i, &bit) in bits.iter().enumerate() {
        let inc = b.xor(bit, carry);
        carry = b.and(bit, carry);
        let next = b.mux(at40, bit, inc);
        b.set_next(i as u32, next);
    }
    let bad = equals(&mut b, &bits, 50);
    b.safety(bad);
    models.push(("saturating6_holds.aag".into(), build(b)));
    for seed in [2_u64, 7, 11, 40, 91] {
        let g = fc_oracle::generate(seed);
        if !g.ts.safety().is_empty() && g.ts.init_is_cube() {
            models.push((format!("gen{seed}.aag"), g.ts));
        }
    }
    for (name, t) in models {
        let aig = t.to_aig().unwrap();
        let bytes = sc_aiger::write(&aig, sc_aiger::Format::Ascii).unwrap();
        std::fs::write(std::path::Path::new(&dir).join(name), bytes).unwrap();
    }
}
