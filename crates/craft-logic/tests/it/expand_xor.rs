//! `expand_xor_in`: every XOR row that is not frozen becomes three ANDs by an edit, with the
//! readers, the outputs and the role references moved to the result, the region tag kept, the
//! frozen rows left as they are and a module without an XOR row untouched. The text form has no
//! syntax for roles, so the cases that need one are here and not in `tests/passes/expand_xor/`.

#![allow(clippy::unwrap_used, reason = "a failed unwrap is a failed test")]

use craft_bit::flat::Serial;
use craft_bit::{BModuleId, BitIr, Lit};
use craft_core::id::DpRegionId;
use craft_db::Role;
use craft_logic::frozen::{ACTIVE_EDIT, EDIT};
use craft_logic::prelude::*;
use craft_logic::{BitNet, Faults, Kind, LocalLit, expand_xor_in};

fn ensure(ok: bool, what: &str) -> Result<(), String> {
    if ok { Ok(()) } else { Err(what.to_owned()) }
}

/// The value of `l` of a session on the inputs `a` and `b` (the nodes `ia` and `ib`).
fn eval(net: &BitNet<&mut BitIr>, l: LocalLit, ia: u32, ib: u32, a: bool, b: bool) -> bool {
    let v = if l.node() == 0 {
        false
    } else if l.node() == ia {
        a
    } else if l.node() == ib {
        b
    } else {
        let g = net.gate_of(l.node()).unwrap();
        let [x, y] = g.fanins.map(|f| eval(net, f, ia, ib, a, b));
        match g.kind {
            Kind::And => x & y,
            Kind::Xor => x ^ y,
        }
    };
    v ^ l.is_compl()
}

fn xor_rows(net: &BitNet<&mut BitIr>) -> usize {
    (1..net.num_ids())
        .filter(|&n| net.gate_of(n).is_some_and(|g| g.kind == Kind::Xor))
        .count()
}

/// `x = a ^ b` in region 0 holding the role `Sum(0)`, read by the output `o0` complemented and by
/// `o1` as it is.
fn role_case(f: Faults) -> Result<(), String> {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let (a, b) = (
        ir.add_input(m, "a", 0).unwrap(),
        ir.add_input(m, "b", 0).unwrap(),
    );
    let r0 = DpRegionId::new(0);
    let x = ir.xor(m, a, b, Some(r0)).unwrap();
    ir.add_output(m, "o", 0, x.not()).unwrap();
    ir.add_output(m, "o", 1, x).unwrap();
    ir.set_arith_ports(m, r0, vec![(Role::Sum(0), x)]);
    let (ia, ib) = (a.node().raw(), b.node().raw());
    let (mut net, _) = BitNet::open_with(&mut ir, m, &Serial, f).unwrap();
    let stats = expand_xor_in(&mut net, &Serial);
    ensure(
        stats.expanded == 1 && stats.frozen == 0,
        "one row is expanded",
    )?;
    ensure(xor_rows(&net) == 0, "no XOR row is left")?;
    for (va, vb) in [(false, false), (false, true), (true, false), (true, true)] {
        let want = va ^ vb;
        ensure(
            eval(&net, net.output(0), ia, ib, va, vb) != want,
            "the complemented reader of the output",
        )?;
        ensure(
            eval(&net, net.output(1), ia, ib, va, vb) == want,
            "the reader of the output",
        )?;
    }
    let pinned = net.pinned_nodes();
    ensure(pinned.len() == 1, "one node holds the role")?;
    let held = pinned[0];
    ensure(
        net.gate_of(held).is_some_and(|g| g.kind == Kind::And) && net.tag(held) != 0,
        "the role is on an AND of the region",
    )?;
    ensure(
        (0..4).all(|i| {
            let (va, vb) = (i & 1 == 1, i & 2 == 2);
            // the role literal is the node or its complement, whichever is the XOR
            let n = eval(&net, LocalLit::new(held, false), ia, ib, va, vb);
            n != (va ^ vb)
        }),
        "the node of the role is the complement of the XOR (the XOR is the node complemented)",
    )?;
    let (ir, done) = net.commit_with(&Serial).map_err(|e| format!("{e:?}"))?;
    ensure(done.roles_dropped == 0, "no role is dropped")?;
    let ports = ir.arith_ports(m, r0).to_vec();
    ensure(
        ports.len() == 1 && ports[0].1.node().raw() == held && ports[0].1.is_compl(),
        "the role literal is the complement of the node it landed on",
    )?;
    Ok(())
}

#[test]
fn the_role_the_output_readers_and_the_tag_follow_the_row() {
    role_case(Faults::default()).unwrap();
}

#[test]
fn the_faults_of_the_roles_the_polarity_and_the_tag_fail_the_role_case() {
    for f in [
        Faults {
            pins_not_moved: true,
            ..Faults::default()
        },
        Faults {
            expand_xor_polarity_lost: true,
            ..Faults::default()
        },
        Faults {
            rebuild_tag_lost: true,
            ..Faults::default()
        },
    ] {
        assert!(role_case(f).is_err(), "{f:?}");
    }
}

fn two_xors() -> (BitIr, BModuleId, [Lit; 2], [Lit; 2]) {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let in_region = ir.xor(m, a, b, Some(DpRegionId::new(0))).unwrap();
    let c = ir.add_input(m, "c", 0).unwrap();
    let plain = ir.xor(m, a, c, None).unwrap();
    ir.add_output(m, "o", 0, in_region).unwrap();
    ir.add_output(m, "o", 1, plain).unwrap();
    (ir, m, [a, b], [in_region, plain])
}

#[test]
fn an_xor_row_frozen_for_the_command_stays_an_xor_and_the_others_are_expanded() {
    let (mut ir, m, _, [frozen, _]) = two_xors();
    let (mut net, _) = BitNet::open(&mut ir, m, &Serial).unwrap();
    net.set_frozen_active(ACTIVE_EDIT);
    // the tag of region 0 is 1, in the class honoured by every command
    net.freeze_marks(&Serial, &[(1, EDIT)]);
    let stats = expand_xor_in(&mut net, &Serial);
    assert_eq!((stats.expanded, stats.frozen), (1, 1));
    assert_eq!(xor_rows(&net), 1);
    let id = frozen.node().raw();
    assert!(net.gate_of(id).is_some_and(|g| g.kind == Kind::Xor));
}

#[test]
fn a_module_without_an_xor_row_is_not_edited() {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let g = ir.and(m, a, b.not(), None).unwrap();
    ir.add_output(m, "o", 0, g).unwrap();
    let (mut net, _) = BitNet::open(&mut ir, m, &Serial).unwrap();
    let before = net.edits();
    let stats = expand_xor_in(&mut net, &Serial);
    assert_eq!((stats.expanded, stats.frozen), (0, 0));
    assert_eq!(net.edits(), before);
}

#[test]
fn a_chain_of_xor_rows_is_expanded_whole_and_keeps_its_function() {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let ins: Vec<Lit> = (0..5)
        .map(|i| ir.add_input(m, &format!("i{i}"), 0).unwrap())
        .collect();
    let mut x = ins[0];
    for &i in &ins[1..] {
        x = ir.xor(m, i, x, None).unwrap();
    }
    ir.add_output(m, "o", 0, x).unwrap();
    let ids: Vec<u32> = ins.iter().map(|l| l.node().raw()).collect();
    let (mut net, _) = BitNet::open(&mut ir, m, &Serial).unwrap();
    let stats = expand_xor_in(&mut net, &Serial);
    assert_eq!(stats.expanded, 4);
    assert_eq!(xor_rows(&net), 0);
    for p in 0..32u32 {
        let v = |k: usize| p >> k & 1 == 1;
        let want = (0..5).fold(false, |a, k| a ^ v(k));
        let got = eval_n(&net, net.output(0), &ids, &v);
        assert_eq!(got, want, "pattern {p}");
    }
}

/// [`eval`] over any number of inputs.
fn eval_n(net: &BitNet<&mut BitIr>, l: LocalLit, ids: &[u32], v: &dyn Fn(usize) -> bool) -> bool {
    let r = if l.node() == 0 {
        false
    } else if let Some(k) = ids.iter().position(|&i| i == l.node()) {
        v(k)
    } else {
        let g = net.gate_of(l.node()).unwrap();
        let [x, y] = g.fanins.map(|f| eval_n(net, f, ids, v));
        match g.kind {
            Kind::And => x & y,
            Kind::Xor => x ^ y,
        }
    };
    r ^ l.is_compl()
}

/// Two rows that only roles hold and one of them reads the other: no reader moves, so the pins
/// do, and no XOR row is left.
#[test]
fn rows_that_only_a_role_holds_are_expanded_and_the_roles_move() {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let c = ir.add_input(m, "c", 0).unwrap();
    let x1 = ir.xor(m, a, b, None).unwrap();
    let x2 = ir.xor(m, c, x1, None).unwrap();
    ir.set_arith_ports(
        m,
        DpRegionId::new(0),
        vec![(Role::Sum(0), x1), (Role::Sum(1), x2)],
    );
    let (mut net, _) = BitNet::open(&mut ir, m, &Serial).unwrap();
    let stats = expand_xor_in(&mut net, &Serial);
    assert_eq!(stats.expanded, 2);
    assert_eq!(xor_rows(&net), 0);
    let ids = [a, b, c].map(|l| l.node().raw());
    let pinned = net.pinned_nodes();
    assert_eq!(pinned.len(), 2);
    for p in 0..8u32 {
        let v = |k: usize| p >> k & 1 == 1;
        let held: Vec<bool> = pinned
            .iter()
            .map(|&n| eval_n(&net, LocalLit::new(n, false), &ids, &v))
            .collect();
        let (x1v, x2v) = (v(0) ^ v(1), v(0) ^ v(1) ^ v(2));
        // the AND a pin sits on is the complement of its XOR
        assert!(
            held.contains(&!x1v) && held.contains(&!x2v),
            "pattern {p}: {held:?}"
        );
    }
}
