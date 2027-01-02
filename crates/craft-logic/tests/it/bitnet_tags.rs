//! The tags of the node ports on a `BitNet` with two regions: a cut never crosses a region, the
//! reconvergence-driven cut does not expand a node of another region, and the gates `dec` makes
//! take the tag and origin of the root and are looked up in its tag. With the fault
//! `cut_across_tags` the cuts ignore the tags; with `build_in_tag0` the gates are made and looked
//! up in tag 0; each makes the cases fail.

#![allow(clippy::unwrap_used, reason = "a failed unwrap is a failed test")]

use craft_bit::flat::Serial;
use craft_bit::{BModuleId, BitIr, Lit};
use craft_core::id::DpRegionId;
use craft_logic::cut::{CutParams, CutStore, reconv_cut};
use craft_logic::dec::{self, DecShape};
use craft_logic::prelude::*;
use craft_logic::{BitNet, Faults, Prov};

fn id(l: Lit) -> u32 {
    l.node().raw()
}

fn ensure(ok: bool, what: &str) -> Result<(), String> {
    if ok { Ok(()) } else { Err(what.to_owned()) }
}

/// The regions 0 and 1 are the tags 1 and 2 (`craft_bit::hash::tag_of`).
const T1: u32 = 1;
const T2: u32 = 2;

struct Case {
    ir: BitIr,
    m: BModuleId,
    /// The inputs a, b, c, d.
    ins: [Lit; 4],
    /// `z = a & b` in tag 0, `g1 = a & b` in tag 1, `g2 = g1 & c` and `h = g2 & d` in tag 2,
    /// `zc = z & c` in tag 0.
    z: Lit,
    g1: Lit,
    g2: Lit,
    h: Lit,
    zc: Lit,
}

fn case() -> Case {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let ins = [0, 1, 2, 3].map(|i| ir.add_input(m, "i", i).unwrap());
    let (r1, r2) = (Some(DpRegionId::new(0)), Some(DpRegionId::new(1)));
    let z = ir.and(m, ins[0], ins[1], None).unwrap();
    let g1 = ir.and(m, ins[0], ins[1], r1).unwrap();
    let g2 = ir.and(m, g1, ins[2], r2).unwrap();
    let h = ir.and(m, g2, ins[3], r2).unwrap();
    let zc = ir.and(m, z, ins[2], None).unwrap();
    ir.add_output(m, "o", 0, h).unwrap();
    ir.add_output(m, "p", 1, zc).unwrap();
    Case {
        ir,
        m,
        ins,
        z,
        g1,
        g2,
        h,
        zc,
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

/// A fanin of another tag gives only its trivial cut.
fn cut_lists(f: Faults) -> Result<(), String> {
    let mut c = case();
    let (net, _) = BitNet::open_with(&mut c.ir, c.m, &Serial, f).unwrap();
    let (a, b, cc, d) = (id(c.ins[0]), id(c.ins[1]), id(c.ins[2]), id(c.ins[3]));
    let (g1, g2, h) = (id(c.g1), id(c.g2), id(c.h));
    ensure(
        net.tag(g1) == T1 && net.tag(g2) == T2 && net.tag(h) == T2,
        "the regions are the tags 1 and 2",
    )?;
    let mut s = CutStore::new(CutParams::abc_rewrite());
    for i in 0..net.num_inputs() {
        s.set_input(net.input_node(i));
    }
    s.compute_recursive_in(&net, h);
    // g1 is in its own region: its cuts over the inputs stay.
    ensure(
        leaf_sets(&s, g1).contains(&sorted(vec![a, b])),
        "the cuts of g1 reach the inputs",
    )?;
    let l = leaf_sets(&s, g2);
    ensure(
        l.contains(&sorted(vec![g1, cc])),
        "g2 has the cut with g1 as a leaf",
    )?;
    ensure(
        l.iter().all(|v| !v.contains(&a) && !v.contains(&b)),
        "no cut of g2 crosses into the tag of g1",
    )?;
    let l = leaf_sets(&s, h);
    ensure(
        l.contains(&sorted(vec![g1, cc, d])),
        "h has the cut with g1 as a leaf",
    )?;
    ensure(
        l.iter().all(|v| !v.contains(&a) && !v.contains(&b)),
        "no cut of h crosses into the tag of g1",
    )
}

/// `leaf_cost` is 999 outside the root's tag, seen through the leaves of `reconv_cut`.
fn reconv(f: Faults) -> Result<(), String> {
    let mut c = case();
    let (net, _) = BitNet::open_with(&mut c.ir, c.m, &Serial, f).unwrap();
    let (a, b, cc, d) = (id(c.ins[0]), id(c.ins[1]), id(c.ins[2]), id(c.ins[3]));
    let (g1, h) = (id(c.g1), id(c.h));
    let leaves = sorted(reconv_cut(&net, h, 8, 100).unwrap());
    ensure(
        leaves == sorted(vec![g1, cc, d]),
        "the cut of h does not expand g1 of another tag",
    )?;
    // In its own region the same node is expanded.
    ensure(
        sorted(reconv_cut(&net, g1, 8, 100).unwrap()) == sorted(vec![a, b]),
        "the cut of g1 reaches the inputs",
    )
}

/// A graph with one AND of its two leaves.
struct And2;

impl DecShape for And2 {
    fn num_leaves(&self) -> usize {
        2
    }
    fn is_const(&self) -> bool {
        false
    }
    fn root(&self) -> (usize, bool) {
        (2, false)
    }
    fn num_and(&self) -> usize {
        1
    }
    fn and_edges(&self, _k: usize) -> [(usize, bool); 2] {
        [(0, false), (1, false)]
    }
}

/// The gates `dec::build` makes take the root's tag and origin.
fn build_prov(f: Faults) -> Result<(), String> {
    let mut c = case();
    let (mut net, _) = BitNet::open_with(&mut c.ir, c.m, &Serial, f).unwrap();
    let leaves = [net.input(0), net.input(1)];
    let want = Prov {
        tag: T2,
        origin: 7,
        frozen: 0,
    };
    let new = dec::build(&mut net, &And2, &leaves, false, want);
    ensure(
        net.prov(new.node()) == want,
        "the made gate has the tag and origin of the root",
    )?;
    ensure(
        new.node() != id(c.z) && new.node() != id(c.g1),
        "an equal gate of another tag is not reused",
    )
}

/// `count_new` looks up in the tag of the root.
fn lookup(f: Faults) -> Result<(), String> {
    let mut c = case();
    let (net, _) = BitNet::open_with(&mut c.ir, c.m, &Serial, f).unwrap();
    let leaves = [net.input(0), net.input(1)];
    let (g2, zc) = (id(c.g2), id(c.zc));
    let mffc = craft_logic::window::MffcScratch::new();
    // The root in tag 2: the equal gates of tags 0 and 1 are not reused, so one gate is new.
    ensure(
        dec::count_new(&net, &mffc, g2, &And2, &leaves, 10, 100) == Some(1),
        "an equal gate of another tag is not reused in the count",
    )?;
    // The root in tag 0: the gate of tag 0 is found.
    ensure(
        dec::count_new(&net, &mffc, zc, &And2, &leaves, 10, 100) == Some(0),
        "the equal gate of the root's tag is reused in the count",
    )
}

/// The root in its own non-zero tag reuses the equal gate of that tag.
fn build_reuse(f: Faults) -> Result<(), String> {
    let mut c = case();
    let (mut net, _) = BitNet::open_with(&mut c.ir, c.m, &Serial, f).unwrap();
    let leaves = [net.input(0), net.input(1)];
    let new = dec::build(
        &mut net,
        &And2,
        &leaves,
        false,
        Prov {
            tag: T1,
            origin: 7,
            frozen: 0,
        },
    );
    ensure(
        new.node() == id(c.g1),
        "the equal gate of the root's own tag is reused",
    )
}

#[test]
fn a_fanin_of_another_tag_needs_no_seed() {
    let mut c = case();
    let (net, _) = BitNet::open_with(&mut c.ir, c.m, &Serial, Faults::default()).unwrap();
    let (g1, g2, cc) = (id(c.g1), id(c.g2), id(c.ins[2]));
    let mut s = CutStore::new(CutParams::abc_rewrite());
    s.set_input(cc);
    // g1 has no set: it is of another tag, so a leaf of g2 all the same.
    s.compute(&net, g2);
    assert!(leaf_sets(&s, g2).contains(&sorted(vec![g1, cc])));
}

#[test]
fn the_equal_gate_of_the_roots_own_tag_is_reused() {
    build_reuse(Faults::default()).unwrap();
}

#[test]
fn a_fanin_of_another_tag_gives_only_its_trivial_cut() {
    cut_lists(Faults::default()).unwrap();
}

#[test]
fn leaf_cost_is_999_outside_the_roots_tag() {
    reconv(Faults::default()).unwrap();
}

#[test]
fn built_gates_take_the_roots_tag_and_origin() {
    build_prov(Faults::default()).unwrap();
}

#[test]
fn counting_looks_up_in_the_roots_tag() {
    lookup(Faults::default()).unwrap();
}

#[test]
fn the_fault_cut_across_tags_fails_the_cut_cases() {
    let f = Faults {
        cut_across_tags: true,
        ..Faults::default()
    };
    assert_eq!(
        cut_lists(f),
        Err("no cut of g2 crosses into the tag of g1".to_owned())
    );
    assert_eq!(
        reconv(f),
        Err("the cut of h does not expand g1 of another tag".to_owned())
    );
}

#[test]
fn the_fault_build_in_tag0_fails_the_build_cases() {
    let f = Faults {
        build_in_tag0: true,
        ..Faults::default()
    };
    assert_eq!(
        build_prov(f),
        Err("the made gate has the tag and origin of the root".to_owned())
    );
    assert_eq!(
        lookup(f),
        Err("an equal gate of another tag is not reused in the count".to_owned())
    );
}
