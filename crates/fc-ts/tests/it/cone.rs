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
    assert_eq!(c.input_nodes(), &[1, 2]);
    assert_eq!(c.reg_nodes(), &[4, 5]);
    assert_eq!(c.and_nodes().len(), 1);
    assert_eq!(c.nodes().len(), 5);
    assert_eq!(c.local(5), Some(3));
    assert_eq!(
        c.reg_indices().collect::<Vec<_>>(),
        [0, 1],
        "register indices, not node ids"
    );
    assert_eq!(c.input_indices().collect::<Vec<_>>(), [0, 1]);
    assert_eq!(c.local(c.and_nodes()[0]), Some(4));
    assert_eq!(c.local(3), None, "input i2 is outside");
    assert_eq!(c.local(6), None, "r2 is outside");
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
    assert_eq!(c.reg_nodes(), &[4, 5, 6, 7]);
    assert_eq!(c.input_nodes(), &[1, 2, 3]);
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
    assert!(j.input_nodes().contains(&3), "fairness literal i2");
    assert_eq!(
        j.reg_nodes(),
        &[5],
        "justice literal r1 and its next state i1"
    );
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
    assert_eq!(c.reg_nodes(), &[4, 5]);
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
    assert_eq!(c.reg_nodes(), &[1, 2]);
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

#[test]
fn the_work_space_answers_for_its_last_cone_in_constant_time() {
    let ts = system(true, false);
    let mut w = fc_ts::ConeWork::new(&ts);
    let a = w
        .cone(
            &ts,
            &Roots {
                safety: vec![0],
                justice: vec![],
            },
        )
        .unwrap();
    for n in 0..ts.num_nodes() {
        assert_eq!(w.local(n), a.local(n), "node {n}");
    }
    // A second cone replaces the first, with nothing left over from it.
    let b = w
        .cone(
            &ts,
            &Roots {
                safety: vec![],
                justice: vec![0],
            },
        )
        .unwrap();
    assert_ne!(a, b);
    for n in 0..ts.num_nodes() {
        assert_eq!(w.local(n), b.local(n), "node {n}");
    }
    // The same cone again is the same cone, and it equals one made with a fresh work space.
    let again = w
        .cone(
            &ts,
            &Roots {
                safety: vec![0],
                justice: vec![],
            },
        )
        .unwrap();
    assert_eq!(again, a);
    assert_eq!(
        fc_ts::Cone::of(
            &ts,
            &Roots {
                safety: vec![0],
                justice: vec![]
            }
        )
        .unwrap(),
        a
    );
}

#[test]
fn a_large_cone_and_a_small_one_list_the_same_nodes() {
    // The scan of the stamps (cone above a sixteenth of the design) and the sort give one list.
    let mut b = TsBuilder::new(1, 1);
    let mut acc = b.input(0);
    let r = b.reg(0);
    for _ in 0..40 {
        acc = b.and(acc, r);
    }
    b.set_next(0, acc);
    b.safety(r);
    let big = build(b);
    let c = Cone::of(
        &big,
        &Roots {
            safety: vec![0],
            justice: vec![],
        },
    )
    .unwrap();
    assert_eq!(c.len(), 42);
    assert!(c.nodes().windows(2).all(|w| w[0] < w[1]));
    assert_eq!(c.input_nodes(), &[1]);
    assert_eq!(c.reg_nodes(), &[2]);
    assert_eq!(c.and_nodes().len(), 40);
    // Many unrelated nodes around a small cone: the sort path.
    let mut b = TsBuilder::new(2, 2);
    let (i0, i1) = (b.input(0), b.input(1));
    let (r0, r1) = (b.reg(0), b.reg(1));
    let mut acc = i1;
    for _ in 0..500 {
        acc = b.and(acc, r1);
    }
    b.set_next(1, acc);
    let n = b.and(r0, i0);
    b.set_next(0, n);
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
    assert_eq!(c.nodes(), &[1, 3, 505]);
}

#[test]
fn the_assumption_cone_is_computed_once_and_used_by_every_cone() {
    let ts = system(true, false);
    let mut w = fc_ts::ConeWork::new(&ts);
    // Two properties that read different registers both carry the registers of the assumption.
    let a = w
        .cone(
            &ts,
            &Roots {
                safety: vec![0],
                justice: vec![],
            },
        )
        .unwrap();
    let b = w
        .cone(
            &ts,
            &Roots {
                safety: vec![1],
                justice: vec![],
            },
        )
        .unwrap();
    for c in [&a, &b] {
        assert!(c.reg_nodes().contains(&6), "r2 is read by the assumption");
    }
    assert_eq!(a.examined(), a.len());
}

/// A measurement, not a test: `cargo nextest run -p fc-ts --run-ignored only --no-capture`.
/// 1,000,000 nodes, twenty properties, one assumption.
#[test]
#[ignore = "a measurement"]
#[allow(
    clippy::disallowed_methods,
    reason = "a wall-clock measurement, not a test"
)]
fn measure_the_cone_of_a_million_nodes() {
    use std::time::Instant;
    let n = 1_000_000u32;
    let mut b = TsBuilder::new(1, 1);
    let mut pool = vec![b.input(0), b.reg(0)];
    let mut x = 5u64;
    for k in 0..n {
        x = x
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        let p = pool[(x >> 33) as usize % pool.len()];
        let q = pool[pool.len() - 1];
        let g = b.and(q.not_if(k & 1 == 1), p);
        pool.push(g);
    }
    let last = *pool.last().unwrap();
    b.set_next(0, last);
    let r0 = b.reg(0);
    b.assume(r0);
    for _ in 0..20 {
        b.safety(r0);
    }
    let ts = build(b);
    let mut w = fc_ts::ConeWork::new(&ts);
    let t = Instant::now();
    let c = w
        .cone(
            &ts,
            &Roots {
                safety: vec![0],
                justice: vec![],
            },
        )
        .unwrap();
    println!(
        "first cone ({} nodes, assumption cone included): {:?}",
        c.len(),
        t.elapsed()
    );
    let t = Instant::now();
    for k in 1..20 {
        w.cone(
            &ts,
            &Roots {
                safety: vec![k],
                justice: vec![],
            },
        )
        .unwrap();
    }
    println!("later cones: {:?} each", t.elapsed() / 19);
    let t = Instant::now();
    Cone::of(
        &ts,
        &Roots {
            safety: vec![0],
            justice: vec![],
        },
    )
    .unwrap();
    println!("Cone::of with a new work space: {:?}", t.elapsed());
    let t = Instant::now();
    let mut seen = vec![false; ts.num_nodes() as usize];
    let mut st = vec![last.node()];
    let mut cnt = 0;
    while let Some(x) = st.pop() {
        if seen[x as usize] {
            continue;
        }
        seen[x as usize] = true;
        cnt += 1;
        if let Some(f) = ts.and_fanins(x) {
            st.push(f[0].node());
            st.push(f[1].node());
        }
    }
    println!(
        "dense mark walk, no list, no sort: {:?} ({cnt} nodes)",
        t.elapsed()
    );
}
