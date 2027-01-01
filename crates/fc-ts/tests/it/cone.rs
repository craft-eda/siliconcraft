//! The cone of influence.

use crate::systems::build;
use fc_ts::{Cone, Init, Roots, TsBuilder};

/// inputs i0 i1 i2, registers r0 r1 r2 r3; r0' = r1 & i0, r1' = i1, r2' = i2 ^ r3, r3' = r3.
/// Safety 0 is r0, safety 1 is r2. Justice 0 is {r1}; fairness is i2.
fn system(assume_r2: bool, lit_init: bool) -> fc_ts::Ts {
    let mut b = TsBuilder::new(3, 4);
    let (i0, i1, i2) = (b.input(0), b.input(1), b.input(2));
    let (r0, r1, r2, r3) = (b.reg(0), b.reg(1), b.reg(2), b.reg(3));
    let a = b.and(r1, i0);
    b.set_next(0, a);
    b.set_next(1, i1);
    let x = b.xor(i2, r3);
    b.set_next(2, x);
    b.set_next(3, r3);
    b.safety(r0);
    b.safety(r2);
    b.justice(&[r1]);
    b.fairness(i2);
    if assume_r2 {
        b.assume(!r2);
    }
    if lit_init {
        b.set_init(1, Init::Free);
        b.set_init(0, Init::Lit(r1));
    }
    build(b)
}

#[test]
fn safety_cone_follows_next_state_functions() {
    let ts = system(false, false);
    let c = Cone::of(
        &ts,
        &Roots {
            safety: vec![0],
            justice: vec![],
        },
    )
    .unwrap();
    // inputs i0 i1 are nodes 1 2; registers r0 r1 are nodes 4 5.
    assert_eq!(c.inputs(), &[1, 2]);
    assert_eq!(c.regs(), &[4, 5]);
    assert_eq!(c.ands().len(), 1);
    assert_eq!(c.nodes().len(), 5);
    assert_eq!(c.local(5), Some(3));
    assert_eq!(c.local_reg(5), Some(1));
    assert_eq!(c.local_input(2), Some(1));
    assert_eq!(c.local_and(c.ands()[0]), Some(0));
    assert_eq!(c.local(3), None, "input i2 is outside");
    assert_eq!(c.local_reg(6), None, "r2 is outside");
}

#[test]
fn the_registers_of_the_assumptions_are_in_the_cone() {
    let ts = system(true, false);
    let c = Cone::of(
        &ts,
        &Roots {
            safety: vec![0],
            justice: vec![],
        },
    )
    .unwrap();
    // The assumption reads r2, whose next state reads i2 and r3.
    assert_eq!(c.regs(), &[4, 5, 6, 7]);
    assert_eq!(c.inputs(), &[1, 2, 3]);
}

#[test]
fn fairness_comes_with_justice_only() {
    let ts = system(false, false);
    let s = Cone::of(
        &ts,
        &Roots {
            safety: vec![],
            justice: vec![],
        },
    )
    .unwrap();
    assert!(s.nodes().is_empty());
    let j = Cone::of(
        &ts,
        &Roots {
            safety: vec![],
            justice: vec![0],
        },
    )
    .unwrap();
    assert!(j.inputs().contains(&3), "fairness literal i2");
    assert_eq!(j.regs(), &[5], "justice literal r1 and its next state i1");
}

#[test]
fn an_initial_literal_is_in_the_cone() {
    let ts = system(false, true);
    let c = Cone::of(
        &ts,
        &Roots {
            safety: vec![0],
            justice: vec![],
        },
    )
    .unwrap();
    assert_eq!(c.regs(), &[4, 5]);
    // r1 is read by the initial literal of r0 and by r0's next function.
    let mut b = TsBuilder::new(0, 2);
    let (r0, r1) = (b.reg(0), b.reg(1));
    b.set_init(1, Init::Free);
    b.set_init(0, Init::Lit(r1));
    b.set_next(0, r0);
    b.safety(r0);
    let ts = build(b);
    let c = Cone::of(
        &ts,
        &Roots {
            safety: vec![0],
            justice: vec![],
        },
    )
    .unwrap();
    assert_eq!(c.regs(), &[1, 2]);
}

#[test]
fn unknown_property_is_a_diagnostic() {
    let ts = system(false, false);
    let e = Cone::of(
        &ts,
        &Roots {
            safety: vec![2],
            justice: vec![],
        },
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "FCT0010");
    let e = Cone::of(
        &ts,
        &Roots {
            safety: vec![],
            justice: vec![1],
        },
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "FCT0010");
}

#[test]
fn cost_follows_the_cone_not_the_design() {
    // A long chain of unrelated logic next to one small property.
    let mut b = TsBuilder::new(2, 2);
    let (i0, i1) = (b.input(0), b.input(1));
    let (r0, r1) = (b.reg(0), b.reg(1));
    let mut acc = i1;
    for _ in 0..200_000 {
        acc = b.and(acc, r1);
    }
    b.set_next(1, acc);
    let n = b.and(r0, i0);
    b.set_next(0, n);
    b.safety(r0);
    let ts = build(b);
    assert!(ts.num_nodes() > 200_000);
    let c = Cone::of(
        &ts,
        &Roots {
            safety: vec![0],
            justice: vec![],
        },
    )
    .unwrap();
    assert_eq!(c.examined(), 3, "r0, its AND and i0");
    assert_eq!(c.nodes().len(), 3);
}
