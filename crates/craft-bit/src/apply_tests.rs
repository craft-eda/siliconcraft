//! Tests of [`BitBody::apply`], the `Counts` mode, the parallel commit and the sweep.
//!
//! The function of an edit is checked in `craft-logic` (`tests/it/apply.rs`: the same substitutions
//! through `Edit::replace` and through `apply`, simulated by `craft-sim`); `craft-bit` is below the
//! simulator, so the cases here check structure: the operands, the readers, the counters, the
//! table, the journal and the roles.
#![allow(clippy::unwrap_used, reason = "a failed unwrap is a failed test")]
#![allow(
    clippy::many_single_char_names,
    clippy::cast_possible_truncation,
    reason = "literals read best as a, b, g, x; the test sizes are small"
)]

use std::collections::BTreeSet;

use craft_core::id::DpRegionId;
use craft_db::Role;

use crate::fan::{pack_gate, pack_slot};
use crate::flat::{Par, Serial};
use crate::flat_par_tests::Threads;
use crate::hash::Key;
use crate::ir::{ApplyFaults, ApplyState};
use crate::*;

/// A generator of numbers (a fixed xorshift).
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() >> 11) as usize % n
    }
}

/// `inputs` inputs and `gates` gates over earlier signals (every key once, an XOR for each
/// `xor_every`-th gate, 0 for none); a gate that nothing reads is an output. The node of a signal
/// is its local id.
fn random_net(seed: u64, inputs: usize, gates: usize, xor_every: usize) -> (BitIr, BModuleId) {
    random_net_with(seed, inputs, gates, xor_every, 0)
}

/// [`random_net`] where the last `dangle` gates that nothing reads get no output either.
fn random_net_with(
    seed: u64,
    inputs: usize,
    gates: usize,
    xor_every: usize,
    dangle: usize,
) -> (BitIr, BModuleId) {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let mut rng = Rng(seed | 1);
    let mut sig: Vec<Lit> = (0..inputs)
        .map(|i| ir.add_input(m, "i", i as u32).unwrap())
        .collect();
    let mut keys: BTreeSet<(u32, u32, bool)> = BTreeSet::new();
    let mut read: Vec<bool> = vec![false; inputs];
    while sig.len() < inputs + gates {
        let (x, y) = (rng.below(sig.len()), rng.below(sig.len()));
        if x == y {
            continue;
        }
        let xor = xor_every != 0 && sig.len().is_multiple_of(xor_every);
        let (a, b) = if xor {
            (sig[x], sig[y])
        } else {
            (
                Lit::new(sig[x].node(), rng.below(2) == 1),
                Lit::new(sig[y].node(), rng.below(2) == 1),
            )
        };
        let key = (a.raw().min(b.raw()), a.raw().max(b.raw()), xor);
        if !keys.insert(key) {
            continue;
        }
        let g = if xor {
            ir.xor(m, a, b, None).unwrap()
        } else {
            ir.and(m, a, b, None).unwrap()
        };
        read[x] = true;
        read[y] = true;
        sig.push(g);
        read.push(false);
    }
    let unread: Vec<usize> = (inputs..sig.len()).filter(|&k| !read[k]).collect();
    for &k in &unread[..unread.len().saturating_sub(dangle)] {
        ir.add_output(m, "o", k as u32, sig[k]).unwrap();
    }
    (ir, m)
}

/// Opens `ir` and runs `f` on the session.
fn with<R>(ir: &mut BitIr, m: BModuleId, f: impl FnOnce(&mut BitBody<&mut BitIr>) -> R) -> R {
    let (mut body, _) = BitBody::open(ir, m, &Serial).unwrap();
    f(&mut body)
}

fn and_view(b: &BitBody<&mut BitIr>, l: u32) -> [u32; 2] {
    match b.view(l) {
        View::And(f) => f,
        v => panic!("node {l} is {v:?}"),
    }
}

/// A batch of `k` replacements of AND gates by a lower node (a literal of an input, a gate or a
/// gate made, which is made in the batch), none that gives a reader equal operands, no reader
/// affected twice. The readers are the ANDs of an AND-only net.
fn random_batch(rng: &mut Rng, b: &BitBody<&mut BitIr>, k: usize, with_made: bool) -> Batch {
    let bound = b.id_bound();
    let mut batch = Batch::default();
    if with_made {
        // two gates made over low nodes: ids `bound` and `bound + 1`
        for j in 0..2 {
            batch.made.push(NewGate {
                xor: false,
                ops: [2 * (1 + j), 2 * (3 + 2 * j) + 1],
                tag: 0,
                origin: 0,
            });
        }
    }
    let mut olds: Vec<u32> = Vec::new();
    let mut news: Vec<u32> = Vec::new();
    let mut affected: BTreeSet<u32> = BTreeSet::new();
    let mut tries = 0;
    while olds.len() < k && tries < 50 * k {
        tries += 1;
        let old = 1 + rng.below(bound as usize - 1) as u32;
        if !matches!(b.view(old), View::And(_)) || olds.contains(&old) || news.contains(&old) {
            continue;
        }
        let new_node = if with_made && rng.below(3) == 0 {
            bound + rng.below(2) as u32
        } else {
            1 + rng.below(old as usize - 1) as u32
        };
        if new_node == old
            || olds.contains(&new_node)
            || (new_node < bound && matches!(b.view(new_node), View::State(_)))
        {
            continue;
        }
        let readers: Vec<u32> = b
            .readers(old)
            .iter()
            .filter(|&p| p & 1 == 0)
            .map(|p| p >> 1)
            .collect();
        let bad = readers.iter().any(|&g| {
            let f = and_view(b, g);
            let other = if f[0] >> 1 == old { f[1] } else { f[0] };
            other >> 1 == new_node || affected.contains(&g) || olds.contains(&g)
        });
        // a reader that is a later old would be dead; a made gate has no reader yet
        if bad || readers.contains(&new_node) {
            continue;
        }
        affected.extend(readers);
        olds.push(old);
        news.push(new_node);
        batch
            .replace
            .push((old, new_node << 1 | rng.below(2) as u32));
    }
    batch.replace.sort_unstable();
    batch
}

#[test]
fn apply_translates_operands_and_slots_and_kills_the_replaced_gate() {
    // inputs a, b, c (1, 2, 3); g = a & b (4); h = g & c (5); outputs h and !g
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let [a, b, c] = [0, 1, 2].map(|i| ir.add_input(m, "i", i).unwrap());
    let g = ir.and(m, a, b, None).unwrap();
    let h = ir.and(m, g, c, None).unwrap();
    ir.add_output(m, "o0", 0, h).unwrap();
    ir.add_output(m, "o1", 0, g.not()).unwrap();
    let done = with(&mut ir, m, |body| {
        // g is replaced by !c: h reads !c & c, so replace g by !a instead
        let done = body
            .apply(
                &Serial,
                &Batch {
                    replace: vec![(4, 3)],
                    ..Batch::default()
                },
            )
            .unwrap();
        assert_eq!(body.view(4), View::State(State::Dead));
        // h = !a & c, the readers moved: a reads h, c reads h, the slot reads !a
        assert_eq!(and_view(body, 5), [3, 6]);
        assert_eq!(body.driver(1), 2);
        assert_eq!(body.readers(1), &[pack_gate(5), pack_slot(1)][..]);
        assert_eq!(body.readers(4).len(), 0);
        assert_eq!(body.edits(), 1);
        body.table_invariant().unwrap();
        done
    });
    assert_eq!((done.replaced, done.swept, done.killed), (1, 0, 0));
}

#[test]
fn the_sweep_removes_the_cone_that_only_a_dead_gate_read() {
    // g = a & b, h = g & c, k = h & d, o = k; replace k by a: h and g lose their last readers
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let [a, b, c, d] = [0, 1, 2, 3].map(|i| ir.add_input(m, "i", i).unwrap());
    let g = ir.and(m, a, b, None).unwrap();
    let h = ir.and(m, g, c, None).unwrap();
    let k = ir.and(m, h, d, None).unwrap();
    ir.add_output(m, "o", 0, k).unwrap();
    let (done, committed) = {
        let (mut body, _) = BitBody::open(&mut ir, m, &Serial).unwrap();
        let done = body
            .apply(
                &Serial,
                &Batch {
                    replace: vec![(k.node().raw(), a.raw())],
                    ..Batch::default()
                },
            )
            .unwrap();
        for l in 5..=7 {
            assert_eq!(body.view(l), View::State(State::Dead), "node {l}");
        }
        body.table_invariant().unwrap();
        (done, body.commit().unwrap().1)
    };
    assert_eq!((done.replaced, done.swept), (1, 2));
    assert_eq!(committed.killed, 3);
}

/// A module `g = a & b` that nothing reads and an output over another gate; `g` holds the role
/// `Sum(0)`.
fn role_holder() -> (BitIr, BModuleId, Lit) {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let [a, b, c] = [0, 1, 2].map(|i| ir.add_input(m, "i", i).unwrap());
    let g = ir.and(m, a, b, None).unwrap();
    let h = ir.and(m, a, c, None).unwrap();
    ir.add_output(m, "o", 0, h).unwrap();
    ir.set_arith_ports(m, DpRegionId::new(0), vec![(Role::Sum(0), g)]);
    (ir, m, g)
}

fn sweep_with_role(faults: ApplyFaults) -> (bool, u32) {
    let (mut ir, m, g) = role_holder();
    let (mut body, _) = BitBody::open(&mut ir, m, &Serial).unwrap();
    // an edit that has nothing to do with g: the sweep still looks at every count
    let done = body
        .apply_with(
            &Serial,
            &Batch {
                set_ops: vec![(5, [2, 6])],
                ..Batch::default()
            },
            faults,
        )
        .unwrap();
    let alive = body.view(g.node().raw()) != View::State(State::Dead);
    let (_, c) = body.commit().unwrap();
    assert_eq!(done.swept == 0, alive);
    (
        alive && *ir.nodes.alive.get(g.node().raw()),
        c.roles_dropped,
    )
}

#[test]
fn the_sweep_keeps_the_node_a_role_holds() {
    let (alive, dropped) = sweep_with_role(ApplyFaults::default());
    assert!(alive, "a role is a reference");
    assert_eq!(dropped, 0);
}

#[test]
fn a_sweep_that_ignores_the_roles_removes_the_holder() {
    // the mutation: the fault turns the rule off and the case above would fail
    let (alive, _) = sweep_with_role(ApplyFaults {
        sweep_ignores_roles: true,
        ..ApplyFaults::default()
    });
    assert!(!alive);
}

#[test]
fn the_role_reference_moves_with_a_replacement_and_the_new_holder_survives() {
    // g holds Sum(0) and is read by nothing; replace g by input c: the role moves to c
    let (mut ir, m, g) = role_holder();
    let c_node = 3;
    let committed = {
        let (mut body, _) = BitBody::open(&mut ir, m, &Serial).unwrap();
        body.apply(
            &Serial,
            &Batch {
                replace: vec![(g.node().raw(), c_node << 1 | 1)],
                ..Batch::default()
            },
        )
        .unwrap();
        assert_eq!(body.pin_list(), vec![(c_node, 1)]);
        body.commit().unwrap().1
    };
    assert_eq!((committed.moved, committed.roles_dropped), (1, 0));
    let ports = ir.arith_ports(m, DpRegionId::new(0));
    assert_eq!(ports.len(), 1);
    assert_eq!(ports[0].1, Lit::from_raw(c_node << 1 | 1));
}

#[test]
fn the_table_holds_exactly_the_keys_of_the_live_gates_after_a_random_batch() {
    for seed in 1..=12u64 {
        let (mut ir, m) = random_net(seed, 8, 80, 0);
        let mut rng = Rng(seed * 77 + 5);
        with(&mut ir, m, |body| {
            let batch = random_batch(&mut rng, body, 6, seed % 2 == 0);
            let n_rep = batch.replace.len();
            body.apply(&Serial, &batch).unwrap();
            assert_eq!(body.edits() as usize, n_rep);
            body.table_invariant()
                .unwrap_or_else(|e| panic!("seed {seed}: {e}"));
        });
    }
}

#[test]
fn a_table_that_keeps_the_keys_of_dead_gates_breaks_the_invariant() {
    // the mutation behind the test above: with `stale_key_kept` the invariant check fails
    let mut failed = 0;
    for seed in 1..=12u64 {
        let (mut ir, m) = random_net(seed, 8, 80, 0);
        let mut rng = Rng(seed * 77 + 5);
        with(&mut ir, m, |body| {
            let batch = random_batch(&mut rng, body, 6, false);
            body.apply_with(
                &Serial,
                &batch,
                ApplyFaults {
                    stale_key_kept: true,
                    ..ApplyFaults::default()
                },
            )
            .unwrap();
            failed += usize::from(body.table_invariant().is_err());
        });
    }
    assert_eq!(failed, 12, "every batch leaves a stale key");
}

#[test]
fn made_gates_get_ids_in_order_and_enter_the_lists_the_table_and_the_commit() {
    let (mut ir, m) = random_net(3, 6, 20, 0);
    let rows_before = ir.node_count();
    let (done, c) = {
        let (mut body, _) = BitBody::open(&mut ir, m, &Serial).unwrap();
        let bound = body.id_bound();
        // x = a & !b, then y = x & c read by the replacement of the last gate
        let batch = Batch {
            made: vec![
                NewGate {
                    xor: false,
                    ops: [2, 5],
                    tag: 0,
                    origin: 0,
                },
                NewGate {
                    xor: false,
                    ops: [2 * bound, 6],
                    tag: 0,
                    origin: 0,
                },
            ],
            replace: vec![(bound - 1, (bound + 1) << 1)],
            ..Batch::default()
        };
        let done = body.apply(&Serial, &batch).unwrap();
        assert_eq!((done.first_made, done.made), (bound, 2));
        assert_eq!(and_view(&body, bound), [2, 5]);
        assert_eq!(body.readers(bound), &[pack_gate(bound + 1)][..]);
        body.table_invariant().unwrap();
        (done, body.commit().unwrap().1)
    };
    // the made gate y is read by the slot that read the replaced gate, and x by y
    assert_eq!(c.made, 2, "{c:?}");
    assert_eq!(ir.node_count(), rows_before + c.made);
    assert_eq!(done.made, 2);
}

#[test]
fn a_dead_slot_of_the_gates_made_keeps_its_id_and_leaves_no_row_key_or_reader() {
    let (mut ir, m) = random_net(3, 6, 20, 0);
    let rows_before = ir.node_count();
    let c = {
        let (mut body, _) = BitBody::open(&mut ir, m, &Serial).unwrap();
        let bound = body.id_bound();
        // the first and last slots are dead and read a replaced node: the
        // middle one is a gate over x = 2 and 5 and keeps the id `bound + 1`
        let dead = NewGate {
            xor: true,
            ops: [0, 2 * (bound - 1)],
            tag: 0,
            origin: 0,
        };
        let batch = Batch {
            made: vec![
                dead,
                NewGate {
                    xor: false,
                    ops: [2, 5],
                    tag: 0,
                    origin: 0,
                },
                dead,
            ],
            replace: vec![(bound - 1, (bound + 1) << 1)],
            dead_made: vec![0, 2],
            ..Batch::default()
        };
        body.apply(&Serial, &batch).unwrap();
        assert_eq!(and_view(&body, bound + 1), [2, 5]);
        for dead_slot in [bound, bound + 2] {
            assert!(format!("{:?}", body.view(dead_slot)).contains("Dead"));
        }
        body.table_invariant().unwrap();
        // a dead slot past the list, or out of order, is refused
        for (dead_made, what) in [(vec![3], "past the list"), (vec![2, 0], "not ascending")] {
            let e = body
                .apply(
                    &Serial,
                    &Batch {
                        made: vec![dead],
                        dead_made,
                        ..Batch::default()
                    },
                )
                .unwrap_err();
            assert!(e.message.contains(what), "{what}: {}", e.message);
        }
        body.commit().unwrap().1
    };
    // the live gate is the only row made (the dead slots have none; the gate may be swept)
    assert!(ir.node_count() <= rows_before + 1, "{c:?}");
}

#[test]
fn a_batch_that_breaks_a_precondition_is_refused_and_writes_nothing() {
    let (mut ir, m) = random_net(5, 4, 12, 0);
    let (mut body, _) = BitBody::open(&mut ir, m, &Serial).unwrap();
    let before: ApplyState = body.apply_state();
    let cases: Vec<(Batch, &str)> = vec![
        (
            Batch {
                replace: vec![(8, 2), (6, 2)],
                ..Batch::default()
            },
            "not ascending",
        ),
        (
            Batch {
                replace: vec![(2, 2)],
                ..Batch::default()
            },
            "not a gate",
        ),
        (
            Batch {
                replace: vec![(6, 2), (8, 12)],
                ..Batch::default()
            },
            "edited",
        ),
        (
            Batch {
                replace: vec![(6, 2)],
                kill: vec![6],
                ..Batch::default()
            },
            "two lists",
        ),
        (
            Batch {
                made: vec![NewGate {
                    xor: false,
                    ops: [2, 2],
                    tag: 0,
                    origin: 0,
                }],
                ..Batch::default()
            },
            "equal operands",
        ),
        (
            Batch {
                made: vec![NewGate {
                    xor: true,
                    ops: [2, 5],
                    tag: 0,
                    origin: 0,
                }],
                ..Batch::default()
            },
            "uncomplemented",
        ),
        (
            Batch {
                made: vec![NewGate {
                    xor: false,
                    ops: [2, 2 * 99],
                    tag: 0,
                    origin: 0,
                }],
                ..Batch::default()
            },
            "not below",
        ),
    ];
    for (batch, what) in cases {
        let e = body.apply(&Serial, &batch).unwrap_err();
        assert_eq!(e.code(), BIT0101);
        assert!(e.message.contains(what), "{what}: {}", e.message);
        assert_eq!(
            body.apply_state(),
            before,
            "{what}: the session is unchanged"
        );
    }
}

#[test]
fn a_replacement_that_gives_a_gate_equal_operands_is_refused_before_a_write() {
    // g = a & b, h = g & a: replace g by b gives h = b & a (fine); replace g by a gives a & a
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let [a, b] = [0, 1].map(|i| ir.add_input(m, "i", i).unwrap());
    let g = ir.and(m, a, b, None).unwrap();
    let h = ir.and(m, g, a, None).unwrap();
    ir.add_output(m, "o", 0, h).unwrap();
    let (mut body, _) = BitBody::open(&mut ir, m, &Serial).unwrap();
    let before = body.apply_state();
    let e = body
        .apply(
            &Serial,
            &Batch {
                replace: vec![(3, 2)],
                ..Batch::default()
            },
        )
        .unwrap_err();
    assert!(e.message.contains("equal operands"), "{}", e.message);
    assert_eq!(body.apply_state(), before);
    body.apply(
        &Serial,
        &Batch {
            replace: vec![(3, 4)],
            ..Batch::default()
        },
    )
    .unwrap();
    assert_eq!(and_view(&body, 4), [2, 4]);
}

#[test]
fn an_xor_reader_that_would_get_an_odd_parity_is_refused_and_a_flip_complements_the_readers() {
    // g = a & b; x = g ^ c; o0 = x; o1 = x & a
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let [a, b, c] = [0, 1, 2].map(|i| ir.add_input(m, "i", i).unwrap());
    let g = ir.and(m, a, b, None).unwrap();
    let x = ir.xor(m, g, c, None).unwrap();
    let r = ir.and(m, x, a, None).unwrap();
    ir.add_output(m, "o0", 0, x).unwrap();
    ir.add_output(m, "o1", 0, r).unwrap();
    let (mut body, _) = BitBody::open(&mut ir, m, &Serial).unwrap();
    // g -> !a: the XOR would read a complemented operand
    let before = body.apply_state();
    let e = body
        .apply(
            &Serial,
            &Batch {
                replace: vec![(4, 3)],
                ..Batch::default()
            },
        )
        .unwrap_err();
    assert!(e.message.contains("odd parity"), "{}", e.message);
    assert_eq!(body.apply_state(), before);
    // the caller gives the XOR its operands (a ^ c) and flips it: !a ^ c is !(a ^ c), so its
    // readers read the complement
    body.apply(
        &Serial,
        &Batch {
            replace: vec![(4, 3)],
            set_ops: vec![(5, [2, 6])],
            self_flips: vec![5],
            ..Batch::default()
        },
    )
    .unwrap();
    assert_eq!(body.view(5), View::Xor([2, 6]));
    assert_eq!(body.driver(0), 11);
    assert_eq!(and_view(&body, 6), [2, 11]);
}

#[test]
fn a_flipped_xor_complements_every_reader_and_slot_and_is_journalled_when_it_holds_a_role() {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let [a, b, c] = [0, 1, 2].map(|i| ir.add_input(m, "i", i).unwrap());
    let x = ir.xor(m, a, b, None).unwrap();
    let r = ir.and(m, x, c, None).unwrap();
    ir.add_output(m, "o0", 0, x).unwrap();
    ir.add_output(m, "o1", 0, r).unwrap();
    ir.set_arith_ports(m, DpRegionId::new(0), vec![(Role::Sum(0), x)]);
    let (mut body, _) = BitBody::open(&mut ir, m, &Serial).unwrap();
    body.apply(
        &Serial,
        &Batch {
            self_flips: vec![4],
            ..Batch::default()
        },
    )
    .unwrap();
    assert_eq!(body.driver(0), 9);
    assert_eq!(and_view(&body, 5), [6, 9]);
    assert_eq!(body.journal(), vec![(4, 4, true)]);
    let (_, c) = body.commit().unwrap();
    assert_eq!(c.moved, 1);
    assert_eq!(
        ir.arith_ports(m, DpRegionId::new(0))[0].1,
        x.not(),
        "the role follows the flip"
    );
}

#[test]
fn a_replacement_by_a_flipped_xor_names_the_row_and_the_roles_follow_both() {
    // x = a ^ b is flipped; l = a & c is replaced by x: the readers of l read the row of x as it
    // is, the other readers of x read its complement, and the role of l resolves through the flip
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let [a, b, c, d] = [0, 1, 2, 3].map(|i| ir.add_input(m, "i", i).unwrap());
    let x = ir.xor(m, a, b, None).unwrap();
    let l = ir.and(m, a, c, None).unwrap();
    let o = ir.and(m, l, d, None).unwrap();
    let h = ir.and(m, x, c, None).unwrap();
    ir.add_output(m, "o", 0, o).unwrap();
    ir.add_output(m, "h", 0, h).unwrap();
    let r = DpRegionId::new(0);
    ir.set_arith_ports(m, r, vec![(Role::Sum(0), l), (Role::Sum(1), x)]);
    let (xn, ln) = (x.node().raw(), l.node().raw());
    let batch = Batch {
        replace: vec![(ln, xn << 1)],
        self_flips: vec![xn],
        ..Batch::default()
    };
    let before = {
        let mut copy = ir.clone();
        let (mut body, _) = BitBody::open(&mut copy, m, &Serial).unwrap();
        body.apply(&Serial, &batch).unwrap();
        assert_eq!(and_view(&body, o.node().raw()), [d.raw(), xn << 1]);
        assert_eq!(and_view(&body, h.node().raw()), [c.raw(), xn << 1 | 1]);
        body.commit().unwrap();
        copy
    };
    let ports = before.arith_ports(m, r);
    assert!(ports.contains(&(Role::Sum(0), x)), "{ports:?}");
    assert!(ports.contains(&(Role::Sum(1), x.not())), "{ports:?}");
}

/// Everything an apply leaves in the session, at 1, 8 and 16 threads.
fn apply_state_at<P: Par>(par: &P, seed: u64) -> (ApplyState, Vec<Vec<u32>>) {
    let (mut ir, m) = random_net(seed, 40, 52_000, 0);
    let mut rng = Rng(seed ^ 0xABCD);
    let (mut body, _) = BitBody::open(&mut ir, m, par).unwrap();
    let batch = random_batch(&mut rng, &body, 3000, true);
    body.apply(par, &batch).unwrap();
    let readers = (0..body.id_bound())
        .map(|l| body.readers(l).to_vec())
        .collect();
    (body.apply_state(), readers)
}

#[test]
fn the_result_of_an_apply_is_the_same_at_1_8_and_16_threads() {
    let one = apply_state_at(&Serial, 11);
    assert!(!one.0.died.is_empty() && !one.0.table.is_empty());
    for t in [1, 8, 16] {
        assert!(apply_state_at(&Threads(t), 11) == one, "{t} threads");
    }
}

#[test]
fn the_incremental_and_the_rebuilt_reader_lists_have_one_canonical_order() {
    // few events: the lists are edited in place; many events (more than n/8): rebuilt. Either
    // way the lists are those of a fresh build over the same rows, entry for entry in order
    for (seed, k) in [(21u64, 4usize), (23, 6), (22, 300)] {
        let (mut ir, m) = random_net(seed, 10, 2000, 0);
        let mut rng = Rng(seed + 9);
        let (mut body, _) = BitBody::open(&mut ir, m, &Serial).unwrap();
        let batch = random_batch(&mut rng, &body, k, seed % 2 == 1);
        body.apply(&Serial, &batch).unwrap();
        let state = body.open_state();
        assert_eq!(state.readers, body.rebuilt_readers(), "seed {seed}, k {k}");
    }
}

#[test]
fn the_counts_mode_counts_readers_slots_and_roles_at_open_and_after_an_apply() {
    let (mut ir, m, g) = role_holder();
    let (mut body, opened) = BitBody::<_, Counts>::open_counts(&mut ir, m, &Serial).unwrap();
    // no table was built: the duplicates are not looked for
    assert_eq!(opened.duplicates.len(), 0);
    let want = body.recount_all();
    assert_eq!(
        (0..body.id_bound())
            .map(|l| body.refs(l))
            .collect::<Vec<_>>(),
        want
    );
    // the role is one reference on g (local 4)
    assert_eq!(body.refs(g.node().raw()), 1);
    body.apply(
        &Serial,
        &Batch {
            set_ops: vec![(5, [2, 6])],
            ..Batch::default()
        },
    )
    .unwrap();
    assert_eq!(
        (0..body.id_bound())
            .map(|l| body.refs(l))
            .collect::<Vec<_>>(),
        body.recount_all()
    );
}

#[test]
fn in_counts_mode_the_table_is_filled_by_the_pass_and_apply_keeps_it() {
    for seed in 1..=6u64 {
        let (mut ir, m) = random_net(seed, 8, 90, 0);
        // random_batch reads reader lists, which this mode has not: use a Readers session for
        // the batch, whose ids are the same
        let mut rng = Rng(seed + 3);
        let batch = {
            let mut ir2 = ir.clone();
            let (b2, _) = BitBody::open(&mut ir2, m, &Serial).unwrap();
            random_batch(&mut rng, &b2, 8, false)
        };
        let (mut body, _) = BitBody::<_, Counts>::open_counts(&mut ir, m, &Serial).unwrap();
        body.fill_table_for_test(&Serial);
        body.table_invariant().unwrap();
        body.apply(&Serial, &batch).unwrap();
        body.table_invariant()
            .unwrap_or_else(|e| panic!("seed {seed}: {e}"));
        assert_eq!(
            (0..body.id_bound())
                .map(|l| body.refs(l))
                .collect::<Vec<_>>(),
            body.recount_all()
        );
    }
}

#[test]
fn the_counts_open_is_the_same_at_any_thread_count() {
    let (ir, m) = random_net(9, 20, 40_000, 0);
    let run = |t: usize| {
        let mut copy = ir.clone();
        let (body, _) = BitBody::<_, Counts>::open_counts(&mut copy, m, &Threads(t)).unwrap();
        (0..body.id_bound())
            .map(|l| body.refs(l))
            .collect::<Vec<_>>()
    };
    let one = run(1);
    for t in [8, 16] {
        assert_eq!(run(t), one, "{t} threads");
    }
}

#[test]
fn a_batch_past_the_node_limit_sets_the_flag_and_the_commit_gives_bit0002() {
    let (mut ir, m) = random_net(4, 3, 10, 0);
    ir.set_max_nodes_for_test(16);
    let (mut body, _) = BitBody::open(&mut ir, m, &Serial).unwrap();
    assert_eq!(body.id_bound(), 14);
    let fits = Batch {
        made: vec![
            NewGate {
                xor: false,
                ops: [2, 5],
                tag: 0,
                origin: 0
            };
            1
        ],
        ..Batch::default()
    };
    assert!(!body.apply(&Serial, &fits).unwrap().full);
    assert!(!body.is_full());
    let too_many = Batch {
        made: vec![
            NewGate {
                xor: false,
                ops: [2, 7],
                tag: 0,
                origin: 0
            };
            3
        ],
        ..Batch::default()
    };
    let done = body.apply(&Serial, &too_many).unwrap();
    assert!(done.full && body.is_full());
    // nothing was applied
    assert_eq!(body.id_bound(), 15);
    assert_eq!(body.commit().err().unwrap().code(), BIT0002);
}

/// A chain of 150,000 XORs: three chunks of rows of every column.
fn long_chain() -> (BitIr, BModuleId) {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let mut last = a;
    for _ in 0..150_000 {
        last = ir.xor(m, last, b, None).unwrap();
    }
    ir.add_output(m, "o", 0, last).unwrap();
    (ir, m)
}

/// A batch on the long chain: one operand set in chunk 1, a gate made, a gate killed with its
/// reader replaced, and an output set.
fn chain_batch() -> Batch {
    // the last XOR (the output driver, node 150_002) is replaced by a gate made over the XOR
    // before it and a: chunk 1 gets new operands, chunk 2 a dead row and the made row
    Batch {
        made: vec![NewGate {
            xor: true,
            ops: [300_002, 2],
            tag: 0,
            origin: 0,
        }],
        set_ops: vec![(70_001, [140_000, 6])],
        replace: vec![(150_002, 150_003 << 1)],
        ..Batch::default()
    }
}

#[test]
fn the_parallel_commit_equals_the_serial_one_and_unchanged_chunks_stay_shared() {
    let (base, m) = long_chain();
    let mut results = Vec::new();
    for t in [0usize, 1, 8, 16] {
        let mut ir = base.clone();
        let committed = {
            let (mut body, _) = BitBody::open(&mut ir, m, &Serial).unwrap();
            body.apply(&Serial, &chain_batch()).unwrap();
            if t == 0 {
                body.commit().unwrap().1
            } else {
                body.commit_with(&Threads(t)).unwrap().1
            }
        };
        // chunk 0 of the rows was not written: it is the allocation of the base
        assert!(
            ir.nodes.fanin.shares_chunk_with(&base.nodes.fanin, 0),
            "{t}"
        );
        assert!(
            ir.nodes.alive.shares_chunk_with(&base.nodes.alive, 0),
            "{t}"
        );
        assert!(ir.nodes.kind.shares_chunk_with(&base.nodes.kind, 0), "{t}");
        assert!(ir.nodes.kind.shares_chunk_with(&base.nodes.kind, 1), "{t}");
        // chunk 1 holds a changed operand, chunk 2 the dead row
        assert!(
            !ir.nodes.fanin.shares_chunk_with(&base.nodes.fanin, 1),
            "{t}"
        );
        assert!(
            !ir.nodes.alive.shares_chunk_with(&base.nodes.alive, 2),
            "{t}"
        );
        assert!(
            ir.nodes.alive.shares_chunk_with(&base.nodes.alive, 1),
            "{t}"
        );
        let changed = ir.nodes.fanin.changed_chunks(&base.nodes.fanin);
        results.push((ir, committed, changed));
    }
    let (first, c0, ch0) = &results[0];
    assert_eq!((c0.made, c0.killed), (1, 1));
    for (ir, c, ch) in &results[1..] {
        assert!(first.content_eq(ir));
        assert_eq!(c, c0);
        assert_eq!(ch, ch0, "the same chunks are copied");
    }
}

#[test]
fn a_parallel_commit_that_fails_has_written_nothing_and_fails_like_the_serial_one() {
    let (base, m) = long_chain();
    let msg = |par: Option<usize>| {
        let mut ir = base.clone();
        let (mut body, _) = BitBody::open(&mut ir, m, &Serial).unwrap();
        // row 70_001 reads a dead node at commit (the session killed it by hand)
        body.set_state(70_000, State::Dead);
        body.set_fanins(70_001, [140_000, 4]);
        let e = match par {
            None => body.commit().err().unwrap(),
            Some(t) => body.commit_with(&Threads(t)).err().unwrap(),
        };
        (e.message, ir.content_eq(&base))
    };
    let serial = msg(None);
    assert!(serial.1, "nothing written");
    assert_eq!(msg(Some(8)), serial);
}

/// Gate readers of node `n` (the entries that are gates).
fn gate_readers(b: &BitBody<&mut BitIr>, n: u32) -> Vec<u32> {
    b.readers(n)
        .iter()
        .filter(|&p| p & 1 == 0)
        .map(|p| p >> 1)
        .collect()
}

/// A batch with kills of gates nothing reads, replacements of ANDs read by ANDs, flips of XORs
/// read by ANDs and slots, and `set_ops` of ANDs (some of which make a duplicate key), all on
/// different nodes and all valid.
fn mixed_batch(rng: &mut Rng, b: &BitBody<&mut BitIr>, k: (usize, usize, usize, usize)) -> Batch {
    let bound = b.id_bound();
    let mut batch = Batch::default();
    let gate = |l: u32| !matches!(b.view(l), View::State(_) | View::Leaf | View::Const);
    let mut kills: Vec<u32> = (1..bound)
        .filter(|&l| gate(l) && b.readers(l).is_empty())
        .collect();
    kills.truncate(k.3);
    let (mut olds, mut news, mut affected): (Vec<u32>, Vec<u32>, BTreeSet<u32>) =
        (Vec::new(), Vec::new(), BTreeSet::new());
    let mut tries = 0;
    while olds.len() < k.0 && tries < 60 * k.0 {
        tries += 1;
        let old = 1 + rng.below(bound as usize - 1) as u32;
        let new = 1 + rng.below(old as usize - 1) as u32;
        if !matches!(b.view(old), View::And(_))
            || olds.contains(&old)
            || news.contains(&old)
            || affected.contains(&old)
            || kills.contains(&old)
            || new == old
            || olds.contains(&new)
            || kills.contains(&new)
            || matches!(b.view(new), View::State(_))
        {
            continue;
        }
        let readers = gate_readers(b, old);
        let bad = readers.iter().any(|&g| match b.view(g) {
            View::And(f) => {
                affected.contains(&g) || olds.contains(&g) || f.iter().any(|x| x >> 1 == new)
            }
            _ => true,
        });
        if bad {
            continue;
        }
        affected.extend(readers);
        olds.push(old);
        news.push(new);
        batch.replace.push((old, new << 1 | rng.below(2) as u32));
    }
    batch.replace.sort_unstable();
    for x in 1..bound {
        if batch.self_flips.len() >= k.1 {
            break;
        }
        let ok = matches!(b.view(x), View::Xor(_))
            && !news.contains(&x)
            && !kills.contains(&x)
            && gate_readers(b, x)
                .iter()
                .all(|&g| matches!(b.view(g), View::And(_)))
            && rng.below(3) == 0;
        if ok {
            batch.self_flips.push(x);
        }
    }
    let mut tries = 0;
    while batch.set_ops.len() < k.2 && tries < 60 * k.2 {
        tries += 1;
        let g = 1 + rng.below(bound as usize - 1) as u32;
        if !matches!(b.view(g), View::And(_))
            || olds.contains(&g)
            || kills.contains(&g)
            || batch.set_ops.iter().any(|e| e.0 == g)
            || g < 4
        {
            continue;
        }
        let pick = |rng: &mut Rng| 1 + rng.below(g as usize - 1) as u32;
        let (x, y) = (pick(rng), pick(rng));
        let usable = |n: u32| {
            !olds.contains(&n) && !kills.contains(&n) && !matches!(b.view(n), View::State(_))
        };
        if x == y || !usable(x) || !usable(y) {
            continue;
        }
        batch.set_ops.push((
            g,
            [x << 1 | rng.below(2) as u32, y << 1 | rng.below(2) as u32],
        ));
    }
    batch.set_ops.sort_unstable_by_key(|e| e.0);
    batch.kill = kills;
    batch
}

/// A net with XORs and dangling gates, a role on a replaced node, on a flipped XOR and on a
/// dangling gate, and the mixed batch applied at `par` and committed.
fn mixed_run<P: Par>(
    par: &P,
    seed: u64,
    gates: usize,
    k: (usize, usize, usize, usize),
) -> (ApplyState, Vec<Vec<u32>>, BitIr, Committed) {
    let (mut ir, m) = random_net_with(seed, 40, gates, 7, 8);
    let mut rng = Rng(seed ^ 0x77);
    let batch = {
        let mut c = ir.clone();
        let (b, _) = BitBody::open(&mut c, m, &Serial).unwrap();
        mixed_batch(&mut rng, &b, k)
    };
    let mut roles = vec![batch.replace[0].0, batch.self_flips[0]];
    let keep = {
        let mut c = ir.clone();
        let (b, _) = BitBody::open(&mut c, m, &Serial).unwrap();
        (1..b.id_bound())
            .find(|&l| {
                b.readers(l).is_empty() && !batch.kill.contains(&l) && b.view(l) != View::Leaf
            })
            .unwrap()
    };
    roles.push(keep);
    let ports: Vec<(Role, Lit)> = roles
        .iter()
        .enumerate()
        .map(|(i, &n)| (Role::Sum(i as u32), Lit::from_raw(n << 1)))
        .collect();
    ir.set_arith_ports(m, DpRegionId::new(0), ports);
    let (mut body, _) = BitBody::open(&mut ir, m, par).unwrap();
    body.apply(par, &batch).unwrap();
    let state = body.apply_state();
    let readers = body.open_state().readers;
    assert_eq!(
        readers,
        body.rebuilt_readers(),
        "the lists are in canonical order, whichever path made them"
    );
    let committed = body.commit_with(par).unwrap().1;
    (state, readers, ir, committed)
}

fn mixed_equal_at_every_thread_count(gates: usize, k: (usize, usize, usize, usize)) {
    let (s0, r0, ir0, c0) = mixed_run(&Serial, 5, gates, k);
    assert!(!s0.journal.is_empty() && !s0.pins.is_empty());
    assert!(!s0.died.is_empty() && !s0.touched.is_empty() && !s0.slot_dirty.is_empty());
    assert_eq!(c0.roles_dropped, 0, "the roles move, none is dropped");
    for t in [1, 8, 16] {
        let (s, r, ir, c) = mixed_run(&Threads(t), 5, gates, k);
        assert!(s == s0, "{t} threads: the session");
        assert!(r == r0, "{t} threads: the reader lists");
        assert!(ir.content_eq(&ir0), "{t} threads: the committed IR");
        assert_eq!(c, c0, "{t} threads");
    }
}

#[test]
fn roles_flips_kills_and_set_ops_give_the_same_result_at_1_8_and_16_threads_on_a_big_batch() {
    // many events: the lists are built again
    mixed_equal_at_every_thread_count(52_000, (2500, 40, 200, 6));
}

#[test]
fn a_small_mixed_batch_edits_the_lists_in_place_and_is_the_same_at_1_8_and_16_threads() {
    // few events (far below n/8): the incremental path
    mixed_equal_at_every_thread_count(52_000, (4, 2, 3, 2));
}

/// Inputs a, b, c; g = a & b and a duplicate d = a & b; h = g & c; k = d & c; all read.
fn duplicates() -> (BitIr, BModuleId) {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let [a, b, c] = [0, 1, 2].map(|i| ir.add_input(m, "i", i).unwrap());
    let g = ir.and(m, a, b, None).unwrap();
    let d = ir.and(m, a, b, None).unwrap();
    let h = ir.and(m, g, c, None).unwrap();
    let k = ir.and(m, d, c, None).unwrap();
    ir.add_output(m, "o0", 0, h).unwrap();
    ir.add_output(m, "o1", 0, k).unwrap();
    ir.add_output(m, "o2", 0, g).unwrap();
    ir.add_output(m, "o3", 0, d).unwrap();
    (ir, m)
}

#[test]
fn a_duplicate_takes_the_key_when_its_holder_dies() {
    let (mut ir, m) = duplicates();
    let (mut body, opened) = BitBody::open(&mut ir, m, &Serial).unwrap();
    // d (5) is a duplicate of g (4): the table holds g
    assert_eq!(opened.duplicates, vec![(5, 4)]);
    let key = Key::and(2, 4, 0);
    assert_eq!(body.table_get(&key), Some(4));
    // g is replaced by !a: its key leaves the table and d, which nothing edited, takes it
    body.apply(
        &Serial,
        &Batch {
            replace: vec![(4, 3)],
            ..Batch::default()
        },
    )
    .unwrap();
    assert_eq!(body.table_get(&key), Some(5));
    body.table_invariant().unwrap();
    // d is replaced by a: nothing holds the key
    body.apply(
        &Serial,
        &Batch {
            replace: vec![(5, 2)],
            ..Batch::default()
        },
    )
    .unwrap();
    assert_eq!(body.table_get(&key), None);
    body.table_invariant().unwrap();
}

#[test]
fn a_gate_that_takes_a_held_key_is_a_duplicate_and_a_lower_one_displaces_the_holder() {
    let (mut ir, m) = duplicates();
    let (mut body, _) = BitBody::open(&mut ir, m, &Serial).unwrap();
    // h (6) is set to the operands of g (4, 5 hold a & b already): the gate 6 becomes a duplicate
    // of 4, and when 4 then dies the key goes to the lower of the duplicates, 5
    body.apply(
        &Serial,
        &Batch {
            set_ops: vec![(6, [2, 4])],
            ..Batch::default()
        },
    )
    .unwrap();
    assert_eq!(body.table_get(&Key::and(2, 4, 0)), Some(4));
    body.table_invariant().unwrap();
    body.apply(
        &Serial,
        &Batch {
            replace: vec![(4, 3)],
            ..Batch::default()
        },
    )
    .unwrap();
    assert_eq!(body.table_get(&Key::and(2, 4, 0)), Some(5));
    body.table_invariant().unwrap();
}

/// The batch breaks the rule `what` (a message) and the session stays as it was.
fn refused(ir: &mut BitIr, m: BModuleId, batch: &Batch, what: &str) {
    let (mut body, _) = BitBody::open(ir, m, &Serial).unwrap();
    let before = body.apply_state();
    let e = body.apply(&Serial, batch).unwrap_err();
    assert_eq!(e.code(), BIT0101);
    assert!(e.message.contains(what), "{what}: {}", e.message);
    assert_eq!(body.apply_state(), before, "{what}: nothing was written");
}

/// g = a & b (4), h = g & c (5) read by o0, dangling x = a & c (6); the role is on x.
fn kill_net() -> (BitIr, BModuleId) {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let [a, b, c] = [0, 1, 2].map(|i| ir.add_input(m, "i", i).unwrap());
    let g = ir.and(m, a, b, None).unwrap();
    let h = ir.and(m, g, c, None).unwrap();
    let x = ir.and(m, a, c, None).unwrap();
    ir.add_output(m, "o0", 0, h).unwrap();
    ir.set_arith_ports(m, DpRegionId::new(0), vec![(Role::Sum(0), x)]);
    (ir, m)
}

#[test]
fn a_kill_of_a_node_that_a_gate_or_a_slot_that_stays_reads_is_refused() {
    let (mut ir, m) = kill_net();
    // h reads g and stays
    refused(
        &mut ir,
        m,
        &Batch {
            kill: vec![4],
            ..Batch::default()
        },
        "reads the killed node",
    );
    // the slot o0 reads h
    refused(
        &mut ir,
        m,
        &Batch {
            kill: vec![5],
            ..Batch::default()
        },
        "slot",
    );
    // a role holds x: pins hold on every delete path
    refused(
        &mut ir,
        m,
        &Batch {
            kill: vec![6],
            ..Batch::default()
        },
        "role reference",
    );
    // killing the reader too is fine for the gate (h is read by the slot, so h is replaced)
    let (mut body, _) = BitBody::open(&mut ir, m, &Serial).unwrap();
    body.apply(
        &Serial,
        &Batch {
            replace: vec![(5, 12)],
            kill: vec![4],
            ..Batch::default()
        },
    )
    .unwrap();
}

#[test]
fn a_made_or_given_operand_that_names_a_replaced_or_killed_node_is_refused() {
    let (mut ir, m) = kill_net();
    refused(
        &mut ir,
        m,
        &Batch {
            made: vec![NewGate {
                xor: false,
                ops: [2, 8],
                tag: 0,
                origin: 0,
            }],
            replace: vec![(4, 2)],
            ..Batch::default()
        },
        "replaced or killed",
    );
    refused(
        &mut ir,
        m,
        &Batch {
            set_ops: vec![(5, [8, 6])],
            replace: vec![(4, 2)],
            ..Batch::default()
        },
        "replaced or killed",
    );
    refused(
        &mut ir,
        m,
        &Batch {
            set_ops: vec![(5, [8, 6])],
            kill: vec![4],
            ..Batch::default()
        },
        "replaced or killed",
    );
    refused(
        &mut ir,
        m,
        &Batch {
            set_ops: vec![(5, [10, 6])],
            ..Batch::default()
        },
        "reads itself",
    );
}

#[test]
fn a_replacement_by_a_node_that_reads_the_replaced_node_is_a_self_loop_and_is_refused() {
    // g = a & b (4), h = g & c (5): g is replaced by h, which reads g
    let (mut ir, m) = kill_net();
    refused(
        &mut ir,
        m,
        &Batch {
            replace: vec![(4, 10)],
            ..Batch::default()
        },
        "read itself",
    );
}

/// Inputs a, b, c, d (1 to 4); g = a & b (5), m = g & c (6), y = m & d (7), an output reads y.
fn chain() -> (BitIr, BModuleId) {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let [a, b, c, d] = [0, 1, 2, 3].map(|i| ir.add_input(m, "i", i).unwrap());
    let g = ir.and(m, a, b, None).unwrap();
    let mm = ir.and(m, g, c, None).unwrap();
    let y = ir.and(m, mm, d, None).unwrap();
    ir.add_output(m, "o", 0, y).unwrap();
    (ir, m)
}

/// The loop cases: the batch and what each one closes.
fn loop_cases() -> Vec<(Batch, &'static str)> {
    vec![
        // m reads y, y reads m
        (
            Batch {
                replace: vec![(5, 14)],
                ..Batch::default()
            },
            "replacement through an intermediate gate",
        ),
        // z = a & y is made; g is replaced by z: m reads z, z reads y, y reads m
        (
            Batch {
                made: vec![NewGate {
                    xor: false,
                    ops: [2, 14],
                    tag: 0,
                    origin: 0,
                }],
                replace: vec![(5, 16)],
                ..Batch::default()
            },
            "loop through a made gate",
        ),
        // m is given y and c: m reads y, y reads m
        (
            Batch {
                set_ops: vec![(6, [14, 6])],
                ..Batch::default()
            },
            "loop through set_ops",
        ),
    ]
}

#[test]
fn a_batch_that_closes_a_loop_is_refused_before_a_write_at_any_thread_count() {
    for (batch, what) in loop_cases() {
        for t in [0usize, 8] {
            let (mut ir, m) = chain();
            let (mut body, _) = BitBody::open(&mut ir, m, &Serial).unwrap();
            let before = body.apply_state();
            let e = if t == 0 {
                body.apply(&Serial, &batch).unwrap_err()
            } else {
                body.apply(&Threads(t), &batch).unwrap_err()
            };
            assert_eq!(e.code(), BIT0101, "{what}");
            assert!(e.message.contains("closes a loop"), "{what}: {}", e.message);
            assert_eq!(body.apply_state(), before, "{what}: nothing was written");
        }
    }
}

#[test]
fn without_the_loop_check_the_same_batches_go_through() {
    // the mutation behind the test above: with `no_loop_check` every case is accepted
    for (batch, what) in loop_cases() {
        let (mut ir, m) = chain();
        let (mut body, _) = BitBody::open(&mut ir, m, &Serial).unwrap();
        let faults = ApplyFaults {
            no_loop_check: true,
            ..ApplyFaults::default()
        };
        assert!(body.apply_with(&Serial, &batch, faults).is_ok(), "{what}");
    }
}

#[test]
fn a_batch_on_a_long_chain_with_no_loop_passes_the_check() {
    // a body of 150,000 XORs is many narrow waves
    let (mut ir, m) = long_chain();
    let (mut body, _) = BitBody::open(&mut ir, m, &Serial).unwrap();
    body.apply(&Threads(8), &chain_batch()).unwrap();
}
