//! The forward phase of the gain mapper (`map/gain.rs`, Hu et al., DAC 2003, section 3.1):
//! EQ5 with EQ6 by hand, a 3-leaf match against a hand-made combined front, dominance, buffer
//! and inverter solutions only when non-inferior, ties, the cut-match adapter, bad input and
//! identical fronts at any thread count.

#![allow(
    clippy::unwrap_used,
    clippy::float_cmp,
    reason = "tests; the numbers are chosen so that the arithmetic is exact"
)]

use sc_core::id::LibCellId;
use sc_synth::map::gain::{
    ClassIndex, Drive, Fronts, GainError, GainMatch, GainNode, Leaf, Origin, forward,
};
use sc_synth::matchlib::Match;
use sc_synth::matchlib::gain::{GainCell, GainClass, GainLib, Spread};

/// A class with members `(cell, C_IN)` and a gain, so `C_L = gain * C_IN`.
fn class(inputs: u8, bits: u64, delay: f64, gain: f64, members: &[(u32, f64)]) -> GainClass {
    let c_in_ff: Vec<f64> = members.iter().map(|m| m.1).collect();
    GainClass {
        inputs,
        bits,
        footprint: None,
        e: 1.0,
        p: 1.0,
        gain,
        delay_ps: delay,
        members: members
            .iter()
            .map(|&(c, cap)| GainCell {
                cell: LibCellId::new(c),
                e: 1.0,
                p: 1.0,
                c_in_ff: cap,
            })
            .collect(),
        c_l_ff: c_in_ff.iter().map(|c| c * gain).collect(),
        c_in_ff,
        spread: Spread {
            e_min: 1.0,
            e_max: 1.0,
            p_min: 1.0,
            p_max: 1.0,
        },
    }
}

fn lib(classes: Vec<GainClass>) -> GainLib {
    GainLib {
        global_gain: 4.0,
        target_slew_ps: 10.0,
        e_inv: 1.0,
        classes,
        notes: Vec::new(),
    }
}

fn pi(arrival: f64, load: f64) -> GainNode {
    GainNode {
        inputs: [
            Some(Drive {
                arrival_ps: arrival,
                max_load_ff: load,
            }),
            None,
        ],
        matches: Vec::new(),
    }
}

fn leaf(node: u32) -> Leaf {
    Leaf { node, phase: 0 }
}

fn gate(class: u32, leaves: &[u32]) -> GainMatch {
    GainMatch {
        class,
        phase: 0,
        leaves: leaves.iter().map(|&n| leaf(n)).collect(),
    }
}

fn node(matches: Vec<GainMatch>) -> GainNode {
    GainNode {
        inputs: [None, None],
        matches,
    }
}

fn dl(f: &Fronts, n: u32, p: u8) -> Vec<(f64, f64)> {
    f.front(n, p).iter().map(|s| (s.d_ps, s.l_ff)).collect()
}

/// NAND2: delay 15, `C_IN` 1 and 2, `C_L` 3 and 6.
fn nand2() -> GainClass {
    class(2, 0b0111, 15.0, 3.0, &[(10, 1.0), (11, 2.0)])
}

#[test]
fn eq5_picks_the_largest_member_that_every_input_can_drive() {
    // C_2pin = 1. Inputs a (D 2, L 10), b (D 5, L 3), x (D 0, L 100).
    let l = lib(vec![nand2()]);
    let nodes = vec![
        pi(2.0, 10.0),                // 0 a
        pi(5.0, 3.0),                 // 1 b
        pi(0.0, 100.0),               // 2 x
        node(vec![gate(0, &[0, 1])]), // 3 c = nand(a, b)
        node(vec![gate(0, &[3, 0])]), // 4 d = nand(c, a)
        node(vec![gate(0, &[0, 2])]), // 5 e = nand(a, x)
        node(vec![gate(0, &[5, 2])]), // 6 f = nand(e, x)
    ];
    let f = forward(&l, &nodes, 1.0).unwrap();
    // c: min L 3. 1 + 1 < 3 yes, 2 + 1 < 3 no (strict), so j = 0, L = 3. D = 5 + 15.
    assert_eq!(dl(&f, 3, 0), vec![(20.0, 3.0)]);
    // d: min(3, 10) = 3, j = 0. D = max(20, 2) + 15.
    assert_eq!(dl(&f, 4, 0), vec![(35.0, 3.0)]);
    // e: min(10, 100) = 10, both members fit, j = 1, L = 6. D = max(2, 0) + 15.
    assert_eq!(dl(&f, 5, 0), vec![(17.0, 6.0)]);
    // f: min(6, 100) = 6: 3 < 6 and 4 < 6, j = 1, L = 6. D = 17 + 15.
    assert_eq!(dl(&f, 6, 0), vec![(32.0, 6.0)]);
    match &f.front(5, 0)[0].origin {
        Origin::Match { index, j, picks } => {
            assert_eq!((*index, *j), (0, 1));
            assert_eq!(&**picks, &[0, 0]);
        }
        o => panic!("{o:?}"),
    }
}

#[test]
fn a_match_that_no_member_can_be_driven_into_has_no_solution() {
    // L 1.5 with C_2pin 1: 1 + 1 < 1.5 is false for the smallest member.
    let l = lib(vec![nand2()]);
    let nodes = vec![pi(0.0, 1.5), pi(0.0, 50.0), node(vec![gate(0, &[0, 1])])];
    let f = forward(&l, &nodes, 1.0).unwrap();
    assert_eq!(f.front(2, 0).len(), 0);
    assert_eq!(f.unmapped(), vec![2]);
}

fn buf() -> GainClass {
    class(1, 0b10, 20.0, 5.0, &[(20, 1.0), (21, 3.0)])
}

fn inv() -> GainClass {
    class(1, 0b01, 10.0, 4.0, &[(30, 1.0), (31, 2.0), (32, 4.0)])
}

#[test]
fn a_three_leaf_match_combines_its_leaf_fronts_by_hand() {
    // NAND3 and a buffer. C_2pin = 1.
    let nand3 = class(3, 0x7f, 25.0, 3.0, &[(40, 1.0), (41, 2.0), (42, 6.0)]);
    let l = lib(vec![nand3, buf()]);
    let nodes = vec![
        pi(0.0, 5.0),  // a: (0,5), buffer (20,15)
        pi(3.0, 6.0),  // b: (3,6), buffer (23,15)
        pi(1.0, 30.0), // c: (1,30), the buffer (21,15) is dominated
        node(vec![gate(0, &[0, 1, 2])]),
    ];
    let f = forward(&l, &nodes, 1.0).unwrap();
    assert_eq!(dl(&f, 0, 0), vec![(0.0, 5.0), (20.0, 15.0)]);
    assert_eq!(dl(&f, 1, 0), vec![(3.0, 6.0), (23.0, 15.0)]);
    assert_eq!(dl(&f, 2, 0), vec![(1.0, 30.0)]);
    // Partial a x b: (3,5), (23,5) dominated by (3,5), (20,6), (23,15). Times c: unchanged.
    // (3,5): 2 < 5, 3 < 5, 7 < 5 no: j = 1, (28, 6).
    // (20,6): 7 < 6 no: j = 1, (45, 6), dominated by (28, 6).
    // (23,15): j = 2, (48, 18).
    // The buffer on (28,6) gives (48,15): dominated by (48,18).
    assert_eq!(dl(&f, 3, 0), vec![(28.0, 6.0), (48.0, 18.0)]);
    let o0 = &f.front(3, 0)[0].origin;
    let o1 = &f.front(3, 0)[1].origin;
    assert!(matches!(o0, Origin::Match { j: 1, picks, .. } if **picks == [0, 0, 0]));
    assert!(matches!(o1, Origin::Match { j: 2, picks, .. } if **picks == [1, 1, 0]));
}

#[test]
fn a_dominated_solution_is_dropped_and_a_non_inferior_one_kept() {
    // Four classes at one node, all fed by inputs with a large load.
    let nor2 = class(2, 0b0001, 12.0, 2.0, &[(50, 1.0)]); // (12, 2)
    let slow = class(2, 0b0110, 30.0, 9.0, &[(51, 1.0), (52, 4.0)]); // (30, 36)
    let bad = class(2, 0b1000, 40.0, 4.0, &[(53, 1.0)]); // (40, 4): worse than (15, 6)
    let l = lib(vec![nand2(), nor2, slow, bad]);
    let nodes = vec![
        pi(0.0, 100.0),
        pi(0.0, 100.0),
        node(vec![
            gate(0, &[0, 1]),
            gate(1, &[0, 1]),
            gate(2, &[0, 1]),
            gate(3, &[0, 1]),
            gate(0, &[0, 1]), // equal to the first: the first stays
        ]),
    ];
    let f = forward(&l, &nodes, 1.0).unwrap();
    assert_eq!(dl(&f, 2, 0), vec![(12.0, 2.0), (15.0, 6.0), (30.0, 36.0)]);
    // (15, 6) comes from match 0, not from the repeat at index 4.
    assert!(matches!(
        &f.front(2, 0)[1].origin,
        Origin::Match { index: 0, .. }
    ));
    assert!(f.max_len() <= l.front_bound() + 1);
}

#[test]
fn buffer_and_inverter_solutions_appear_only_when_non_inferior() {
    let l = lib(vec![inv(), buf()]);
    // C_2pin = 1. Source phase 0 with (0, 5): the buffer gives (20, 15), which has more load.
    let nodes = vec![pi(0.0, 5.0)];
    let f = forward(&l, &nodes, 1.0).unwrap();
    // Phase 1: inverter on (0,5): 2 < 5, 3 < 5, 5 < 5 no, j = 1: (10, 8); on (20,15): j = 2:
    // (30, 16). Phase 0 gains the inverter of (10, 8): 5 < 8 yes, j = 2, (20, 16), which
    // dominates the buffer (20, 15).
    assert_eq!(dl(&f, 0, 0), vec![(0.0, 5.0), (20.0, 16.0)]);
    assert_eq!(dl(&f, 0, 1), vec![(10.0, 8.0), (30.0, 16.0)]);
    assert!(matches!(
        &f.front(0, 1)[0].origin,
        Origin::Single { from_phase: 0, from: (d, ll), .. } if *d == 0.0 && *ll == 5.0
    ));

    // Source with a load above what any buffer gives: the buffer (20, 15) is dominated and
    // absent; only the inverter side is new.
    let f = forward(&l, &[pi(0.0, 20.0)], 1.0).unwrap();
    assert_eq!(dl(&f, 0, 0), vec![(0.0, 20.0)]);
    // Inverter on (0, 20): j = 2, (10, 16). The buffer on that, (30, 15), is dominated.
    assert_eq!(dl(&f, 0, 1), vec![(10.0, 16.0)]);
}

#[test]
fn the_cut_match_adapter_reads_the_perm_and_the_negations() {
    let l = lib(vec![nand2()]);
    let ix = ClassIndex::new(&l);
    assert_eq!(ix.class_of(LibCellId::new(11)), Some(0));
    assert_eq!(ix.class_of(LibCellId::new(99)), None);
    let m = Match {
        cell: LibCellId::new(11),
        perm: [1, 0, 0, 0, 0, 0],
        in_neg: 0b10,
        out_neg: true,
        area: 1.0,
    };
    let g = GainMatch::from_cut_match(&ix, &l, &m, &[10, 20]).unwrap();
    // Input 0 reads leaf 1 (node 20), plain; input 1 reads leaf 0 (node 10), negated.
    assert_eq!(
        g,
        GainMatch {
            class: 0,
            phase: 1,
            leaves: vec![Leaf { node: 20, phase: 0 }, Leaf { node: 10, phase: 1 }],
        }
    );
    let other = Match {
        cell: LibCellId::new(99),
        ..m
    };
    assert!(GainMatch::from_cut_match(&ix, &l, &other, &[10, 20]).is_none());
}

#[test]
fn a_bad_wire_capacitance_is_refused() {
    let l = lib(vec![nand2()]);
    assert!(matches!(
        forward(&l, &[], f64::NAN),
        Err(GainError::BadWireCap(c)) if c.is_nan()
    ));
    assert!(matches!(
        forward(&l, &[], -1.0),
        Err(GainError::BadWireCap(_))
    ));
}

#[test]
fn a_leaf_that_is_not_earlier_and_a_wrong_arity_are_refused() {
    let l = lib(vec![nand2()]);
    let nodes = vec![node(vec![gate(0, &[0, 1])]), pi(0.0, 5.0)];
    assert_eq!(
        forward(&l, &nodes, 1.0),
        Err(GainError::NotTopological { node: 0, leaf: 0 })
    );
    let nodes = vec![pi(0.0, 5.0), node(vec![gate(0, &[0])])];
    assert_eq!(
        forward(&l, &nodes, 1.0),
        Err(GainError::BadMatch { node: 1, index: 0 })
    );
    let nodes = vec![pi(f64::INFINITY, 5.0)];
    assert_eq!(
        forward(&l, &nodes, 1.0),
        Err(GainError::BadDrive { node: 0 })
    );
}

/// A layered network from a fixed generator: `layers` of `width` nodes, each with two or three
/// matches over the layer before and the one below it.
fn layered(width: u32, layers: u32) -> Vec<GainNode> {
    let mut s: u64 = 0x2545_f491_4f6c_dd1d;
    let mut next = move |m: u32| -> u32 {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        u32::try_from(s % u64::from(m)).unwrap()
    };
    let mut nodes = Vec::new();
    for _ in 0..width {
        nodes.push(pi(f64::from(next(50)), 4.0 + f64::from(next(40))));
    }
    for layer in 1..=layers {
        let base = (layer - 1) * width;
        for _ in 0..width {
            let mut ms = Vec::new();
            for _ in 0..(2 + next(2)) {
                let a = base + next(width);
                let b = base + next(width);
                if a == b {
                    continue;
                }
                let c = if layer > 1 {
                    base - width + next(width)
                } else {
                    a
                };
                if next(2) == 0 || c == a {
                    ms.push(GainMatch {
                        class: 0,
                        phase: u8::from(next(4) == 0),
                        leaves: vec![leaf(a), leaf(b)],
                    });
                } else {
                    ms.push(GainMatch {
                        class: 1,
                        phase: 0,
                        leaves: vec![leaf(a), leaf(b), leaf(c)],
                    });
                }
            }
            nodes.push(node(ms));
        }
    }
    nodes
}

#[test]
fn the_fronts_are_identical_at_any_thread_count() {
    let nand3 = class(3, 0x7f, 25.0, 3.0, &[(40, 1.0), (41, 2.0), (42, 6.0)]);
    let l = lib(vec![nand2(), nand3, buf(), inv()]);
    let nodes = layered(40, 12);
    let bits = |f: &Fronts| -> Vec<Vec<(u64, u64, usize)>> {
        let mut out = Vec::new();
        for n in 0..u32::try_from(nodes.len()).unwrap() {
            for p in 0..2 {
                out.push(
                    f.front(n, p)
                        .iter()
                        .map(|s| {
                            let k = match &s.origin {
                                Origin::Input => 0,
                                Origin::Match { index, j, picks } => {
                                    1 + *index as usize * 1000 + *j as usize * 100 + picks.len()
                                }
                                Origin::Single { class, j, .. } => {
                                    50_000 + *class as usize * 10 + *j as usize
                                }
                            };
                            (s.d_ps.to_bits(), s.l_ff.to_bits(), k)
                        })
                        .collect(),
                );
            }
        }
        out
    };
    let out = sc_kernel::determinism_check(|| bits(&forward(&l, &nodes, 1.0).unwrap()));
    let f = forward(&l, &nodes, 1.0).unwrap();
    assert!(
        out.iter().any(|v| v.len() > 1),
        "a front with several solutions"
    );
    assert!(f.max_len() <= l.front_bound() + 1);
}

#[test]
fn a_class_with_no_positive_delay_is_refused() {
    for bad in [0.0, -1.0, f64::NAN, f64::INFINITY] {
        let mut b = buf();
        b.delay_ps = bad;
        let l = lib(vec![nand2(), b]);
        assert_eq!(
            forward(&l, &[pi(0.0, 5.0)], 1.0).map(|_| ()),
            Err(GainError::BadClass { class: 1 }),
            "delay {bad}"
        );
    }
}

#[test]
fn a_single_solution_points_at_the_solution_that_replaced_its_source() {
    // Phase 0 has (0, 3) from the drive and (20, 5) from a match on a loaded input. C_2pin = 1.
    // The inverter pair turns (20, 5) into (20, 8): phase 1 gets (10, 4) and (30, 8), and the
    // inverter on (10, 4) gives (20, 8), which drops (20, 5). The buffer had already made
    // (40, 15) from (20, 5); it has to name (20, 8) in the end, which is in the front.
    let pair = class(2, 0b0111, 20.0, 5.0, &[(60, 1.0)]); // (20, 5)
    let small_inv = class(1, 0b01, 10.0, 4.0, &[(30, 1.0), (31, 2.0)]); // C_L 4, 8
    let library = lib(vec![pair, small_inv, buf()]);
    let mut top = node(vec![gate(0, &[0, 1])]);
    top.inputs[0] = Some(Drive {
        arrival_ps: 0.0,
        max_load_ff: 3.0,
    });
    let nodes = vec![pi(0.0, 100.0), pi(0.0, 100.0), top];
    let f = forward(&library, &nodes, 1.0).unwrap();
    assert_eq!(dl(&f, 2, 0), vec![(0.0, 3.0), (20.0, 8.0), (40.0, 15.0)]);
    // The buffer on (30, 8) adds (50, 15) to phase 1.
    assert_eq!(dl(&f, 2, 1), vec![(10.0, 4.0), (30.0, 8.0), (50.0, 15.0)]);
    match &f.front(2, 0)[2].origin {
        Origin::Single {
            class: 2,
            from_phase: 0,
            from,
            ..
        } => assert_eq!(*from, (20.0, 8.0)),
        o => panic!("{o:?}"),
    }
}

#[test]
fn a_buffer_chain_keeps_two_stages_when_each_has_more_load() {
    // Buffer C_IN 1, 3, 10, gain 5: C_L 5, 15, 50. C_2pin = 1.
    let b = class(1, 0b10, 20.0, 5.0, &[(20, 1.0), (21, 3.0), (22, 10.0)]);
    let l = lib(vec![b]);
    let f = forward(&l, &[pi(0.0, 5.0)], 1.0).unwrap();
    // (0, 5): 2 < 5, 4 < 5, 11 < 5 no: j = 1, (20, 15). Then 11 < 15: j = 2, (40, 50).
    // A third stage gives (60, 50): dominated.
    assert_eq!(dl(&f, 0, 0), vec![(0.0, 5.0), (20.0, 15.0), (40.0, 50.0)]);
    assert!(matches!(
        &f.front(0, 0)[2].origin,
        Origin::Single { j: 2, from: (d, l), .. } if *d == 20.0 && *l == 15.0
    ));
    assert!(matches!(
        &f.front(0, 0)[1].origin,
        Origin::Single { j: 1, from: (d, l), .. } if *d == 0.0 && *l == 5.0
    ));
}

#[test]
fn a_leaf_read_in_phase_1_and_an_output_in_phase_1_use_those_fronts() {
    // Inverter C_L 4, 8, 16 (delay 10), NAND2 delay 15, C_L 3, 6. C_2pin = 1.
    let l = lib(vec![nand2(), inv()]);
    // a: (0, 10) in phase 0, so phase 1 is (10, 16) and phase 0 gains (20, 16).
    // b: (5, 20) in phase 0, phase 1 is (15, 16); phase 0 stays (5, 20).
    let mut c = node(Vec::new());
    c.matches.push(GainMatch {
        class: 0,
        phase: 1,
        leaves: vec![Leaf { node: 0, phase: 1 }, Leaf { node: 1, phase: 0 }],
    });
    let nodes = vec![pi(0.0, 10.0), pi(5.0, 20.0), c];
    let f = forward(&l, &nodes, 1.0).unwrap();
    assert_eq!(dl(&f, 0, 0), vec![(0.0, 10.0), (20.0, 16.0)]);
    assert_eq!(dl(&f, 0, 1), vec![(10.0, 16.0)]);
    assert_eq!(dl(&f, 1, 0), vec![(5.0, 20.0)]);
    // The match reads a in phase 1 (10, 16) and b in phase 0 (5, 20): D = 10 + 15, min L = 16,
    // 1 + 1 < 16 and 2 + 1 < 16, j = 1, L = 6. It gives phase 1 of c.
    // The inverter on (25, 6): 1 + 1, 2 + 1 and 4 + 1 are all below 6, so j = 2, L = 16, D = 35:
    // phase 0. The inverter on that gives (45, 16) in phase 1, which keeps it for its larger L.
    // The inverter on (45, 16) gives (55, 16) in phase 0: dominated by (35, 16).
    assert_eq!(dl(&f, 2, 1), vec![(25.0, 6.0), (45.0, 16.0)]);
    assert_eq!(dl(&f, 2, 0), vec![(35.0, 16.0)]);
    assert!(matches!(
        &f.front(2, 1)[0].origin,
        Origin::Match { index: 0, j: 1, picks, .. } if **picks == [0, 0]
    ));
}
