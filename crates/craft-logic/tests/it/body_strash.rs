//! Pass 1 of the structural hashing of a module (`craft_logic::body_strash`): every fold rule with a
//! positive and a negative case and a fault that fails it, the representative (the first gate in
//! topological order), the roles, equal results at 1, 8 and 16 threads, the parity inputs against
//! `IncAig::from_aig` and `cleanup_dangling`, every small XAG, and random XAGs proved by an `craft-sat`
//! miter. The function of every result is checked by `craft-sim` (through `IncAig::simulate`).

#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    clippy::cast_possible_truncation,
    reason = "a failed unwrap is a failed test; literals read best as a, b, c; sizes are small"
)]

use craft_bit::aiger::{aig_to_module, module_to_aig};
use craft_bit::{ApplyFaults, BIT0007, BModuleId, BitBody, BitIr, Counts, Lit, NodeKind, View};
use craft_core::id::DpRegionId;
use craft_db::Role;
use craft_kernel::{Job, run_at};
use craft_logic::prelude::*;
use craft_logic::{
    KernelPar, Kind, LocalLit, Pass1Report, StrashFaults, StrashKey, StrashOpts, from_aig,
    isomorphic, parity, strash_module, strash_pass1_held, strash_pass1_with,
};
use craft_sat::{BatSolver, Budget, SatResult, SatSolver, gates};

use super::apply::{Rng, net_of, simulate};

fn opts() -> StrashOpts {
    StrashOpts::default()
}

/// Runs pass 1 on a copy, checks the table of the session and commits.
pub(super) fn run_with(
    ir: &BitIr,
    m: BModuleId,
    o: StrashOpts,
    faults: StrashFaults,
) -> (BitIr, Pass1Report) {
    let mut c = ir.clone();
    let report = {
        let (mut body, _) = BitBody::open_counts(&mut c, m, &KernelPar).unwrap();
        let r = strash_pass1_with(&mut body, &KernelPar, o, faults).unwrap();
        if !faults.max_id_wins && !faults.merge_across_tags {
            table_holds(&body).unwrap();
        }
        body.commit_with(&KernelPar).unwrap();
        r
    };
    (c, report)
}

/// The pass and the error it gives, when it gives one (for the faults that break the batch).
pub(super) fn try_run(ir: &BitIr, m: BModuleId, faults: StrashFaults) -> Option<BitIr> {
    let mut c = ir.clone();
    {
        let (mut body, _) = BitBody::open_counts(&mut c, m, &KernelPar).unwrap();
        strash_pass1_with(&mut body, &KernelPar, opts(), faults).ok()?;
        body.commit_with(&KernelPar).ok()?;
    }
    Some(c)
}

/// The key of local node `l` when it is a gate that keeps a key.
fn key_of(body: &BitBody<&mut BitIr, Counts>, l: u32) -> Option<craft_bit::hash::Key> {
    let tag = body.tag(l);
    match body.view(l) {
        View::And([a, b]) => {
            Some(StrashKey::and(LocalLit::from_raw(a), LocalLit::from_raw(b), tag).raw())
        }
        View::Xor([a, b]) => Some(
            StrashKey::xor(LocalLit::from_raw(a), LocalLit::from_raw(b), tag)
                .0
                .raw(),
        ),
        _ => None,
    }
}

/// The invariant of the table that the pass leaves (the flow pass after it relies on it): every
/// live gate has a key; the table holds it, at the lowest gate with that key; and the table has no
/// other entry.
pub(super) fn table_holds(body: &BitBody<&mut BitIr, Counts>) -> Result<(), String> {
    let mut keys = std::collections::BTreeSet::new();
    for l in 1..body.id_bound() {
        let Some(k) = key_of(body, l) else { continue };
        let Some(h) = body.table_get(&k) else {
            return Err(format!("the key of gate {l} is missing"));
        };
        if h > l || key_of(body, h) != Some(k) {
            return Err(format!(
                "gate {l}: the table holds {h}, not the lowest live gate"
            ));
        }
        keys.insert(format!("{k:?}"));
    }
    if body.table_len() != keys.len() {
        return Err(format!(
            "{} entries for {} keys of live gates",
            body.table_len(),
            keys.len()
        ));
    }
    Ok(())
}

fn run(ir: &BitIr, m: BModuleId) -> (BitIr, Pass1Report) {
    run_with(ir, m, opts(), StrashFaults::default())
}

/// The live ANDs and XORs of a module.
pub(super) fn counts(ir: &BitIr, m: BModuleId) -> (usize, usize) {
    let (mut a, mut x) = (0, 0);
    for n in ir.nodes_of(m) {
        if !ir.is_alive(n) {
            continue;
        }
        match ir.node_kind(n) {
            NodeKind::And => a += 1,
            NodeKind::Xor => x += 1,
            _ => {}
        }
    }
    (a, x)
}

/// The function of the module before and after is the same, by `craft-sim`.
pub(super) fn same_function(before: &BitIr, after: &BitIr, m: BModuleId) -> bool {
    simulate(&mut before.clone(), m) == simulate(&mut after.clone(), m)
}

/// A module with `n` inputs; `build` makes the gates and returns the outputs.
pub(super) fn module(
    n: u32,
    build: impl FnOnce(&mut BitIr, BModuleId, &[Lit]) -> Vec<Lit>,
) -> (BitIr, BModuleId) {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let ins: Vec<Lit> = (0..n).map(|i| ir.add_input(m, "i", i).unwrap()).collect();
    let outs = build(&mut ir, m, &ins);
    for (k, o) in outs.into_iter().enumerate() {
        ir.add_output(m, "o", k as u32, o).unwrap();
    }
    (ir, m)
}

pub(super) fn faulty(f: impl Fn(&mut StrashFaults)) -> StrashFaults {
    let mut x = StrashFaults::default();
    f(&mut x);
    x
}

// ---- the folds of an AND ----

/// `x & !x` is 0.
fn contradiction() -> (BitIr, BModuleId) {
    module(2, |ir, m, i| {
        vec![ir.and(m, i[0], i[0].not(), None).unwrap()]
    })
}

#[test]
fn an_and_of_a_signal_and_its_complement_is_the_constant_0() {
    let (ir, m) = contradiction();
    let (after, rep) = run(&ir, m);
    assert_eq!((counts(&after, m), rep.folded), ((0, 0), 1));
    assert!(same_function(&ir, &after, m));
    // the constant is 0, not 1
    let x = net_of(&after, m);
    assert_eq!(x.output(0), craft_logic::LocalLit::FALSE);
}

#[test]
fn an_and_of_two_different_signals_stays() {
    let (ir, m) = module(2, |ir, m, i| {
        vec![ir.and(m, i[0], i[1].not(), None).unwrap()]
    });
    let (after, rep) = run(&ir, m);
    assert_eq!((counts(&after, m), rep.folded, rep.merged), ((1, 0), 0, 0));
}

#[test]
fn the_fault_wrong_constant_fails_the_contradiction() {
    let (ir, m) = contradiction();
    let (after, _) = run_with(&ir, m, opts(), faulty(|f| f.wrong_constant = true));
    assert!(!same_function(&ir, &after, m));
}

#[test]
fn an_and_of_equal_operands_is_the_operand_and_an_and_with_the_constant_is_folded() {
    let (ir, m) = module(2, |ir, m, i| {
        vec![
            ir.and(m, i[0], i[0], None).unwrap(),
            ir.and(m, i[1], Lit::TRUE, None).unwrap(),
            ir.and(m, i[1], Lit::FALSE, None).unwrap(),
        ]
    });
    let (after, rep) = run(&ir, m);
    assert_eq!((counts(&after, m), rep.folded), ((0, 0), 3));
    assert!(same_function(&ir, &after, m));
    let x = net_of(&after, m);
    assert_eq!(x.output(0), x.input(0));
    assert_eq!(x.output(1), x.input(1));
    assert_eq!(x.output(2), craft_logic::LocalLit::FALSE);
}

// ---- the two-level identities ----

/// `(a & b) & (!a & c)` is 0 (a contradiction between the operands of the operands).
fn two_level_contradiction() -> (BitIr, BModuleId) {
    module(3, |ir, m, i| {
        let g1 = ir.and(m, i[0], i[1], None).unwrap();
        let g2 = ir.and(m, i[0].not(), i[2], None).unwrap();
        vec![ir.and(m, g1, g2, None).unwrap()]
    })
}

#[test]
fn a_contradiction_between_the_operands_of_the_operands_is_0() {
    let (ir, m) = two_level_contradiction();
    let (after, rep) = run(&ir, m);
    assert_eq!(counts(&after, m), (0, 0), "{rep:?}");
    assert!(same_function(&ir, &after, m));
}

#[test]
fn operands_of_operands_that_do_not_clash_stay() {
    let (ir, m) = module(4, |ir, m, i| {
        let g1 = ir.and(m, i[0], i[1], None).unwrap();
        let g2 = ir.and(m, i[2], i[3], None).unwrap();
        vec![ir.and(m, g1, g2, None).unwrap()]
    });
    let (after, _) = run(&ir, m);
    assert_eq!(counts(&after, m), (3, 0));
}

#[test]
fn the_fault_two_level_off_fails_the_contradiction_between_operands_of_operands() {
    let (ir, m) = two_level_contradiction();
    let (after, _) = run_with(&ir, m, opts(), faulty(|f| f.two_level_off = true));
    assert_eq!(counts(&after, m), (3, 0));
    // and so does the setting
    let (after, _) = run_with(
        &ir,
        m,
        StrashOpts {
            two_level: false,
            ..opts()
        },
        StrashFaults::default(),
    );
    assert_eq!(counts(&after, m), (3, 0));
}

/// `(a & b) & a` is `a & b` (subsumption).
fn subsumption() -> (BitIr, BModuleId) {
    module(2, |ir, m, i| {
        let g = ir.and(m, i[0], i[1], None).unwrap();
        vec![ir.and(m, g, i[0], None).unwrap()]
    })
}

#[test]
fn an_operand_that_holds_in_the_other_operand_folds_to_it() {
    let (ir, m) = subsumption();
    let (after, _) = run(&ir, m);
    assert_eq!(counts(&after, m), (1, 0));
    assert!(same_function(&ir, &after, m));
    let (after, _) = run_with(&ir, m, opts(), faulty(|f| f.two_level_off = true));
    assert_eq!(counts(&after, m), (2, 0));
}

/// `!(a & b) & a` is `a & !b` (substitution): the gate gets other operands.
fn substitution() -> (BitIr, BModuleId) {
    module(2, |ir, m, i| {
        let g = ir.and(m, i[0], i[1], None).unwrap();
        vec![ir.and(m, g.not(), i[0], None).unwrap()]
    })
}

#[test]
fn the_substitution_rule_gives_the_gate_the_operands_of_the_identity() {
    let (ir, m) = substitution();
    let (after, rep) = run(&ir, m);
    // the inner AND is read by nothing now and is swept
    assert_eq!((counts(&after, m), rep.substituted), ((1, 0), 1));
    assert!(same_function(&ir, &after, m));
    let o = after
        .nodes_of(m)
        .into_iter()
        .find(|&n| after.is_alive(n) && after.node_kind(n) == NodeKind::And)
        .unwrap();
    let f = after.fanins(o);
    let ins: Vec<Lit> = (0..2)
        .map(|k| Lit::new(after.nodes_of(m)[k], false))
        .collect();
    let mut want = [ins[0], ins[1].not()];
    want.sort();
    assert_eq!(f, want);
    let (after, _) = run_with(&ir, m, opts(), faulty(|f| f.two_level_off = true));
    assert_eq!(counts(&after, m), (2, 0));
}

#[test]
fn a_later_gate_reads_the_operands_the_substitution_gave() {
    // o = !(a & b) & a is a & !b; p = o & !b is o only when p reads the new operands of o
    let (ir, m) = module(2, |ir, m, i| {
        let g = ir.and(m, i[0], i[1], None).unwrap();
        let o = ir.and(m, g.not(), i[0], None).unwrap();
        vec![ir.and(m, o, i[1].not(), None).unwrap()]
    });
    let (after, _) = run(&ir, m);
    assert_eq!(counts(&after, m), (1, 0));
    assert!(same_function(&ir, &after, m));
    let (after, _) = run_with(&ir, m, opts(), faulty(|f| f.side_map_unread = true));
    assert_eq!(counts(&after, m).0, 2);
}

// ---- regions ----

#[allow(
    clippy::unnecessary_wraps,
    reason = "the builders take the region as an option"
)]
fn region(k: u32) -> Option<DpRegionId> {
    Some(DpRegionId::new(k))
}

#[test]
fn a_fold_does_not_read_into_another_region() {
    // g is in region 1, the gate that would substitute through it is in region 2
    let build = |tag: u32| {
        module(2, |ir, m, i| {
            let g = ir.and(m, i[0], i[1], region(1)).unwrap();
            vec![ir.and(m, g.not(), i[0], region(tag)).unwrap()]
        })
    };
    let (ir, m) = build(2);
    let (after, _) = run(&ir, m);
    assert_eq!(counts(&after, m), (2, 0), "the other region is not read");
    let (after, _) = run_with(&ir, m, opts(), faulty(|f| f.fold_across_tags = true));
    assert_eq!(counts(&after, m), (1, 0), "the fault reads across");
    // the same region folds
    let (ir, m) = build(1);
    let (after, _) = run(&ir, m);
    assert_eq!(counts(&after, m), (1, 0));
}

#[test]
fn gates_of_different_regions_do_not_merge() {
    let build = |t: u32| {
        module(2, |ir, m, i| {
            vec![
                ir.and(m, i[0], i[1], region(1)).unwrap(),
                ir.and(m, i[0], i[1], region(t)).unwrap(),
            ]
        })
    };
    let (ir, m) = build(2);
    assert_eq!(counts(&run(&ir, m).0, m), (2, 0));
    let (after, _) = run_with(&ir, m, opts(), faulty(|f| f.merge_across_tags = true));
    assert_eq!(counts(&after, m), (1, 0));
    let (ir, m) = build(1);
    assert_eq!(counts(&run(&ir, m).0, m), (1, 0));
}

// ---- the representative ----

#[test]
fn equal_gates_merge_into_the_first_and_the_fault_takes_the_last() {
    let mut g = Vec::new();
    let (ir, m) = module(2, |ir, m, i| {
        for _ in 0..3 {
            g.push(ir.and(m, i[0], i[1], None).unwrap());
        }
        g.clone()
    });
    let (after, rep) = run(&ir, m);
    assert_eq!((counts(&after, m), rep.merged), ((1, 0), 2));
    assert!(after.is_alive(g[0].node()));
    assert!(!after.is_alive(g[1].node()) && !after.is_alive(g[2].node()));
    let (after, _) = run_with(&ir, m, opts(), faulty(|f| f.max_id_wins = true));
    assert!(after.is_alive(g[2].node()) && !after.is_alive(g[0].node()));
}

#[test]
fn the_winner_is_the_first_by_wave_and_then_by_id_across_waves() {
    // u = a & b (wave 1); v = !u & a (wave 2) folds to the key of y = a & !b (wave 1) and has the
    // lower id: y is the representative because it is in the earlier wave
    let mut ids = Vec::new();
    let (ir, m) = module(2, |ir, m, i| {
        let u = ir.and(m, i[0], i[1], None).unwrap();
        let v = ir.and(m, u.not(), i[0], None).unwrap();
        let y = ir.and(m, i[0], i[1].not(), None).unwrap();
        ids = vec![u, v, y];
        vec![v, y]
    });
    let (after, rep) = run(&ir, m);
    assert_eq!((counts(&after, m), rep.merged), ((1, 0), 1));
    assert!(
        after.is_alive(ids[2].node()),
        "y, the gate of the earlier wave"
    );
    assert!(!after.is_alive(ids[1].node()));
    assert!(same_function(&ir, &after, m));
}

#[test]
fn a_gate_of_an_earlier_wave_wins_over_a_lower_id_of_a_later_wave() {
    // y = a & !t is made before v and has the lower id, but it is in wave 3 (t is in wave 2, the
    // constant gate w in wave 1) and v = !u & a is in wave 2: both have the key (a, !b) after
    // their folds, and the representative is v, the higher id of the earlier wave
    let mut ids = Vec::new();
    let (ir, m) = module(3, |ir, m, i| {
        let u = ir.and(m, i[0], i[1], None).unwrap();
        let w = ir.and(m, i[2], i[2].not(), None).unwrap();
        let t = ir.xor(m, w, i[1], None).unwrap();
        let y = ir.and(m, i[0], t.not(), None).unwrap();
        let v = ir.and(m, u.not(), i[0], None).unwrap();
        assert!(y.node() < v.node());
        ids = vec![u, v, y];
        vec![v, y]
    });
    let (after, rep) = run(&ir, m);
    assert!(rep.merged >= 1, "{rep:?}");
    assert_eq!(counts(&after, m), (1, 0));
    assert!(after.is_alive(ids[1].node()), "v is in the earlier wave");
    assert!(!after.is_alive(ids[2].node()));
    assert!(same_function(&ir, &after, m));
}

// ---- the folds of an XOR ----

#[test]
fn xor_folds_equal_complement_and_constant_operands() {
    let (ir, m) = module(2, |ir, m, i| {
        vec![
            ir.xor(m, i[0], i[0], None).unwrap(),
            ir.xor(m, i[0], i[0].not(), None).unwrap(),
            ir.xor(m, i[1], Lit::FALSE, None).unwrap(),
            ir.xor(m, i[1], Lit::TRUE, None).unwrap(),
        ]
    });
    let (after, rep) = run(&ir, m);
    assert_eq!((counts(&after, m), rep.folded), ((0, 0), 4));
    assert!(same_function(&ir, &after, m));
    let x = net_of(&after, m);
    assert_eq!(x.output(2), x.input(1));
    assert_eq!(x.output(3), x.input(1).not());
}

#[test]
fn an_xor_that_folds_to_a_complemented_literal_keeps_the_complement() {
    // q reads !g twice and is replaced by !g; q ^ 0 is !g
    let (ir, m) = module(2, |ir, m, i| {
        let g = ir.and(m, i[0], i[1], None).unwrap();
        let q = ir.and(m, g.not(), g.not(), None).unwrap();
        vec![ir.xor(m, q, Lit::FALSE, None).unwrap()]
    });
    let (after, rep) = run(&ir, m);
    assert_eq!((counts(&after, m), rep.folded), ((1, 0), 2));
    assert!(same_function(&ir, &after, m));
    let (bad, _) = run_with(&ir, m, opts(), faulty(|f| f.xor_polarity_lost = true));
    assert!(!same_function(&ir, &bad, m));
}

#[test]
fn an_xor_of_other_signals_stays_and_equal_xors_merge() {
    let (ir, m) = module(3, |ir, m, i| {
        vec![
            ir.xor(m, i[0], i[1], None).unwrap(),
            ir.xor(m, i[0], i[1].not(), None).unwrap(),
            ir.xor(m, i[0], i[2], None).unwrap(),
        ]
    });
    let (after, rep) = run(&ir, m);
    assert_eq!((counts(&after, m), rep.merged), ((0, 2), 1));
    assert!(same_function(&ir, &after, m));
}

/// `r = q ^ c` where `q` is replaced by `!i0` (a tie of `!g`, `g` a tie of `i0`) against
/// `s = g2 ^ c` where `g2` is `i0` (a tie of `g`): both XORs are in wave 3 and have one key; `r`
/// has the odd polarity. One XOR is left, in either order.
fn xor_with_a_replaced_operand(s_first: bool) -> (BitIr, BModuleId, [Lit; 2]) {
    let mut ids = [Lit::FALSE; 2];
    let (ir, m) = module(3, |ir, m, i| {
        let g = ir.and(m, i[0], i[0], None).unwrap();
        let g2 = ir.and(m, g, g, None).unwrap();
        let q = ir.and(m, g.not(), g.not(), None).unwrap();
        let (r, s);
        if s_first {
            s = ir.xor(m, g2, i[2], None).unwrap();
            r = ir.xor(m, q, i[2], None).unwrap();
        } else {
            r = ir.xor(m, q, i[2], None).unwrap();
            s = ir.xor(m, g2, i[2], None).unwrap();
        }
        // readers of both, and an AND that reads the polarity
        let rd = ir.and(m, r, i[0], None).unwrap();
        ids = [r, s];
        vec![r, s, rd]
    });
    (ir, m, ids)
}

#[test]
fn an_xor_of_a_replaced_operand_keeps_its_polarity_in_either_order() {
    for s_first in [false, true] {
        let (ir, m, _) = xor_with_a_replaced_operand(s_first);
        let (after, rep) = run(&ir, m);
        assert_eq!(
            counts(&after, m).1,
            1,
            "one XOR, s_first {s_first}: {rep:?}"
        );
        assert_eq!(rep.merged, 1);
        // the XOR over the replaced operand has the odd polarity: it is the winner (and the row
        // is flipped) when it comes first, the loser when it comes second
        assert_eq!(rep.flipped, u32::from(!s_first), "s_first {s_first}");
        assert!(same_function(&ir, &after, m), "s_first {s_first}");
        let x = net_of(&after, m);
        assert!(equal_by_miter(&net_of(&ir, m), &x));
        // the fault: the batch is refused (an odd row) or the function is wrong
        let lost = try_run(&ir, m, faulty(|f| f.xor_polarity_lost = true));
        assert!(
            lost.is_none_or(|a| !same_function(&ir, &a, m)),
            "the fault, s_first {s_first}"
        );
        // a winner that is not flipped leaves its readers wrong, or the batch is refused
        let no_flip = try_run(&ir, m, faulty(|f| f.drop_self_flip = true));
        if s_first {
            assert!(no_flip.is_some_and(|a| same_function(&ir, &a, m)));
        } else {
            assert!(no_flip.is_none_or(|a| !same_function(&ir, &a, m)));
        }
    }
}

// ---- roles ----

#[test]
fn an_unread_role_that_folds_to_a_gate_keeps_that_gate() {
    // h = z & z holds Sum(0) and nothing reads it; z = a & b is read by h only
    let mut ids = Vec::new();
    let (mut ir, m) = module(2, |ir, m, i| {
        let z = ir.and(m, i[0], i[1], None).unwrap();
        let h = ir.and(m, z, z, None).unwrap();
        ids = vec![z, h];
        vec![]
    });
    let r = DpRegionId::new(0);
    ir.set_arith_ports(m, r, vec![(Role::Sum(0), ids[1])]);
    let (after, _) = run(&ir, m);
    assert!(after.is_alive(ids[0].node()), "z is kept");
    assert_eq!(after.arith_ports(m, r), &[(Role::Sum(0), ids[0])]);
    let (bad, _) = run_with(
        &ir,
        m,
        opts(),
        faulty(|f| {
            f.apply = ApplyFaults {
                roles_not_moved: true,
                ..ApplyFaults::default()
            }
        }),
    );
    assert!(!bad.is_alive(ids[0].node()) || bad.arith_ports(m, r) != [(Role::Sum(0), ids[0])]);
}

#[test]
fn a_role_whose_key_is_lost_to_an_unread_duplicate_keeps_the_duplicate() {
    let mut ids = Vec::new();
    let (mut ir, m) = module(2, |ir, m, i| {
        let y = ir.and(m, i[0], i[1], None).unwrap();
        let x = ir.and(m, i[0], i[1], None).unwrap();
        ids = vec![y, x];
        vec![]
    });
    let r = DpRegionId::new(0);
    ir.set_arith_ports(m, r, vec![(Role::Sum(0), ids[1])]);
    let (after, _) = run(&ir, m);
    assert!(after.is_alive(ids[0].node()), "y is kept for the role");
    assert!(!after.is_alive(ids[1].node()));
    assert_eq!(after.arith_ports(m, r), &[(Role::Sum(0), ids[0])]);
    let (bad, _) = run_with(
        &ir,
        m,
        opts(),
        faulty(|f| {
            f.apply = ApplyFaults {
                roles_not_moved: true,
                ..ApplyFaults::default()
            }
        }),
    );
    assert!(!bad.is_alive(ids[0].node()));
}

#[test]
fn the_fault_keep_dangling_leaves_the_gates_that_nothing_reads() {
    let (ir, m) = module(3, |ir, m, i| {
        let g = ir.and(m, i[0], i[1], None).unwrap();
        let _unread = ir.and(m, g, i[2], None).unwrap();
        vec![g]
    });
    assert_eq!(counts(&run(&ir, m).0, m), (1, 0));
    let (bad, _) = run_with(
        &ir,
        m,
        opts(),
        faulty(|f| {
            f.apply = ApplyFaults {
                no_sweep: true,
                ..ApplyFaults::default()
            }
        }),
    );
    assert_eq!(counts(&bad, m), (2, 0));
}

// ---- random networks ----

/// `inputs` inputs and `gates` gates over a small window of earlier signals (so duplicates, ties
/// and two-level folds are common), every third gate an XOR; random outputs.
pub(super) fn random_net(
    seed: u64,
    inputs: u32,
    gates: usize,
    outputs: usize,
) -> (BitIr, BModuleId) {
    module(inputs, |ir, m, ins| {
        let mut rng = Rng(seed | 1);
        let mut sig: Vec<Lit> = ins.to_vec();
        for _ in 0..gates {
            let lo = sig.len().saturating_sub(24);
            let a = sig[lo + rng.below(sig.len() - lo)];
            let b = sig[lo + rng.below(sig.len() - lo)];
            let a = Lit::from_raw(a.raw() ^ rng.below(2) as u32);
            let b = Lit::from_raw(b.raw() ^ rng.below(2) as u32);
            let g = if rng.below(3) == 0 {
                ir.xor(m, a, b, None).unwrap()
            } else {
                ir.and(m, a, b, None).unwrap()
            };
            sig.push(g);
        }
        (0..outputs)
            .map(|_| sig[ins.len() + rng.below(gates)])
            .collect()
    })
}

/// The proof by `craft-sat`: the miter of the two networks.
pub(super) fn equal_by_miter<A: Storage, B: Storage>(a: &A, b: &B) -> bool {
    fn build<S: Storage>(
        x: &S,
        s: &mut BatSolver,
        zero: craft_sat::Var,
        inputs: &[craft_sat::Var],
    ) -> Vec<craft_sat::Lit> {
        // one variable for every node first: the rows of a session are not in topological order
        let at: Vec<craft_sat::Var> = (0..x.num_ids())
            .map(|n| {
                if n == 0 {
                    zero
                } else if let Some(i) = (0..x.num_inputs()).find(|&i| x.input_node(i) == n) {
                    inputs[i as usize]
                } else {
                    s.new_var()
                }
            })
            .collect();
        let lit = |l: craft_logic::LocalLit| {
            let v = at[l.node() as usize];
            if l.is_compl() {
                craft_sat::Lit::neg(v)
            } else {
                craft_sat::Lit::pos(v)
            }
        };
        for n in 0..x.num_ids() {
            let Some(g) = x.gate_of(n) else { continue };
            let out = craft_sat::Lit::pos(at[n as usize]);
            let (p, q) = (lit(g.fanins[0]), lit(g.fanins[1]));
            match g.kind {
                Kind::And => gates::add_and(s, out, p, q),
                Kind::Xor => gates::add_xor(s, out, p, q),
            }
        }
        (0..x.num_outputs()).map(|k| lit(x.output(k))).collect()
    }
    assert_eq!(a.num_inputs(), b.num_inputs());
    assert_eq!(a.num_outputs(), b.num_outputs());
    let mut s = BatSolver::new();
    let zero = s.new_var();
    s.add_clause(&[craft_sat::Lit::neg(zero)]);
    let inputs: Vec<_> = (0..a.num_inputs()).map(|_| s.new_var()).collect();
    let (oa, ob) = (
        build(a, &mut s, zero, &inputs),
        build(b, &mut s, zero, &inputs),
    );
    let mut diffs = Vec::new();
    for (p, q) in oa.iter().zip(&ob) {
        let d = s.new_var();
        gates::add_xor(&mut s, craft_sat::Lit::pos(d), *p, *q);
        diffs.push(craft_sat::Lit::pos(d));
    }
    s.add_clause(&diffs);
    matches!(
        s.solve(&[], Budget::conflicts(1_000_000), &Job::default()),
        Ok(SatResult::Unsat(_))
    )
}

/// Nothing is left to do: a second run changes nothing.
fn is_fixed_point(ir: &BitIr, m: BModuleId) -> bool {
    let (again, rep) = run(ir, m);
    let quiet = (rep.folded, rep.merged, rep.substituted, rep.flipped) == (0, 0, 0, 0)
        && rep.applied.replaced == 0
        && rep.applied.set_ops == 0
        && rep.applied.swept == 0;
    quiet && again.content_eq(ir)
}

/// The gates that pass 1 holds for pass 2 (an inner AND of a shape that pass 2 recovers): a
/// second run of pass 1 alone may decide them again, so only a module without held gates is a
/// fixed point of pass 1.
fn held_count(ir: &BitIr, m: BModuleId) -> usize {
    let mut c = ir.clone();
    let (mut body, _) = BitBody::open_counts(&mut c, m, &KernelPar).unwrap();
    strash_pass1_held(&mut body, &KernelPar, opts(), StrashFaults::default())
        .unwrap()
        .1
        .len()
}

/// Both passes on a copy, then commit.
fn strash_all(ir: &BitIr, m: BModuleId) -> BitIr {
    let mut c = ir.clone();
    {
        let (mut body, _) = BitBody::open_counts(&mut c, m, &KernelPar).unwrap();
        strash_module(&mut body, &KernelPar, opts()).unwrap();
        body.commit_with(&KernelPar).unwrap();
    }
    c
}

/// A module with a held gate is a fixed point of both passes together (pass 1 alone is not one:
/// it leaves the held gate for pass 2); any other is a fixed point of pass 1.
fn is_fixed_point_of_the_pass(ir: &BitIr, after: &BitIr, m: BModuleId) -> bool {
    if held_count(ir, m) == 0 {
        return is_fixed_point(after, m);
    }
    let once = strash_all(ir, m);
    strash_all(&once, m).content_eq(&once)
}

#[test]
fn random_networks_keep_their_function_by_a_miter_and_a_second_run_changes_nothing() {
    let mut folds = 0;
    for seed in 1..=40_u64 {
        let (ir, m) = random_net(seed * 7919, 6, 220, 12);
        let (after, rep) = run(&ir, m);
        folds += rep.folded + rep.merged;
        let (xa, xb) = (net_of(&ir, m), net_of(&after, m));
        assert!(equal_by_miter(&xa, &xb), "seed {seed}");
        assert!(same_function(&ir, &after, m), "seed {seed}");
        assert!(
            is_fixed_point_of_the_pass(&ir, &after, m),
            "seed {seed}: not a fixed point"
        );
    }
    assert!(
        folds > 400,
        "{folds} folds and merges: the networks are too tame"
    );
}

/// `layers` layers of `width` gates; the gates of a layer read the first `hot` gates of the layer
/// before (the inputs for the first), so most pairs repeat and the keys are contended; a third are
/// XORs; some gates read one signal twice. Every gate of the last layer and the hot gates of
/// every layer are outputs.
pub(super) fn layered_net(
    seed: u64,
    layers: usize,
    width: usize,
    hot: usize,
) -> (BitIr, BModuleId) {
    module(16, |ir, m, ins| {
        let mut rng = Rng(seed | 1);
        let mut prev: Vec<Lit> = ins.to_vec();
        let mut outs = Vec::new();
        for l in 0..layers {
            let h = hot.min(prev.len());
            let mut cur = Vec::with_capacity(width);
            for _ in 0..width {
                let a = prev[rng.below(h)];
                let b = if rng.below(50) == 0 {
                    a
                } else {
                    prev[rng.below(h)]
                };
                let a = Lit::from_raw(a.raw() ^ rng.below(2) as u32);
                let b = Lit::from_raw(b.raw() ^ rng.below(2) as u32);
                cur.push(if rng.below(3) == 0 {
                    ir.xor(m, a, b, None).unwrap()
                } else {
                    ir.and(m, a, b, None).unwrap()
                });
            }
            outs.extend(cur.iter().take(hot).copied());
            if l + 1 == layers {
                outs.extend(cur.iter().copied());
            }
            prev = cur;
        }
        outs
    })
}

#[test]
fn waves_are_cut_into_tasks_and_the_result_is_the_same_at_1_8_and_16_threads() {
    let (ir, m) = layered_net(99, 14, 4000, 40);
    let small = StrashOpts {
        task_cost: 256,
        inline_wave: 64,
        ..opts()
    };
    let want = run_at(1, || run_with(&ir, m, small, StrashFaults::default())).unwrap();
    // the waves really split: the keys of a wave are offered by many tasks at once (the
    // pending bit, `find_or_insert_min` and `offer_min` all run concurrently)
    assert!(want.1.split_phases >= 2 * 13, "{:?}", want.1);
    assert!(
        want.1.tasks >= 20 * u64::from(want.1.split_phases),
        "{:?}",
        want.1
    );
    assert!(want.1.merged + want.1.folded > 20_000, "{:?}", want.1);
    assert!(want.1.flipped > 0 && want.1.substituted > 0, "{:?}", want.1);
    for n in [8, 16] {
        let got = run_at(n, || run_with(&ir, m, small, StrashFaults::default())).unwrap();
        assert!(got.0.content_eq(&want.0), "{n} threads: the IR");
        assert_eq!(got.1, want.1, "{n} threads: the report");
    }
    // the cut of the units changes nothing but the task counts
    let big = run_at(16, || run_with(&ir, m, opts(), StrashFaults::default())).unwrap();
    assert!(big.0.content_eq(&want.0));
    assert!(same_function(&ir, &want.0, m));
    // and the same on a net with few wide waves
    let (ir, m) = random_net(99, 8, 6000, 40);
    let want = run_at(1, || run_with(&ir, m, small, StrashFaults::default())).unwrap();
    for n in [8, 16] {
        let got = run_at(n, || run_with(&ir, m, small, StrashFaults::default())).unwrap();
        assert!(got.0.content_eq(&want.0), "{n} threads: the IR");
    }
}

#[test]
fn the_table_check_sees_a_stale_or_a_missing_key_and_a_used_session_is_refused() {
    let (ir, m) = random_net(5, 6, 300, 8);
    let mut c = ir.clone();
    let (mut body, _) = BitBody::open_counts(&mut c, m, &KernelPar).unwrap();
    strash_pass1_with(&mut body, &KernelPar, opts(), StrashFaults::default()).unwrap();
    assert_eq!(table_holds(&body), Ok(()));
    // a second run on the same session: the table is not empty
    let e = strash_pass1_with(&mut body, &KernelPar, opts(), StrashFaults::default()).unwrap_err();
    assert_eq!(e.code(), BIT0007);
    // a key that is gone, and one that is extra
    let l = (1..body.id_bound())
        .find(|&l| key_of(&body, l).is_some())
        .unwrap();
    let k = key_of(&body, l).unwrap();
    body.table_remove(&k);
    assert!(table_holds(&body).unwrap_err().contains("missing"));
    body.table_insert(k, l);
    body.table_insert(craft_bit::hash::Key::and(2, 4, 77), 1);
    assert!(table_holds(&body).unwrap_err().contains("entries"));
}

// ---- the parity inputs ----

fn parity_inputs() -> Vec<(String, craft_aiger::Aig)> {
    let mut v = parity::raw_inputs();
    v.extend(parity::refactor_inputs());
    v.extend(parity::dc2_inputs());
    v.extend(parity::balance_inputs());
    v.extend(parity::rewrite_inputs());
    v.extend(parity::sweep_inputs());
    v
}

#[test]
fn without_the_two_level_folds_the_result_is_the_strashed_network_of_every_parity_input() {
    let plain = StrashOpts {
        two_level: false,
        ..opts()
    };
    let mut done = 0;
    for (name, aig) in parity_inputs() {
        let Ok(x) = from_aig(&aig) else { continue };
        let want = x.cleanup_dangling();
        let mut ir = BitIr::new();
        let Ok((m, _)) = aig_to_module(&aig, &mut ir, "m") else {
            continue;
        };
        done += 1;
        let (after, _) = run_with(&ir, m, plain, StrashFaults::default());
        let out = module_to_aig(&after, m).unwrap();
        // no gate is left that the rebuild would merge: the counts are the same
        let got = from_aig(&out).unwrap();
        assert_eq!(out.ands.len(), want.to_aig().ands.len(), "{name}: gates");
        assert!(isomorphic(&got, &want), "{name}: not the strashed network");
        assert!(
            is_fixed_point_with(&after, m, plain),
            "{name}: not a fixed point"
        );
    }
    assert!(done >= 20, "{done} inputs");
}

fn is_fixed_point_with(ir: &BitIr, m: BModuleId, o: StrashOpts) -> bool {
    let (again, rep) = run_with(ir, m, o, StrashFaults::default());
    (rep.folded, rep.merged, rep.substituted, rep.flipped) == (0, 0, 0, 0) && again.content_eq(ir)
}

// ---- every small XAG ----

/// A gate of a small XAG: XOR or AND, the two signals it reads and the complements of an AND.
pub(super) type Spec = Vec<(bool, usize, usize, u32)>;

/// The gates `spec` of an XAG over 3 inputs as a module with the last gate as its one output.
pub(super) fn module_of(spec: &Spec) -> (BitIr, BModuleId) {
    module(3, |ir, m, ins| {
        let mut sig: Vec<Lit> = ins.to_vec();
        for &(xor, a, b, c) in spec {
            let (la, lb) = (
                Lit::from_raw(sig[a].raw() ^ (c & 1)),
                Lit::from_raw(sig[b].raw() ^ (c >> 1 & 1)),
            );
            let g = if xor {
                ir.xor(m, sig[a], sig[b], None).unwrap()
            } else {
                ir.and(m, la, lb, None).unwrap()
            };
            sig.push(g);
        }
        vec![*sig.last().unwrap()]
    })
}

/// Every way to extend `spec` to `gates` gates: an XOR of two different signals or an AND of two
/// literals of different signals. Each gate but the last is read by a later gate (a smaller
/// XAG is a case of fewer gates). `f` gets every complete `spec`.
pub(super) fn extend(gates: usize, spec: &mut Spec, f: &mut impl FnMut(&Spec)) {
    let k = spec.len();
    let n = 3 + k;
    if k == gates {
        let mut read = vec![false; gates];
        for &(_, a, b, _) in spec.iter() {
            for s in [a, b] {
                if s >= 3 {
                    read[s - 3] = true;
                }
            }
        }
        if read[..gates - 1].iter().all(|&r| r) {
            f(spec);
        }
        return;
    }
    for a in 0..n {
        for b in a + 1..n {
            spec.push((true, a, b, 0));
            extend(gates, spec, f);
            spec.pop();
            for c in 0..4 {
                spec.push((false, a, b, c));
                extend(gates, spec, f);
                spec.pop();
            }
        }
    }
}

#[test]
fn every_xag_of_up_to_four_gates_on_three_inputs_keeps_its_function_and_is_a_fixed_point() {
    use std::sync::atomic::{AtomicU64, Ordering};
    let (cases, changed, held_cases) = (AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0));
    for gates in 1..=4_usize {
        // the first two gates make the tasks, the rest is walked in the task
        let mut prefixes: Vec<Spec> = Vec::new();
        let depth = gates.min(2);
        let mut start = Spec::new();
        let mut collect = |s: &Spec| prefixes.push(s.clone());
        extend_prefix(depth, &mut start, &mut collect);
        let _ = craft_kernel::map_range(prefixes.len(), |p| {
            let mut spec = prefixes[p].clone();
            extend(gates, &mut spec, &mut |spec| {
                let (ir, m) = module_of(spec);
                let (after, rep) = run(&ir, m);
                cases.fetch_add(1, Ordering::Relaxed);
                changed.fetch_add(
                    u64::from(rep.folded + rep.merged + rep.substituted > 0),
                    Ordering::Relaxed,
                );
                assert!(same_function(&ir, &after, m), "{spec:?}");
                let held = held_count(&ir, m);
                held_cases.fetch_add(u64::from(held > 0), Ordering::Relaxed);
                assert!(
                    is_fixed_point_of_the_pass(&ir, &after, m),
                    "{spec:?}: not a fixed point"
                );
            });
        });
    }
    let (cases, changed) = (cases.into_inner(), changed.into_inner());
    assert!(
        cases > 200_000 && changed > 1000,
        "{cases} cases, {changed} changed"
    );
    // pass 1 alone leaves held gates in some of them, and only there is it not a fixed point
    assert!(held_cases.into_inner() > 0, "no case holds a gate");
}

/// Every first `depth` gates (no read check: the walk after them checks it).
pub(super) fn extend_prefix(depth: usize, spec: &mut Spec, f: &mut impl FnMut(&Spec)) {
    let k = spec.len();
    if k == depth {
        f(spec);
        return;
    }
    let n = 3 + k;
    for a in 0..n {
        for b in a + 1..n {
            spec.push((true, a, b, 0));
            extend_prefix(depth, spec, f);
            spec.pop();
            for c in 0..4 {
                spec.push((false, a, b, c));
                extend_prefix(depth, spec, f);
                spec.pop();
            }
        }
    }
}

// ---- the guard on the inner ANDs of XOR shapes ----

#[test]
fn an_inner_and_of_a_shape_keeps_its_operands_unless_one_is_inside_the_other() {
    // `x = s & w`, `y = s & z`, `p = x & y`, `q = !x & !y`, `t = !p & !q` (`x ^ y`): idempotence
    // would read `p` as `x & z` and undo the shape, so `p` keeps its operands
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let s = ir.add_input(m, "s", 0).unwrap();
    let w = ir.add_input(m, "w", 0).unwrap();
    let z = ir.add_input(m, "z", 0).unwrap();
    let x = ir.and(m, s, w, None).unwrap();
    let y = ir.and(m, s, z, None).unwrap();
    let p = ir.and(m, x, y, None).unwrap();
    let q = ir.and(m, x.not(), y.not(), None).unwrap();
    let t = ir.and(m, p.not(), q.not(), None).unwrap();
    ir.add_output(m, "o", 0, t).unwrap();
    let (after, r) = run(&ir, m);
    assert_eq!(r.substituted, 0);
    assert!(after.content_eq(&ir));
    let (open, r) = run_with(&ir, m, opts(), faulty(|f| f.substitute_shape_inners = true));
    assert_eq!(r.substituted, 1);
    assert!(same_function(&ir, &open, m));
    // `x = a & y`, `g = !x & y`, `q = x & !y` (which is 0), `t = !g & !q`: `y` is inside `x`,
    // the other inner AND folds to 0 and the shape is gone. Pass 1 holds `g` (its operands are
    // those of an inner AND); pass 2 decides it again and `g` takes the identity `!a & y`
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = ir.add_input(m, "a", 0).unwrap();
    let y = ir.add_input(m, "y", 0).unwrap();
    let x = ir.and(m, a, y, None).unwrap();
    let g = ir.and(m, x.not(), y, None).unwrap();
    let q = ir.and(m, x, y.not(), None).unwrap();
    let t = ir.and(m, g.not(), q.not(), None).unwrap();
    ir.add_output(m, "o", 0, t).unwrap();
    assert_eq!(held_count(&ir, m), 1);
    let (kept, _) = run(&ir, m);
    assert_eq!(counts(&kept, m), (2, 0));
    assert!(same_function(&ir, &kept, m));
}
