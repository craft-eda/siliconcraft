//! Roles, renumbering and levels in the shared algorithms, on the primitives of a `BitNet`:
//! the count of a cone does not free a pinned node, `renumber` keeps an unread pinned node, a
//! root that nothing reads and a role holds is not a root of the passes, a pinned root is not
//! replaced across regions, and an XOR row is a gate of the level rules.
//!
//! Each case is a function of the faults, so a second test turns one on and sees the case fail
//! with the message of the check it guards.

#![allow(clippy::unwrap_used, reason = "a failed unwrap is a failed test")]

use sc_bit::flat::Serial;
use sc_bit::{BModuleId, BitIr, Lit};
use sc_core::id::DpRegionId;
use sc_db::Role;
use sc_logic::dec::{self, DecShape};
use sc_logic::prelude::*;
use sc_logic::window::MffcScratch;
use sc_logic::{BitNet, Faults, Kind, LocalLit, Reader};

fn id(l: Lit) -> u32 {
    l.node().raw()
}

fn ensure(ok: bool, what: &str) -> Result<(), String> {
    if ok { Ok(()) } else { Err(what.to_owned()) }
}

fn pin(ir: &mut BitIr, m: BModuleId, l: Lit) {
    ir.set_arith_ports(m, DpRegionId::new(0), vec![(Role::Sum(0), l)]);
}

// ---- I4(a): the count of the cone ----

/// `g = a & b` holds a role, `h = g & c` reads it and is the root.
fn counted(f: Faults) -> Result<(), String> {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let [a, b, c] = [0, 1, 2].map(|i| ir.add_input(m, "i", i).unwrap());
    let g = ir.and(m, a, b, None).unwrap();
    let h = ir.and(m, g, c, None).unwrap();
    ir.add_output(m, "o", 0, h).unwrap();
    pin(&mut ir, m, g);
    let (net, _) = BitNet::open_with(&mut ir, m, &Serial, f).unwrap();
    let mut m = MffcScratch::new();
    ensure(
        m.label(&net, id(h), &[]) == 1,
        "a pinned fanin is not in the cone",
    )?;
    ensure(
        m.contains(id(h)) && !m.contains(id(g)),
        "only the root is labelled",
    )
}

/// The root holds the role: its own cone is still counted.
fn counted_root(f: Faults) -> Result<(), String> {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let [a, b, c] = [0, 1, 2].map(|i| ir.add_input(m, "i", i).unwrap());
    let g = ir.and(m, a, b, None).unwrap();
    let h = ir.and(m, g, c, None).unwrap();
    ir.add_output(m, "o", 0, h).unwrap();
    pin(&mut ir, m, h);
    let (net, _) = BitNet::open_with(&mut ir, m, &Serial, f).unwrap();
    let mut m = MffcScratch::new();
    ensure(
        m.label(&net, id(h), &[]) == 2,
        "a pinned root has its own cone",
    )
}

#[test]
fn a_pinned_fanin_is_not_in_the_cone() {
    counted(Faults::default()).unwrap();
    counted_root(Faults::default()).unwrap();
}

#[test]
fn the_fault_pins_not_counted_fails_the_count() {
    let f = Faults {
        pins_not_counted: true,
        ..Faults::default()
    };
    assert_eq!(
        counted(f),
        Err("a pinned fanin is not in the cone".to_owned())
    );
    // the root is not a fanin: the fault does not touch it
    counted_root(f).unwrap();
}

// ---- I4(c): renumber keeps an unread pinned node ----

/// `o = b & c` is the only output; `k = a & c` is read only by `g = a & k`, which holds a role.
fn renumbered(f: Faults) -> Result<(), String> {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let [a, b, c] = [0, 1, 2].map(|i| ir.add_input(m, "i", i).unwrap());
    let o = ir.and(m, b, c, None).unwrap();
    let k = ir.and(m, a, c, None).unwrap();
    let g = ir.and(m, a, k, None).unwrap();
    ir.add_output(m, "o", 0, o).unwrap();
    pin(&mut ir, m, g);
    let (mut net, _) = BitNet::open_with(&mut ir, m, &Serial, f).unwrap();
    ensure(net.num_fanouts(id(g)) == 0, "the held node is unread")?;
    net.renumber();
    // constant, three inputs, the cone of the output, then the cone of the pin
    ensure(net.num_ands() == 3, "the unread pinned cone keeps its ids")?;
    ensure(
        net.is_and(4) && net.is_and(5) && net.is_and(6),
        "ids 4, 5 and 6 are gates",
    )?;
    ensure(net.pinned(6), "the pin is on the last id")?;
    let (_, done) = net.commit().unwrap();
    ensure(done.roles_dropped == 0, "no role is dropped")?;
    let ports = ir.arith_ports(m, DpRegionId::new(0)).to_vec();
    ensure(ports.len() == 1, "the role stays")?;
    ensure(ir.is_alive(ports[0].1.node()), "the role names a live row")
}

#[test]
fn renumber_keeps_an_unread_pinned_node_with_its_cone() {
    renumbered(Faults::default()).unwrap();
}

#[test]
fn the_fault_renumber_drops_pins_fails_renumber() {
    let f = Faults {
        renumber_drops_pins: true,
        ..Faults::default()
    };
    assert_eq!(
        renumbered(f),
        Err("the unread pinned cone keeps its ids".to_owned())
    );
}

// ---- the unread roots ----

/// `g` holds a role and nothing reads it; `h` is unread and holds none; `o` is read.
fn roots(f: Faults) -> Result<(), String> {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let [a, b, c] = [0, 1, 2].map(|i| ir.add_input(m, "i", i).unwrap());
    let o = ir.and(m, a, b, None).unwrap();
    let g = ir.and(m, b, c, None).unwrap();
    let h = ir.and(m, a, c, None).unwrap();
    ir.add_output(m, "o", 0, o).unwrap();
    pin(&mut ir, m, g);
    let (net, _) = BitNet::open_with(&mut ir, m, &Serial, f).unwrap();
    ensure(
        dec::skips_root(&net, id(g)),
        "an unread pinned node is not a root",
    )?;
    ensure(
        !dec::skips_root(&net, id(h)),
        "an unread node without a role is a root as before",
    )?;
    ensure(!dec::skips_root(&net, id(o)), "a read node is a root")
}

#[test]
fn an_unread_pinned_node_is_not_a_root() {
    roots(Faults::default()).unwrap();
}

#[test]
fn the_fault_visit_unread_roots_fails_the_root_rule() {
    let f = Faults {
        visit_unread_roots: true,
        ..Faults::default()
    };
    assert_eq!(
        roots(f),
        Err("an unread pinned node is not a root".to_owned())
    );
}

// ---- a pinned root is not replaced across regions ----

/// A graph that is its first leaf.
struct Leaf;

impl DecShape for Leaf {
    fn num_leaves(&self) -> usize {
        2
    }
    fn is_const(&self) -> bool {
        false
    }
    fn root(&self) -> (usize, bool) {
        (0, false)
    }
    fn num_and(&self) -> usize {
        0
    }
    fn and_edges(&self, _k: usize) -> [(usize, bool); 2] {
        unreachable!("a leaf has no gate")
    }
}

/// `r = L & (L | x)` with `r` and the OR in region 0 (tag 1) and `L` in region 1 (tag 2); the
/// function of `r` is `L`. `r` holds a role when `pinned`.
fn across(f: Faults, pinned: bool) -> Result<(), String> {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let [a, b, x] = [0, 1, 2].map(|i| ir.add_input(m, "i", i).unwrap());
    let (t, u) = (Some(DpRegionId::new(0)), Some(DpRegionId::new(1)));
    let l = ir.and(m, a, b, u).unwrap();
    let or = ir.and(m, l.not(), x.not(), t).unwrap().not();
    let r = ir.and(m, l, or, t).unwrap();
    ir.add_output(m, "o", 0, r).unwrap();
    if pinned {
        pin(&mut ir, m, r);
    }
    let (net, _) = BitNet::open_with(&mut ir, m, &Serial, f).unwrap();
    ensure(
        net.tag(id(r)) == 1 && net.tag(id(l)) == 2,
        "the root is in tag 1 and the leaf in tag 2",
    )?;
    let leaves = [LocalLit::new(id(l), false), LocalLit::new(id(x), false)];
    let got = dec::count_new_level(&net, id(r), &Leaf, &leaves, 10, 100);
    if pinned {
        ensure(
            got.is_none(),
            "a root that holds a role is not replaced by a node of another tag",
        )?;
        ensure(
            !dec::may_take_over(&net, id(r), id(l)),
            "the rule says no for the node of another tag",
        )?;
        ensure(
            dec::may_take_over(&net, id(r), id(or)),
            "a node of the root's own tag may take over",
        )?;
        ensure(
            dec::may_take_over(&net, id(r), id(x)),
            "an input is in no region and may take over",
        )?;
        let swapped = [leaves[1], leaves[0]];
        ensure(
            dec::count_new_level(&net, id(r), &Leaf, &swapped, 10, 100) == Some((0, 0)),
            "a root that holds a role may be replaced by an input",
        )
    } else {
        ensure(
            got == Some((0, 0)),
            "a root without a role may be replaced by a node of another tag",
        )
    }
}

#[test]
fn a_pinned_root_is_not_replaced_by_a_node_of_another_tag() {
    across(Faults::default(), true).unwrap();
    across(Faults::default(), false).unwrap();
}

#[test]
fn the_fault_pinned_root_across_tags_fails_the_rule() {
    let f = Faults {
        pinned_root_across_tags: true,
        ..Faults::default()
    };
    assert_eq!(
        across(f, true),
        Err("a root that holds a role is not replaced by a node of another tag".to_owned())
    );
}

// ---- I9: XOR rows in the level rules ----

/// The level of `n` from its gates, read through `gate_of` (an XOR row is a gate).
fn level_of(net: &BitNet<&mut BitIr>, n: u32, memo: &mut Vec<Option<u32>>) -> u32 {
    if let Some(v) = memo[n as usize] {
        return v;
    }
    let v = match net.gate_of(n) {
        Some(g) => {
            1 + level_of(net, g.fanins[0].node(), memo).max(level_of(net, g.fanins[1].node(), memo))
        }
        None => 0,
    };
    memo[n as usize] = Some(v);
    v
}

/// The reverse level of `n`: one above the highest reverse level of its readers, 0 for an output.
fn rlevel_of(net: &BitNet<&mut BitIr>, n: u32, memo: &mut Vec<Option<u32>>) -> u32 {
    if let Some(v) = memo[n as usize] {
        return v;
    }
    let mut top = 0;
    for r in net.fanouts(n) {
        if let Reader::Gate(g) = r {
            top = top.max(rlevel_of(net, g, memo));
        }
    }
    let v = 1 + top;
    memo[n as usize] = Some(v);
    v
}

/// Whether every live gate row (an AND or an XOR) has the level and the required level of a
/// fresh computation, with `level_max` the largest level that was fixed.
fn fresh(net: &BitNet<&mut BitIr>, level_max: u32) -> Result<(), String> {
    let n = net.num_ids();
    let mut lm = vec![None; n as usize];
    let mut rm = vec![None; n as usize];
    for i in 0..n {
        if net.gate_of(i).is_none() {
            continue;
        }
        let want = level_of(net, i, &mut lm);
        if net.level(i) != want {
            return Err(format!("level of {i}: {} not {want}", net.level(i)));
        }
        let want = i64::from(level_max) + 1 - i64::from(rlevel_of(net, i, &mut rm));
        if net.required_level(i) != want {
            return Err(format!(
                "required level of {i}: {} not {want}",
                net.required_level(i)
            ));
        }
    }
    Ok(())
}

/// `x = a ^ b` is the first gate row and reads `g = a & c`, a later row (set by a write of its
/// operand); `h = x & c` is the output.
fn later_operand(f: Faults) -> Result<(), String> {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let [a, b, c] = [0, 1, 2].map(|i| ir.add_input(m, "i", i).unwrap());
    let x = ir.xor(m, a, b, None).unwrap();
    let g = ir.and(m, a, c, None).unwrap();
    let h = ir.and(m, x, c, None).unwrap();
    ir.set_fanin(x.node(), 0, g).unwrap();
    ir.add_output(m, "o", 0, h).unwrap();
    let (mut net, _) = BitNet::open_with(&mut ir, m, &Serial, f).unwrap();
    ensure(
        !net.aux().topo(),
        "an XOR row that reads a later row makes the ids not topological",
    )?;
    net.start_reverse_levels();
    ensure(
        net.aux().reverse_fallbacks() == 1,
        "the reverse levels take the reverse DFS",
    )?;
    // the reverse DFS lists a node after its readers: the order is a function of the readers
    let order = net.dfs_reverse();
    ensure(
        order.contains(&id(x)) && order.contains(&id(g)),
        "the reverse DFS walks through the XOR row",
    )?;
    let lm = net.level(id(h));
    fresh(&net, lm)
}

#[test]
fn an_xor_row_that_reads_a_later_row_takes_the_reverse_dfs() {
    later_operand(Faults::default()).unwrap();
}

#[test]
fn the_fault_xor_levels_stale_fails_the_topo_check() {
    let f = Faults {
        xor_levels_stale: true,
        ..Faults::default()
    };
    assert_eq!(
        later_operand(f),
        Err("an XOR row that reads a later row makes the ids not topological".to_owned())
    );
}

/// `p = a & b`, `q = p & c`, `g2 = c & d`, `x = q ^ d`, `h = x & e`, `w = a & c`, `z = w ^ d`,
/// `k = g2 & a`, `y = b ^ c`; the outputs are `h`, `g2`, `k`, `z` and `y`. The case `which`
/// replaces a node with the levels kept; the fault is turned on after the reverse levels are made,
/// so the first fresh check holds with it.
fn replaced(fault: bool, which: usize) -> Result<(), String> {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let [a, b, c, d, e] = [0, 1, 2, 3, 4].map(|i| ir.add_input(m, "i", i).unwrap());
    let p = ir.and(m, a, b, None).unwrap();
    let q = ir.and(m, p, c, None).unwrap();
    let g2 = ir.and(m, c, d, None).unwrap();
    let x = ir.xor(m, q, d, None).unwrap();
    let h = ir.and(m, x, e, None).unwrap();
    let w = ir.and(m, a, c, None).unwrap();
    let z = ir.xor(m, w, d, None).unwrap();
    let k = ir.and(m, g2, a, None).unwrap();
    let y = ir.xor(m, b, c, None).unwrap();
    for (i, l) in [h, g2, k, z, y].into_iter().enumerate() {
        ir.add_output(m, "o", u32::try_from(i).unwrap(), l).unwrap();
    }
    let (mut net, _) = BitNet::open(&mut ir, m, &Serial).unwrap();
    for l in [x, z, y] {
        assert_eq!(net.gate_of(id(l)).unwrap().kind, Kind::Xor, "an XOR row");
    }
    ensure(net.aux().topo(), "the rows are in order")?;
    net.start_reverse_levels();
    net.aux_mut().faults.xor_levels_stale = fault;
    let lm = (0..net.num_outputs())
        .map(|i| net.level(net.output(i).node()))
        .max()
        .unwrap();
    fresh(&net, lm)?;
    let (old, new) = match which {
        // the XOR row `x` changes its operand in place
        0 => (id(q), LocalLit::new(id(g2), false)),
        // an AND under the XOR row changes in place: the XOR row is its reader
        1 => (id(p), LocalLit::new(id(a), false)),
        // an output driver is replaced by an XOR row that only an output read
        2 => (id(g2), LocalLit::new(id(z), false)),
        // an AND changes in place to read an XOR row: the row is its fanin
        _ => (id(e), LocalLit::new(id(y), false)),
    };
    net.replace(old, new, true);
    fresh(&net, lm).map_err(|e| format!("after replace: {e}"))
}

#[test]
fn replace_keeps_the_levels_of_a_body_with_xor_rows() {
    for which in 0..4 {
        replaced(false, which).unwrap_or_else(|e| panic!("case {which}: {e}"));
    }
}

#[test]
fn the_fault_xor_levels_stale_fails_the_update() {
    let want = [
        "after replace: required level of 8: 3 not 2",
        "after replace: required level of 11: 3 not 2",
        "after replace: required level of 11: 3 not 2",
        "after replace: required level of 14: 4 not 3",
    ];
    for (which, w) in want.into_iter().enumerate() {
        assert_eq!(replaced(true, which), Err(w.to_owned()), "case {which}");
    }
}

// ---- resub: the price asks the rule of roles again ----

/// `r = l & (l | x)` is equal to `l`, a node of another tag. A decision made while `r` holds no
/// role takes `l`; if a role has moved onto `r` since (an earlier splice of the wave), the price
/// refuses it, as the decision does.
fn resub_across(f: Faults) -> Result<(), String> {
    use sc_logic::resub::{ResubParams, Scratch, evaluate};
    let build = |pinned: bool| {
        let mut ir = BitIr::new();
        let m = ir.add_module("m");
        let [a, b, x] = [0, 1, 2].map(|i| ir.add_input(m, "i", i).unwrap());
        let (t, u) = (Some(DpRegionId::new(0)), Some(DpRegionId::new(1)));
        let l = ir.and(m, a, b, u).unwrap();
        let or = ir.and(m, l.not(), x.not(), t).unwrap().not();
        let r = ir.and(m, l, or, t).unwrap();
        ir.add_output(m, "o", 0, r).unwrap();
        if pinned {
            pin(&mut ir, m, r);
        }
        (ir, m, r)
    };
    let (mut ir, m, r) = build(false);
    let (mut net, _) = BitNet::open_with(&mut ir, m, &Serial, f).unwrap();
    net.start_reverse_levels();
    let Some(c) = evaluate(&net, id(r), ResubParams::default(), &mut Scratch::new()) else {
        return Err("no decision on the unpinned root".to_owned());
    };
    ensure(
        c.price(&net, &mut MffcScratch::new()).is_some(),
        "the price of the decision on the network it was made on",
    )?;
    let (mut ir2, m2, r2) = build(true);
    let (mut net2, _) = BitNet::open_with(&mut ir2, m2, &Serial, f).unwrap();
    net2.start_reverse_levels();
    ensure(id(r) == id(r2), "the two modules number the nodes alike")?;
    ensure(c.alive(&net2), "the decision is alive on the pinned module")?;
    ensure(
        c.price(&net2, &mut MffcScratch::new()).is_none(),
        "a root that holds a role is not replaced by a divisor of another tag",
    )
}

#[test]
fn the_price_of_resub_does_not_move_a_role_across_regions() {
    resub_across(Faults::default()).unwrap();
}

#[test]
fn the_fault_pinned_root_across_tags_fails_the_price_of_resub() {
    let f = Faults {
        pinned_root_across_tags: true,
        ..Faults::default()
    };
    assert_eq!(
        resub_across(f),
        Err("a root that holds a role is not replaced by a divisor of another tag".to_owned())
    );
}
