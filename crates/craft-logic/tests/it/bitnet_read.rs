//! The read surface of the node ports on a `BitNet`: an XOR row is a leaf of the cuts, of the
//! reconvergence-driven cut and of the divisors, and is read nowhere else. The cases run on the
//! session itself (no `IncAig`). With the fault `cuts_through_xor` the cuts expand the XOR row;
//! with `xor_leaf_unseeded` the row has no cut of itself; each makes the cases fail.

#![allow(clippy::unwrap_used, reason = "a failed unwrap is a failed test")]

use craft_bit::flat::Serial;
use craft_bit::{BModuleId, BitIr, Lit};
use craft_logic::cut::{CutParams, CutStore, reconv_cut};
use craft_logic::prelude::*;
use craft_logic::window::{DivLimits, Marks, collect_divisors, mffc_cone};
use craft_logic::{BitNet, Faults, Kind, LocalLit, Prov};

fn id(l: Lit) -> u32 {
    l.node().raw()
}

fn ensure(ok: bool, what: &str) -> Result<(), String> {
    if ok { Ok(()) } else { Err(what.to_owned()) }
}

struct Case {
    ir: BitIr,
    m: BModuleId,
    /// The inputs a, b, c, d.
    ins: [Lit; 4],
    /// `x = a ^ b`, `g = x & c`, `h = g & d`.
    x: Lit,
    g: Lit,
    h: Lit,
}

fn case() -> Case {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let ins = [0, 1, 2, 3].map(|i| ir.add_input(m, "i", i).unwrap());
    let x = ir.xor(m, ins[0], ins[1], None).unwrap();
    let g = ir.and(m, x, ins[2], None).unwrap();
    let h = ir.and(m, g, ins[3], None).unwrap();
    ir.add_output(m, "o", 0, h).unwrap();
    Case {
        ir,
        m,
        ins,
        x,
        g,
        h,
    }
}

fn sorted(mut v: Vec<u32>) -> Vec<u32> {
    v.sort_unstable();
    v
}

fn leaf_sets(s: &CutStore, node: u32) -> Vec<Vec<u32>> {
    s.get(node)
        .unwrap()
        .iter()
        .map(|c| sorted(c.leaves().to_vec()))
        .collect()
}

fn seeded(net: &BitNet<&mut BitIr>) -> CutStore {
    let mut s = CutStore::new(CutParams::abc_rewrite());
    for i in 0..net.num_inputs() {
        s.set_input(net.input_node(i));
    }
    s
}

/// The cuts of the AND over the XOR row have the row as a leaf and never its operands.
fn cut_lists(f: Faults) -> Result<(), String> {
    let mut c = case();
    let (net, _) = BitNet::open_with(&mut c.ir, c.m, &Serial, f).unwrap();
    let (a, b, cc) = (id(c.ins[0]), id(c.ins[1]), id(c.ins[2]));
    let (x, g) = (id(c.x), id(c.g));
    let mut s = seeded(&net);
    s.compute_recursive_in(&net, g);
    ensure(
        s.get(x).is_some_and(|l| l.len() == 1) && leaf_sets(&s, x) == vec![vec![x]],
        "the XOR row has the cut of itself only",
    )?;
    let l = leaf_sets(&s, g);
    ensure(
        l.contains(&sorted(vec![x, cc])),
        "the AND has the cut with the XOR row as a leaf",
    )?;
    ensure(
        l.iter().all(|v| !v.contains(&a) && !v.contains(&b)),
        "no cut goes through the XOR row",
    )
}

/// The seed survives `forget` and covers a fresh XOR row.
fn seed(f: Faults) -> Result<(), String> {
    let mut c = case();
    let (mut net, _) = BitNet::open_with(&mut c.ir, c.m, &Serial, f).unwrap();
    let (x, g, cc) = (id(c.x), id(c.g), id(c.ins[2]));
    let mut s = seeded(&net);
    s.compute_recursive_in(&net, g);
    s.forget(x);
    s.forget(g);
    s.compute_recursive_in(&net, g);
    ensure(
        s.get(x).is_some() && leaf_sets(&s, x) == vec![vec![x]],
        "the XOR row has its cut again after forget",
    )?;
    ensure(
        leaf_sets(&s, g).contains(&sorted(vec![x, cc])),
        "the AND has the XOR row as a leaf after forget",
    )?;
    // a fresh row, made after the inputs were seeded
    let ia = net.input(0);
    let id_ = net.input(3);
    let fx = net.push_gate(Kind::Xor, [ia, id_], Prov::default());
    let fg = net.and(LocalLit::new(fx, false), net.input(2)).node();
    s.compute_recursive_in(&net, fg);
    ensure(
        s.get(fx).is_some() && leaf_sets(&s, fx) == vec![vec![fx]],
        "a fresh XOR row has the cut of itself",
    )?;
    ensure(
        leaf_sets(&s, fg).contains(&sorted(vec![fx, cc])),
        "the AND over a fresh XOR row has it as a leaf",
    )
}

/// `reconv_cut`, the cone and the divisors stop at the XOR row.
fn windows() -> Result<(), String> {
    let mut c = case();
    let (net, _) = BitNet::open(&mut c.ir, c.m, &Serial).unwrap();
    let (x, g, h) = (id(c.x), id(c.g), id(c.h));
    let (cc, d) = (id(c.ins[2]), id(c.ins[3]));
    let leaves = reconv_cut(&net, h, 8, 100).unwrap();
    ensure(
        sorted(leaves) == sorted(vec![x, cc, d]),
        "the cut of the root has the XOR row as a leaf",
    )?;
    ensure(
        reconv_cut(&net, x, 8, 100).is_none(),
        "an XOR row is not a root",
    )?;
    // A boundary that does not hold the row. The `mffc_cone` read of the AND view is not covered
    // by its own case: its walk only pushes AND nodes the dereference labelled, so it stops at
    // the row with or without `and_fanins`; the check here is the result only.
    let leaves = vec![cc, d];
    let mffc = mffc_cone(
        &net,
        &mut craft_logic::window::MffcScratch::new(),
        h,
        &leaves,
    );
    ensure(mffc == vec![g, h], "the cone ends at the XOR row")?;
    let lim = DivLimits {
        capacity: 150,
        max_leaves: 8,
        fanout_stop: 100,
    };
    let mut marks = Marks::new();
    let dv = collect_divisors(&net, h, &leaves, &mffc, 1000, lim, &mut marks).unwrap();
    ensure(
        dv.nodes == vec![cc, d, x, g, h],
        "the divisors are the leaves, the XOR row and the cone, not its operands",
    )
}

#[test]
fn the_cuts_have_the_xor_row_as_a_leaf() {
    cut_lists(Faults::default()).unwrap();
}

#[test]
fn the_seed_survives_forget_and_covers_fresh_xor_rows() {
    seed(Faults::default()).unwrap();
}

#[test]
fn reconv_cut_and_divisors_stop_at_the_xor_row() {
    windows().unwrap();
}

#[test]
fn the_fault_cuts_through_xor_fails_the_cut_cases() {
    let f = Faults {
        cuts_through_xor: true,
        ..Faults::default()
    };
    assert_eq!(
        cut_lists(f),
        Err("the XOR row has the cut of itself only".to_owned())
    );
    assert_eq!(
        seed(f),
        Err("the XOR row has its cut again after forget".to_owned())
    );
}

#[test]
fn the_fault_xor_leaf_unseeded_fails_the_cut_cases() {
    let f = Faults {
        xor_leaf_unseeded: true,
        ..Faults::default()
    };
    assert_eq!(
        cut_lists(f),
        Err("the XOR row has the cut of itself only".to_owned())
    );
    assert_eq!(
        seed(f),
        Err("the XOR row has its cut again after forget".to_owned())
    );
}
