//! Frozen nodes (`craft_logic::frozen`): a frozen node is never a root, is a leaf of the cuts, the
//! supergates and the cones of the MFFC, and is never merged (hashed creation, the cascade of
//! `replace`, the rebuilds, the sweeps).
//!
//! Each guard has a positive case (the frozen node is respected) and a negative case (the same
//! shape with nothing frozen is optimised or merged). Each guard has a fault in `Faults`; a case
//! is a function of the faults, so a second test turns the fault on and sees the positive case
//! fail. The nodes are frozen by hand (`Frozen::set`) except in the tests of the marks and the
//! shapes, which make the set from the module.

#![allow(
    clippy::unwrap_used,
    clippy::cast_possible_truncation,
    clippy::assert_is_empty,
    reason = "a failed unwrap is a failed test; sizes are small; a list that must be empty"
)]

use craft_bit::flat::Serial;
use craft_bit::{BModuleId, BitIr, Lit};
use craft_core::id::DpRegionId;
use craft_kernel::Job;
use craft_logic::algo::aigmffc::AigMffc;
use craft_logic::balance::{BalanceParams, balance_in};
use craft_logic::cut::{CutParams, CutStore, reconv_cut};
use craft_logic::dar::{Dc2Params, dc2_in};
use craft_logic::fraig::{FraigParams, fraig_in};
use craft_logic::frozen::{ACTIVE_EDIT, ACTIVE_SWEEP, EDIT, SWEEP};
use craft_logic::functional_reduction::{FrParams, functional_reduction_in};
use craft_logic::par_sweep::{ParParams, par_fraig_in};
use craft_logic::prelude::*;
use craft_logic::recipe::command_in;
use craft_logic::strash::StrashKey;
use craft_logic::window::{MffcScratch, mffc_cone};
use craft_logic::{BitNet, Faults, Kind, LocalLit, Prov};

fn id(l: Lit) -> u32 {
    l.node().raw()
}

fn ensure(ok: bool, what: &str) -> Result<(), String> {
    if ok { Ok(()) } else { Err(what.to_owned()) }
}

/// A module with `n` inputs.
fn module(n: u32) -> (BitIr, BModuleId, Vec<Lit>) {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let ins = (0..n).map(|i| ir.add_input(m, "i", i).unwrap()).collect();
    (ir, m, ins)
}

fn open(ir: &mut BitIr, m: BModuleId, f: Faults) -> BitNet<&mut BitIr> {
    BitNet::open_with(ir, m, &Serial, f).unwrap().0
}

/// Freezes the nodes `ids` for the commands that honour [`EDIT`].
fn freeze(net: &mut BitNet<&mut BitIr>, ids: &[u32], active: u8) {
    net.set_frozen_active(active);
    for &i in ids {
        net.freeze(i, EDIT);
    }
}

/// Whether the gate `id` holds an entry of the table of gates.
fn in_table(net: &BitNet<&mut BitIr>, id: u32) -> bool {
    let g = net.gate_of(id).unwrap();
    let key = if g.kind == Kind::And {
        StrashKey::and(g.fanins[0], g.fanins[1], g.tag)
    } else {
        StrashKey::xor(g.fanins[0], g.fanins[1], g.tag).0
    };
    net.hash_lookup(&key).is_some_and(|l| l.node() == id)
}

/// The node numbers of the operands of gate `g`, ascending.
fn fan(net: &BitNet<&mut BitIr>, g: u32) -> Vec<u32> {
    let mut v: Vec<u32> = net
        .gate_of(g)
        .unwrap()
        .fanins
        .iter()
        .map(|l| l.node())
        .collect();
    v.sort_unstable();
    v
}

// ---- the root ----

/// `y = (x & z) & (x & c)` with `x = a & b`, `z = c & d`: the cone of `y` over `a, b, c, d` is
/// three gates too many. Returns whether `y` is still the driver of the output with its
/// operands after the command.
fn root_kept(cmd: &str, freeze_y: bool, f: Faults) -> bool {
    let (mut ir, m, ins) = module(4);
    let (a, b, c, d) = (ins[0], ins[1], ins[2], ins[3]);
    let x = ir.and(m, a, b, None).unwrap();
    let z = ir.and(m, c, d, None).unwrap();
    let u = ir.and(m, x, c, None).unwrap();
    let v = ir.and(m, x, z, None).unwrap();
    let y = ir.and(m, v, u, None).unwrap();
    ir.add_output(m, "o", 0, y).unwrap();
    let mut net = open(&mut ir, m, f);
    if freeze_y {
        freeze(&mut net, &[id(y)], ACTIVE_EDIT);
    }
    command_in(&mut net, cmd).unwrap();
    // the ids are renumbered at the end of a command: the driver is found by its flag and shape
    let top = net.output(0).node();
    let ops = fan(&net, top);
    let shape = ops.len() == 2
        && ops.iter().all(|&n| net.gate_of(n).is_some())
        && fan(&net, ops[0])
            .iter()
            .any(|k| fan(&net, ops[1]).contains(k));
    // frozen or not, the shape stays only when `y` was not a root
    shape && net.frozen(top) == freeze_y
}

const ROOT_COMMANDS: [&str; 2] = ["refactor", "refactor -z"];

#[test]
fn a_frozen_node_is_never_a_root() {
    for cmd in ROOT_COMMANDS {
        assert!(root_kept(cmd, true, Faults::default()), "{cmd}");
    }
}

#[test]
fn the_same_node_unfrozen_is_a_root() {
    for cmd in ROOT_COMMANDS {
        assert!(!root_kept(cmd, false, Faults::default()), "{cmd}");
    }
}

#[test]
fn the_fault_that_visits_a_frozen_root_fails_the_positive_case() {
    let f = Faults {
        frozen_root_visited: true,
        ..Faults::default()
    };
    for cmd in ROOT_COMMANDS {
        assert!(!root_kept(cmd, true, f), "{cmd}");
    }
}

// ---- a node that takes over ----

const TAKEOVER: [&str; 2] = ["refactor", "resub -K 6 -N 2"];

/// `y = g & (g | (b & (e & f)))` is `g`: with `g = c & d` frozen, `y` is not replaced by it.
fn takeover(cmd: &str, freeze_g: bool, f: Faults) -> Result<(), String> {
    takeover_inner(freeze_g, f, cmd).map_err(|e| format!("{cmd}: {e}"))
}

fn takeover_inner(freeze_g: bool, f: Faults, cmd: &str) -> Result<(), String> {
    let (mut ir, m, ins) = module(5);
    let (b, c, d, e, ff) = (ins[0], ins[1], ins[2], ins[3], ins[4]);
    let g = ir.and(m, c, d, None).unwrap();
    let ef = ir.and(m, e, ff, None).unwrap();
    let bef = ir.and(m, b, ef, None).unwrap();
    let t = ir.and(m, g.not(), bef.not(), None).unwrap();
    let y = ir.and(m, g, t.not(), None).unwrap();
    ir.add_output(m, "y", 0, y).unwrap();
    ir.add_output(m, "g", 1, g).unwrap();
    let mut net = open(&mut ir, m, f);
    if freeze_g {
        freeze(&mut net, &[id(g)], ACTIVE_EDIT);
    }
    command_in(&mut net, cmd).unwrap();
    let merged = net.output(0).node() == net.output(1).node();
    if freeze_g {
        ensure(!merged, "the root was replaced by a frozen node")?;
        ensure(net.frozen(net.output(1).node()), "the frozen node stays")
    } else {
        ensure(merged, "the root is replaced by the node that equals it")
    }
}

#[test]
fn no_frozen_node_takes_over_a_root() {
    for c in TAKEOVER {
        takeover(c, true, Faults::default()).unwrap();
    }
}

#[test]
fn an_unfrozen_node_takes_over_a_root() {
    for c in TAKEOVER {
        takeover(c, false, Faults::default()).unwrap();
    }
}

#[test]
fn the_fault_that_lets_a_frozen_node_take_over_fails_the_positive_case() {
    let f = Faults {
        frozen_taken_over: true,
        ..Faults::default()
    };
    for c in TAKEOVER {
        assert!(takeover(c, true, f).is_err(), "{c}");
    }
}

// ---- the leaf of a cut ----

/// `y = x & c` with `x = a & b`.
fn cut_case(freeze_x: bool, f: Faults) -> Result<(), String> {
    let (mut ir, m, ins) = module(3);
    let (a, b, c) = (ins[0], ins[1], ins[2]);
    let x = ir.and(m, a, b, None).unwrap();
    let y = ir.and(m, x, c, None).unwrap();
    ir.add_output(m, "o", 0, y).unwrap();
    let mut net = open(&mut ir, m, f);
    if freeze_x {
        freeze(&mut net, &[id(x)], ACTIVE_EDIT);
    }
    let mut s = CutStore::new(CutParams::abc_rewrite());
    for i in 0..net.num_inputs() {
        s.set_input(net.input_node(i));
    }
    s.compute_recursive_in(&net, id(y));
    let sets: Vec<Vec<u32>> = s
        .get(id(y))
        .unwrap()
        .iter()
        .map(|c| {
            let mut v = c.leaves().to_vec();
            v.sort_unstable();
            v
        })
        .collect();
    let through = {
        let mut v = vec![id(a), id(b), id(c)];
        v.sort_unstable();
        v
    };
    let reconv = {
        let mut v = reconv_cut(&net, id(y), 8, 100).unwrap();
        v.sort_unstable();
        v
    };
    if freeze_x {
        ensure(
            sets.iter()
                .all(|l| !l.contains(&id(a)) && !l.contains(&id(b))),
            "a cut of a reader crosses a frozen node",
        )?;
        let mut over = vec![id(x), id(c)];
        over.sort_unstable();
        ensure(sets.contains(&over), "the cut over the frozen node is kept")?;
        ensure(reconv == over, "the reconvergent cut expands a frozen node")
    } else {
        ensure(sets.contains(&through), "the cut through the node exists")?;
        ensure(reconv == through, "the reconvergent cut expands the node")
    }
}

#[test]
fn a_frozen_node_is_a_leaf_of_every_cut() {
    cut_case(true, Faults::default()).unwrap();
}

#[test]
fn an_unfrozen_node_is_inside_the_cuts_of_its_readers() {
    cut_case(false, Faults::default()).unwrap();
}

#[test]
fn the_fault_that_cuts_through_a_frozen_node_fails_the_positive_case() {
    let f = Faults {
        frozen_cut_through: true,
        ..Faults::default()
    };
    assert!(cut_case(true, f).is_err());
}

// ---- the MFFC ----

fn mffc_case(freeze_x: bool, f: Faults) -> Result<(), String> {
    let (mut ir, m, ins) = module(3);
    let (a, b, c) = (ins[0], ins[1], ins[2]);
    let x = ir.and(m, a, b, None).unwrap();
    let y = ir.and(m, x, c, None).unwrap();
    ir.add_output(m, "o", 0, y).unwrap();
    let mut net = open(&mut ir, m, f);
    if freeze_x {
        freeze(&mut net, &[id(x)], ACTIVE_EDIT);
    }
    let mut scratch = MffcScratch::default();
    let cone = mffc_cone(&net, &mut scratch, id(y), &[id(a), id(b), id(c)]);
    if freeze_x {
        ensure(cone == vec![id(y)], "the cone frees a frozen node")
    } else {
        ensure(cone == vec![id(x), id(y)], "the cone holds the node")
    }
}

#[test]
fn the_cone_of_the_mffc_stops_at_a_frozen_node() {
    mffc_case(true, Faults::default()).unwrap();
}

#[test]
fn the_cone_of_the_mffc_holds_an_unfrozen_node() {
    mffc_case(false, Faults::default()).unwrap();
}

#[test]
fn the_fault_that_frees_a_frozen_node_fails_the_positive_case() {
    let f = Faults {
        frozen_in_mffc: true,
        ..Faults::default()
    };
    assert!(mffc_case(true, f).is_err());
}

// ---- the leaf of a supergate, and the rebuild ----

/// `y = ((a & b) & c) & d`; `x2 = (a & b) & c`. Balancing makes `(a & b) & (c & d)`; with `x2`
/// frozen it is `x2' & d` and `x2'` is a gate of its own that reads the images of `a & b` and
/// `c`, frozen and out of the table.
fn balance_case(freeze_x2: bool, f: Faults) -> Result<(), String> {
    let (mut ir, m, ins) = module(4);
    let (a, b, c, d) = (ins[0], ins[1], ins[2], ins[3]);
    let x1 = ir.and(m, a, b, None).unwrap();
    let x2 = ir.and(m, x1, c, None).unwrap();
    let y = ir.and(m, x2, d, None).unwrap();
    ir.add_output(m, "o", 0, y).unwrap();
    let mut net = open(&mut ir, m, f);
    if freeze_x2 {
        freeze(&mut net, &[id(x2)], ACTIVE_EDIT);
    }
    balance_in(&mut net, BalanceParams::default());
    let top = net.output(0).node();
    // a gate that reads `c` and a gate
    let copy = fan(&net, top).into_iter().find(|&n| {
        net.gate_of(n)
            .is_some_and(|g| g.fanins.iter().any(|l| l.node() == id(c)))
            && g_reads_gate(&net, n)
    });
    if freeze_x2 {
        let Some(copy) = copy else {
            return Err("the frozen node is not copied over its operands".to_owned());
        };
        ensure(net.frozen(copy), "the image of a frozen node is frozen")?;
        ensure(net.aux().frozen.count() == 1, "one node is frozen")?;
        ensure(
            !in_table(&net, copy),
            "the image of a frozen node holds an entry",
        )
    } else {
        ensure(copy.is_none(), "the chain is not balanced")
    }
}

fn g_reads_gate(net: &BitNet<&mut BitIr>, n: u32) -> bool {
    net.gate_of(n)
        .is_some_and(|g| g.fanins.iter().any(|l| net.gate_of(l.node()).is_some()))
}

#[test]
fn a_frozen_node_is_a_leaf_of_the_supergates_and_is_copied_fresh() {
    balance_case(true, Faults::default()).unwrap();
}

#[test]
fn an_unfrozen_chain_is_balanced() {
    balance_case(false, Faults::default()).unwrap();
}

#[test]
fn the_fault_that_collects_a_supergate_through_a_frozen_node_fails_the_positive_case() {
    let f = Faults {
        frozen_supergate_through: true,
        ..Faults::default()
    };
    assert!(balance_case(true, f).is_err());
}

#[test]
fn the_fault_that_does_not_move_the_frozen_set_fails_the_positive_case() {
    let f = Faults {
        frozen_not_moved: true,
        ..Faults::default()
    };
    assert!(balance_case(true, f).is_err());
}

// ---- hashed creation ----

/// `a & b` and `a ^ b` made again are not the frozen gates.
fn strash_case(freeze_them: bool, f: Faults) -> Result<(), String> {
    let (mut ir, m, ins) = module(2);
    let (a, b) = (ins[0], ins[1]);
    let g = ir.and(m, a, b, None).unwrap();
    let h = ir.xor(m, a, b, None).unwrap();
    ir.add_output(m, "g", 0, g).unwrap();
    ir.add_output(m, "h", 1, h).unwrap();
    let mut net = open(&mut ir, m, f);
    if freeze_them {
        freeze(&mut net, &[id(g), id(h)], ACTIVE_EDIT);
    }
    let (la, lb) = (LocalLit::new(id(a), false), LocalLit::new(id(b), false));
    let and = net.and_prov(la, lb, Prov::default());
    let xor = net.xor_prov(la, lb, Prov::default());
    if freeze_them {
        ensure(and.node() != id(g), "a gate is merged into a frozen AND")?;
        ensure(xor.node() != id(h), "a gate is merged into a frozen XOR")
    } else {
        ensure(and.node() == id(g), "the AND is not found")?;
        ensure(xor.node() == id(h), "the XOR is not found")
    }
}

#[test]
fn no_gate_is_made_into_a_frozen_gate() {
    strash_case(true, Faults::default()).unwrap();
}

#[test]
fn the_same_gates_unfrozen_are_found_by_hashed_creation() {
    strash_case(false, Faults::default()).unwrap();
}

#[test]
fn the_fault_that_finds_a_frozen_gate_fails_the_positive_case() {
    let f = Faults {
        frozen_strash_merge: true,
        ..Faults::default()
    };
    assert!(strash_case(true, f).is_err());
}

// ---- the cascade of replace ----

/// `p = a & b`, `r = p & d` (output 0), `f = c & d` (output 1). Replacing `p` by `c` makes `r`
/// read `c & d`, the key of `f`: `r` is merged into `f`. With `f` or `r` frozen it is not.
fn cascade_case(frozen: Option<&str>, f: Faults) -> Result<(), String> {
    let (mut ir, m, ins) = module(4);
    let (a, b, c, d) = (ins[0], ins[1], ins[2], ins[3]);
    let p = ir.and(m, a, b, None).unwrap();
    let r = ir.and(m, p, d, None).unwrap();
    let t = ir.and(m, c, d, None).unwrap();
    ir.add_output(m, "r", 0, r).unwrap();
    ir.add_output(m, "t", 1, t).unwrap();
    let mut net = open(&mut ir, m, f);
    match frozen {
        Some("holder") => freeze(&mut net, &[id(t)], ACTIVE_EDIT),
        Some("reader") => freeze(&mut net, &[id(r)], ACTIVE_EDIT),
        _ => {}
    }
    net.replace(id(p), LocalLit::new(id(c), false), true);
    let merged = net.output(0).node() == id(t);
    if frozen.is_some() {
        ensure(!merged, "a reader is merged with a frozen gate")?;
        ensure(
            net.output(0).node() == id(r)
                && fan(&net, id(r)) == {
                    let mut v = vec![id(c), id(d)];
                    v.sort_unstable();
                    v
                },
            "the reader stays and reads the new operand",
        )
    } else {
        ensure(merged, "the reader is merged into the equal gate")
    }
}

#[test]
fn the_cascade_does_not_merge_a_reader_into_a_frozen_gate() {
    cascade_case(Some("holder"), Faults::default()).unwrap();
}

#[test]
fn the_cascade_does_not_merge_a_frozen_reader() {
    cascade_case(Some("reader"), Faults::default()).unwrap();
}

#[test]
fn the_cascade_merges_unfrozen_gates() {
    cascade_case(None, Faults::default()).unwrap();
}

#[test]
fn the_fault_that_merges_a_frozen_reader_in_the_cascade_fails_its_positive_case() {
    let f = Faults {
        frozen_cascade_merge: true,
        ..Faults::default()
    };
    assert!(cascade_case(Some("reader"), f).is_err());
}

#[test]
fn the_fault_that_leaves_a_frozen_gate_in_the_table_fails_the_holder_case() {
    let f = Faults {
        frozen_strash_merge: true,
        ..Faults::default()
    };
    assert!(cascade_case(Some("holder"), f).is_err());
}

// ---- the sweeps ----

/// `p = (a & b) & c` and `q = a & (b & c)` are equal: a sweep merges them. With `q` frozen it
/// does not, and the image of `q` is frozen and out of the table.
fn sweep_case(parallel: bool, freeze_q: bool, f: Faults) -> Result<(), String> {
    let (mut ir, m, ins) = module(3);
    let (a, b, c) = (ins[0], ins[1], ins[2]);
    let ab = ir.and(m, a, b, None).unwrap();
    let p = ir.and(m, ab, c, None).unwrap();
    let bc = ir.and(m, b, c, None).unwrap();
    let q = ir.and(m, a, bc, None).unwrap();
    ir.add_output(m, "p", 0, p).unwrap();
    ir.add_output(m, "q", 1, q).unwrap();
    let mut net = open(&mut ir, m, f);
    if freeze_q {
        freeze(&mut net, &[id(q)], ACTIVE_SWEEP);
    }
    let job = Job::default();
    if parallel {
        par_fraig_in(&mut net, &ParParams::default(), &job).unwrap();
    } else {
        fraig_in(&mut net, &FraigParams::default(), &job).unwrap();
    }
    let (o0, o1) = (net.output(0).node(), net.output(1).node());
    if freeze_q {
        ensure(o0 != o1, "a frozen gate is merged by the sweep")?;
        ensure(net.frozen(o1), "the image of a frozen gate is frozen")?;
        ensure(
            !in_table(&net, o1),
            "the image of a frozen gate holds an entry",
        )
    } else {
        ensure(o0 == o1, "the equal gates are merged")
    }
}

#[test]
fn a_sweep_does_not_merge_a_frozen_gate() {
    sweep_case(false, true, Faults::default()).unwrap();
}

#[test]
fn the_parallel_sweep_does_not_merge_a_frozen_gate() {
    sweep_case(true, true, Faults::default()).unwrap();
}

#[test]
fn the_sweeps_merge_unfrozen_gates() {
    sweep_case(false, false, Faults::default()).unwrap();
    sweep_case(true, false, Faults::default()).unwrap();
}

#[test]
fn the_fault_that_sweeps_a_frozen_gate_fails_the_positive_cases() {
    let f = Faults {
        frozen_sweep_merge: true,
        ..Faults::default()
    };
    assert!(sweep_case(false, true, f).is_err());
    assert!(sweep_case(true, true, f).is_err());
}

/// `w = (p & a) & c` and the frozen `x = p & c` with `p = a & b`: the sweep merges `p & a` into
/// `p`, so the image of `w` is `p & c`, the key of the image of `x`. The image of `x` is made
/// fresh; with the fault it is hashed to the image of `w`.
fn rebuild_case(parallel: bool, f: Faults) -> Result<(), String> {
    let (mut ir, m, ins) = module(3);
    let (a, b, c) = (ins[0], ins[1], ins[2]);
    let p = ir.and(m, a, b, None).unwrap();
    let p2 = ir.and(m, p, a, None).unwrap();
    let w = ir.and(m, p2, c, None).unwrap();
    let x = ir.and(m, p, c, None).unwrap();
    ir.add_output(m, "w", 0, w).unwrap();
    ir.add_output(m, "x", 1, x).unwrap();
    let mut net = open(&mut ir, m, f);
    freeze(&mut net, &[id(x)], ACTIVE_SWEEP);
    let job = Job::default();
    if parallel {
        par_fraig_in(&mut net, &ParParams::default(), &job).unwrap();
    } else {
        fraig_in(&mut net, &FraigParams::default(), &job).unwrap();
    }
    let (o0, o1) = (net.output(0).node(), net.output(1).node());
    ensure(
        o0 != o1,
        "the image of a frozen gate is merged by hashed creation",
    )?;
    ensure(
        net.frozen(o1) && !net.frozen(o0),
        "the image is frozen, the other is not",
    )
}

#[test]
fn the_image_of_a_frozen_gate_is_made_fresh_in_a_rebuild() {
    rebuild_case(false, Faults::default()).unwrap();
    rebuild_case(true, Faults::default()).unwrap();
}

#[test]
fn the_fault_that_merges_the_image_of_a_frozen_gate_fails_the_rebuild_case() {
    let f = Faults {
        frozen_rebuild_merge: true,
        ..Faults::default()
    };
    assert!(rebuild_case(false, f).is_err());
    assert!(rebuild_case(true, f).is_err());
}

// ---- the copies of dc2 ----

/// `dc2` copies the network (`aig_dup_dfs`): a frozen gate is copied fresh and stays frozen, and
/// `y = x & a` with `x = a & b`, `y` frozen, is not rewritten.
fn dc2_case(freeze_y: bool, f: Faults) -> Result<(), String> {
    let (mut ir, m, ins) = module(2);
    let (a, b) = (ins[0], ins[1]);
    let x = ir.and(m, a, b, None).unwrap();
    let y = ir.and(m, x, a, None).unwrap();
    ir.add_output(m, "o", 0, y).unwrap();
    let mut net = open(&mut ir, m, f);
    if freeze_y {
        freeze(&mut net, &[id(y)], ACTIVE_SWEEP);
    }
    dc2_in(&mut net, Dc2Params::default());
    let top = net.output(0).node();
    let reads_gate_and_a = net.gate_of(top).is_some_and(|g| {
        g.fanins.iter().any(|l| net.gate_of(l.node()).is_some())
            && g.fanins.iter().any(|l| l.node() == id(a))
    });
    if freeze_y {
        ensure(net.frozen(top), "the copy of a frozen gate is frozen")?;
        ensure(net.aux().frozen.count() == 1, "one node is frozen")?;
        ensure(
            !in_table(&net, top),
            "the copy of a frozen gate holds an entry",
        )?;
        ensure(reads_gate_and_a, "a frozen root was rewritten by dc2")
    } else {
        ensure(!reads_gate_and_a, "dc2 leaves the redundant gate")
    }
}

#[test]
fn dc2_copies_a_frozen_gate_fresh_and_does_not_rewrite_it() {
    dc2_case(true, Faults::default()).unwrap();
}

#[test]
fn dc2_rewrites_the_same_gate_unfrozen() {
    dc2_case(false, Faults::default()).unwrap();
}

#[test]
fn the_faults_of_the_copy_and_the_root_fail_the_dc2_case() {
    for f in [
        Faults {
            frozen_root_visited: true,
            ..Faults::default()
        },
        Faults {
            frozen_not_moved: true,
            ..Faults::default()
        },
    ] {
        assert!(dc2_case(true, f).is_err(), "{f:?}");
    }
}

// ---- the set made from the module ----

/// Gates in region 0 (the tag 1, given the class `EDIT`), region 1 (the tag 2, `SWEEP`) and none.
fn marks_case(f: Faults) -> Result<(), String> {
    let (mut ir, m, ins) = module(3);
    let (a, b, c) = (ins[0], ins[1], ins[2]);
    let (r0, r1) = (DpRegionId::new(0), DpRegionId::new(1));
    let g1 = ir.and(m, a, b, Some(r0)).unwrap();
    let g2 = ir.and(m, g1, c, Some(r0)).unwrap();
    let h = ir.and(m, a, c, Some(r1)).unwrap();
    let z = ir.and(m, b, c, None).unwrap();
    for (k, l) in [g2, h, z].into_iter().enumerate() {
        ir.add_output(m, "o", k as u32, l).unwrap();
    }
    let classes = [(1, EDIT), (2, SWEEP)];
    let mut net = open(&mut ir, m, f);
    net.set_frozen_active(ACTIVE_EDIT);
    net.freeze_marks(&Serial, &classes);
    ensure(
        net.aux().frozen.count() == 3,
        "three gates are in listed regions",
    )?;
    ensure(
        net.aux().frozen.class(id(g1)) == EDIT && net.aux().frozen.class(id(g2)) == EDIT,
        "the gates of the first region have its class",
    )?;
    ensure(
        net.aux().frozen.class(id(h)) == SWEEP,
        "the gates of the second region have its class",
    )?;
    ensure(
        net.aux().frozen.class(id(z)) == 0,
        "a gate in no region is not frozen",
    )?;
    ensure(
        net.frozen(id(g1)) && net.frozen(id(g2)) && !net.frozen(id(h)) && !net.frozen(id(z)),
        "the commands that honour EDIT only leave the second region alone",
    )?;
    // a frozen gate holds no entry; a gate of a class the command does not honour keeps it
    ensure(
        !in_table(&net, id(g1)) && !in_table(&net, id(g2)),
        "a frozen gate holds an entry",
    )?;
    ensure(
        in_table(&net, id(h)) && in_table(&net, id(z)),
        "a gate that is not frozen lost its entry",
    )?;
    net.set_frozen_active(ACTIVE_SWEEP);
    ensure(
        net.frozen(id(g1)) && net.frozen(id(h)) && !net.frozen(id(z)),
        "the sweep honours both classes",
    )
}

#[test]
fn the_marks_freeze_the_gates_of_the_listed_regions_by_class_and_take_them_out_of_the_table() {
    marks_case(Faults::default()).unwrap();
}

#[test]
fn the_fault_that_leaves_frozen_gates_in_the_table_fails_the_marks() {
    let f = Faults {
        frozen_strash_merge: true,
        ..Faults::default()
    };
    assert!(marks_case(f).is_err());
}

#[test]
fn a_module_without_regions_freezes_nothing_and_costs_nothing() {
    let (mut ir, m, ins) = module(2);
    let g = ir.and(m, ins[0], ins[1], None).unwrap();
    ir.add_output(m, "o", 0, g).unwrap();
    let mut net = open(&mut ir, m, Faults::default());
    net.freeze_marks(&Serial, &[]);
    assert_eq!(net.aux().frozen.count(), 0);
}

/// The two-way multiplexer `s ? b : a` as three gates; returns its output literal and its gates.
fn mux2(ir: &mut BitIr, m: BModuleId, s: Lit, a: Lit, b: Lit, gates: &mut Vec<u32>) -> Lit {
    let g1 = ir.and(m, s, b, None).unwrap();
    let g2 = ir.and(m, s.not(), a, None).unwrap();
    let g3 = ir.and(m, g1.not(), g2.not(), None).unwrap();
    gates.extend([id(g1), id(g2), id(g3)]);
    g3.not()
}

/// A four-way multiplexer (three two-way multiplexers, nine gates) over six inputs.
fn shape_case(shared: bool, has_cell: bool) -> Vec<u32> {
    let (mut ir, m, ins) = module(6);
    let mut gates = Vec::new();
    let lo = mux2(&mut ir, m, ins[0], ins[2], ins[3], &mut gates);
    let hi = mux2(&mut ir, m, ins[0], ins[4], ins[5], &mut gates);
    let top = mux2(&mut ir, m, ins[1], lo, hi, &mut gates);
    ir.add_output(m, "o", 0, top).unwrap();
    if shared {
        // an interior gate that something else reads: the shape is not closed
        ir.add_output(m, "p", 1, Lit::new(craft_bit::NodeId::new(gates[0]), false))
            .unwrap();
    }
    let mut net = open(&mut ir, m, Faults::default());
    net.set_frozen_active(ACTIVE_EDIT);
    let n = net.freeze_mux(&move |_| has_cell).unwrap();
    let mut got: Vec<u32> = (0..net.num_ids()).filter(|&i| net.frozen(i)).collect();
    // the gates of the shape in the session numbering are the ones of the module
    assert_eq!(got.len(), n);
    got.sort_unstable();
    got
}

#[test]
fn a_four_way_multiplexer_with_a_cell_is_frozen_whole() {
    assert_eq!(shape_case(false, true).len(), 9);
}

#[test]
fn a_shape_without_a_cell_is_not_frozen() {
    assert!(shape_case(false, false).is_empty());
}

#[test]
fn a_shape_with_an_interior_that_is_read_outside_is_not_frozen() {
    assert!(shape_case(true, true).is_empty());
}

// ---- the classes of the sweeps ----

/// `p = (a & b) & c`, `q = a & (b & c)` and `r = (a & c) & b` are equal, `p` is the lowest and
/// frozen: the sweep merges `q` and `r` and leaves `p` alone. (A frozen lowest member that stayed
/// in the class would block the merge of the others.)
fn class_case(parallel: bool, f: Faults) -> Result<(), String> {
    let (mut ir, m, ins) = module(3);
    let (a, b, c) = (ins[0], ins[1], ins[2]);
    let ab = ir.and(m, a, b, None).unwrap();
    let p = ir.and(m, ab, c, None).unwrap();
    let bc = ir.and(m, b, c, None).unwrap();
    let q = ir.and(m, a, bc, None).unwrap();
    let ac = ir.and(m, a, c, None).unwrap();
    let r = ir.and(m, ac, b, None).unwrap();
    for (k, l) in [p, q, r].into_iter().enumerate() {
        ir.add_output(m, "o", k as u32, l).unwrap();
    }
    let mut net = open(&mut ir, m, f);
    freeze(&mut net, &[id(p)], ACTIVE_SWEEP);
    let job = Job::default();
    if parallel {
        par_fraig_in(&mut net, &ParParams::default(), &job).unwrap();
    } else {
        fraig_in(&mut net, &FraigParams::default(), &job).unwrap();
    }
    let o: Vec<u32> = (0..3).map(|k| net.output(k).node()).collect();
    ensure(o[0] != o[1], "the frozen gate is merged")?;
    ensure(o[1] == o[2], "the frozen lowest member blocks the others")
}

#[test]
fn a_frozen_lowest_member_leaves_the_classes_and_the_others_still_merge() {
    class_case(false, Faults::default()).unwrap();
    class_case(true, Faults::default()).unwrap();
}

#[test]
fn the_fault_that_keeps_a_frozen_node_in_the_classes_fails_the_class_case() {
    let f = Faults {
        frozen_in_classes: true,
        ..Faults::default()
    };
    assert!(class_case(false, f).is_err());
    assert!(class_case(true, f).is_err());
}

// ---- the sweep of mockturtle ----

fn functional_case(freeze_q: bool, f: Faults) -> Result<(), String> {
    let (mut ir, m, ins) = module(3);
    let (a, b, c) = (ins[0], ins[1], ins[2]);
    let ab = ir.and(m, a, b, None).unwrap();
    let p = ir.and(m, ab, c, None).unwrap();
    let bc = ir.and(m, b, c, None).unwrap();
    let q = ir.and(m, a, bc, None).unwrap();
    ir.add_output(m, "p", 0, p).unwrap();
    ir.add_output(m, "q", 1, q).unwrap();
    let mut net = open(&mut ir, m, f);
    if freeze_q {
        freeze(&mut net, &[id(q)], ACTIVE_SWEEP);
    }
    functional_reduction_in(&mut net, &FrParams::default(), &Job::default()).unwrap();
    let merged = net.output(0).node() == net.output(1).node();
    if freeze_q {
        ensure(!merged, "functional reduction merged a frozen gate")
    } else {
        ensure(merged, "functional reduction leaves equal gates")
    }
}

#[test]
fn functional_reduction_does_not_merge_a_frozen_gate() {
    functional_case(true, Faults::default()).unwrap();
}

#[test]
fn functional_reduction_merges_the_same_gates_unfrozen() {
    functional_case(false, Faults::default()).unwrap();
}

#[test]
fn the_fault_that_reduces_a_frozen_gate_fails_the_functional_case() {
    let f = Faults {
        frozen_functional_merge: true,
        ..Faults::default()
    };
    assert!(functional_case(true, f).is_err());
}

// ---- the MFFC of the Aig package ----

fn label_case(freeze_x: bool, f: Faults) -> Result<(), String> {
    let (mut ir, m, ins) = module(3);
    let (a, b, c) = (ins[0], ins[1], ins[2]);
    let x = ir.and(m, a, b, None).unwrap();
    let y = ir.and(m, x, c, None).unwrap();
    ir.add_output(m, "o", 0, y).unwrap();
    let mut net = open(&mut ir, m, f);
    if freeze_x {
        freeze(&mut net, &[id(x)], ACTIVE_EDIT);
    }
    let size = AigMffc::new().label(&net, id(y), &[id(a), id(b), id(c)]);
    let (size2, supp) = AigMffc::new().supp(&net, id(y), 0);
    if freeze_x {
        ensure(
            size == 1 && size2 == 1,
            "the labelled cone frees a frozen node",
        )?;
        ensure(
            supp.contains(&id(x)),
            "the support does not stop at the frozen node",
        )
    } else {
        ensure(size == 2 && size2 == 2, "the cone holds the node")
    }
}

#[test]
fn the_mffc_of_the_aig_package_stops_at_a_frozen_node() {
    label_case(true, Faults::default()).unwrap();
}

#[test]
fn the_mffc_of_the_aig_package_holds_an_unfrozen_node() {
    label_case(false, Faults::default()).unwrap();
}

#[test]
fn the_fault_that_labels_a_frozen_node_fails_the_aig_package_case() {
    let f = Faults {
        frozen_mffc_label_through: true,
        ..Faults::default()
    };
    assert!(label_case(true, f).is_err());
}

// ---- the cascade over XOR rows ----

/// `p = a & b`, `r = p ^ d` (output 0) and `t = c ^ d` (output 1). Replacing `p` by `c` makes `r`
/// read `c ^ d`, the key of `t`: `r` is merged into `t`. With `r` frozen it is not; with `t`
/// frozen `t` holds no entry, so `r` is not merged into it either.
fn xor_cascade_case(frozen: Option<&str>, f: Faults) -> Result<(), String> {
    let (mut ir, m, ins) = module(4);
    let (a, b, c, d) = (ins[0], ins[1], ins[2], ins[3]);
    let p = ir.and(m, a, b, None).unwrap();
    let r = ir.xor(m, p, d, None).unwrap();
    let t = ir.xor(m, c, d, None).unwrap();
    ir.add_output(m, "r", 0, r).unwrap();
    ir.add_output(m, "t", 1, t).unwrap();
    let mut net = open(&mut ir, m, f);
    match frozen {
        Some("holder") => freeze(&mut net, &[id(t)], ACTIVE_EDIT),
        Some("reader") => freeze(&mut net, &[id(r)], ACTIVE_EDIT),
        _ => {}
    }
    net.replace(id(p), LocalLit::new(id(c), false), true);
    let merged = net.output(0).node() == net.output(1).node();
    if frozen.is_some() {
        ensure(!merged, "an XOR row is merged with a frozen row")
    } else {
        ensure(merged, "the XOR row is merged into the equal row")
    }
}

#[test]
fn the_cascade_does_not_merge_a_frozen_xor_row_or_merge_into_one() {
    xor_cascade_case(Some("reader"), Faults::default()).unwrap();
    xor_cascade_case(Some("holder"), Faults::default()).unwrap();
}

#[test]
fn the_cascade_merges_unfrozen_xor_rows() {
    xor_cascade_case(None, Faults::default()).unwrap();
}

#[test]
fn the_faults_of_the_cascade_fail_the_xor_cases() {
    let f = Faults {
        frozen_cascade_merge: true,
        ..Faults::default()
    };
    assert!(xor_cascade_case(Some("reader"), f).is_err());
    let f = Faults {
        frozen_strash_merge: true,
        ..Faults::default()
    };
    assert!(xor_cascade_case(Some("holder"), f).is_err());
}

/// `r = (a & b) ^ d`; replacing `a & b` by `!c` makes `r` the complement of the row `c ^ d`: a
/// fresh row replaces `r`. The row of a frozen `r` is frozen and holds no entry; the row of an
/// unfrozen one is hashed.
fn xor_row_case(freeze_r: bool, f: Faults) -> Result<(), String> {
    let (mut ir, m, ins) = module(4);
    let (a, b, c, d) = (ins[0], ins[1], ins[2], ins[3]);
    let p = ir.and(m, a, b, None).unwrap();
    let r = ir.xor(m, p, d, None).unwrap();
    ir.add_output(m, "r", 0, r).unwrap();
    let mut net = open(&mut ir, m, f);
    if freeze_r {
        freeze(&mut net, &[id(r)], ACTIVE_EDIT);
    }
    net.replace(id(p), LocalLit::new(id(c), true), true);
    let row = net.output(0).node();
    ensure(
        net.gate_of(row).is_some_and(|g| g.kind == Kind::Xor),
        "the driver is an XOR row",
    )?;
    if freeze_r {
        ensure(
            net.frozen(row),
            "the fresh row of a frozen row is not frozen",
        )?;
        ensure(
            !in_table(&net, row),
            "the fresh row of a frozen row holds an entry",
        )
    } else {
        ensure(
            !net.frozen(row) && in_table(&net, row),
            "the fresh row is hashed",
        )
    }
}

#[test]
fn the_fresh_row_of_a_frozen_xor_row_is_frozen_and_holds_no_entry() {
    xor_row_case(true, Faults::default()).unwrap();
}

#[test]
fn the_fresh_row_of_an_unfrozen_xor_row_is_hashed() {
    xor_row_case(false, Faults::default()).unwrap();
}

#[test]
fn the_fault_that_makes_the_fresh_row_like_any_other_fails_the_xor_row_case() {
    let f = Faults {
        frozen_cascade_merge: true,
        ..Faults::default()
    };
    assert!(xor_row_case(true, f).is_err());
}
