//! A role of an arithmetic region is a reference on the node that holds it: no delete path of a
//! session frees a pinned node, and a replacement moves the pin to the node that takes over.
//!
//! One case for each delete path (`Edit::delete_node` and its cascade, the XOR branch of the
//! unread removal at open, `aig_cleanup` and `aig_delete_rec`, `aig_replace`). Each case is a
//! function of the faults, so a second test turns `ignore_pins` on and sees it fail. The bodies
//! are built from the builders of the IR and then get their role through `set_arith_ports`
//! (the text form has no syntax for roles).

#![allow(clippy::unwrap_used, reason = "a failed unwrap is a failed test")]

use craft_bit::flat::Serial;
use craft_bit::{BModuleId, BitIr, Lit, State, View};
use craft_core::id::DpRegionId;
use craft_db::Role;
use craft_logic::prelude::*;
use craft_logic::{BitNet, Faults, LocalLit, Obj};

const REGION: u32 = 0;

/// A module with inputs `a`, `b`, `c`; the role `Sum(0)` is set on the literal that `role`
/// picks from what `build` made.
fn module(
    build: impl FnOnce(&mut BitIr, BModuleId, [Lit; 3]) -> Vec<Lit>,
    role: impl FnOnce(&[Lit]) -> Lit,
) -> (BitIr, BModuleId, [Lit; 3], Vec<Lit>) {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let abc = [0, 1, 2].map(|i| ir.add_input(m, "i", i).unwrap());
    let made = build(&mut ir, m, abc);
    let held = role(&made);
    ir.set_arith_ports(m, DpRegionId::new(REGION), vec![(Role::Sum(0), held)]);
    (ir, m, abc, made)
}

/// The local id of a node of the only module of a fresh IR.
fn id(l: Lit) -> u32 {
    l.node().raw()
}

fn live(net: &BitNet<&mut BitIr>, l: Lit) -> bool {
    !matches!(net.body().view(id(l)), View::State(State::Dead))
}

fn ensure(ok: bool, what: &str) -> Result<(), String> {
    if ok { Ok(()) } else { Err(what.to_owned()) }
}

fn ports(ir: &BitIr, m: BModuleId) -> Vec<(Role, Lit)> {
    ir.arith_ports(m, DpRegionId::new(REGION)).to_vec()
}

/// `delete_node` and its cascade: `h = g & c` is replaced by `c`, `g` loses its last reader and
/// holds a role.
fn cascade(f: Faults) -> Result<(), String> {
    let (mut ir, m, [_, _, c], made) = module(
        |ir, m, [a, b, c]| {
            let g = ir.and(m, a, b, None).unwrap();
            let h = ir.and(m, g, c, None).unwrap();
            ir.add_output(m, "o", 0, h).unwrap();
            vec![g, h]
        },
        |v| v[0],
    );
    let (g, h) = (made[0], made[1]);
    {
        let (mut net, _) = BitNet::open_with(&mut ir, m, &Serial, f).unwrap();
        net.replace(id(h), LocalLit::new(id(c), false), true);
        ensure(!live(&net, h), "the replaced node is gone")?;
        ensure(net.num_fanouts(id(g)) == 0, "the pinned node has no reader")?;
        ensure(
            matches!(net.obj(id(g)), Obj::And(_)),
            "the pinned node survives the cascade",
        )?;
        // asking for its deletion directly does not free it either
        net.delete_node(id(g));
        ensure(
            matches!(net.obj(id(g)), Obj::And(_)),
            "the pinned node survives delete_node",
        )?;
        net.commit().unwrap();
    }
    ensure(
        ports(&ir, m) == vec![(Role::Sum(0), g)],
        "the role is where it was",
    )?;
    ensure(ir.is_alive(g.node()), "the row of the role is alive")
}

/// A replacement moves the pin to the node that takes over, and the old node goes.
fn replace_moves(f: Faults) -> Result<(), String> {
    let (mut ir, m, [_, _, c], made) = module(
        |ir, m, [a, b, _]| {
            let g = ir.and(m, a, b, None).unwrap();
            ir.add_output(m, "o", 0, g).unwrap();
            vec![g]
        },
        |v| v[0],
    );
    let g = made[0];
    {
        let (mut net, _) = BitNet::open_with(&mut ir, m, &Serial, f).unwrap();
        ensure(net.pinned(id(g)), "the role holder is pinned at open")?;
        net.replace(id(g), LocalLit::new(id(c), false), true);
        ensure(net.pinned(id(c)), "the pin is on the new node")?;
        ensure(!net.pinned(id(g)), "the old node holds no pin")?;
        ensure(!live(&net, g), "the old node is deleted")?;
        net.commit().unwrap();
    }
    ensure(
        ports(&ir, m) == vec![(Role::Sum(0), c)],
        "the role follows to the new node",
    )
}

/// An unread duplicate XOR that holds a role: the open merges it into the XOR it equals (the
/// folding pass moves the role with the merge) and the pin is on the XOR that stays.
fn unread_xor(f: Faults) -> Result<(), String> {
    let (mut ir, m, _, made) = module(
        |ir, m, [a, b, _]| {
            let x1 = ir.xor(m, a, b, None).unwrap();
            let x2 = ir.xor(m, a, b, None).unwrap();
            ir.add_output(m, "o", 0, x1).unwrap();
            vec![x1, x2]
        },
        |v| v[1],
    );
    let (x1, x2) = (made[0], made[1]);
    let (net, rep) = BitNet::open_with(&mut ir, m, &Serial, f).unwrap();
    ensure(rep.duplicates == 1, "one duplicate")?;
    ensure(
        (rep.merged, rep.kept) == (1, 0),
        "the pinned duplicate is merged",
    )?;
    ensure(!live(&net, x2), "the merged XOR is gone")?;
    ensure(
        net.pinned(id(x1)) && !net.pinned(id(x2)),
        "the pin is on the XOR that stays",
    )?;
    ensure(net.aux().cascade_pops() == 0, "no cascade")
}

/// The XOR branch, operands: an unread XOR over one node twice (a tie) is removed and the AND it
/// read loses its last reader; the AND holds a role.
fn unread_xor_operand(f: Faults) -> Result<(), String> {
    let (mut ir, m, _, made) = module(
        |ir, m, [a, b, _]| {
            let g = ir.and(m, a, b, None).unwrap();
            let t = ir.xor(m, g, g, None).unwrap();
            ir.add_output(m, "o", 0, a).unwrap();
            vec![g, t]
        },
        |v| v[0],
    );
    let (g, t) = (made[0], made[1]);
    let (net, rep) = BitNet::open_with(&mut ir, m, &Serial, f).unwrap();
    ensure(rep.ties == 1, "one tie")?;
    ensure(!live(&net, t), "the unread tie is removed")?;
    ensure(
        matches!(net.obj(id(g)), Obj::And(_)),
        "the pinned operand stays",
    )
}

/// `aig_cleanup` leaves the pinned node without readers and removes the other one.
fn cleanup(f: Faults) -> Result<(), String> {
    let (mut ir, m, _, made) = module(
        |ir, m, [a, b, c]| {
            let g = ir.and(m, a, b, None).unwrap();
            let h = ir.and(m, b, c, None).unwrap();
            ir.add_output(m, "o", 0, a).unwrap();
            vec![g, h]
        },
        |v| v[0],
    );
    let (g, h) = (made[0], made[1]);
    let (mut net, _) = BitNet::open_with(&mut ir, m, &Serial, f).unwrap();
    let removed = net.aig_cleanup();
    ensure(!live(&net, h), "the unread node without a role is removed")?;
    ensure(live(&net, g), "the pinned node stays")?;
    ensure(removed == 1, "one node removed")
}

/// `aig_delete_rec`: the fanin that loses its last reader holds a role and stays; a pinned top is
/// not freed.
fn delete_rec(f: Faults) -> Result<(), String> {
    let (mut ir, m, _, made) = module(
        |ir, m, [a, b, c]| {
            let g = ir.and(m, a, b, None).unwrap();
            let h = ir.and(m, g, c, None).unwrap();
            ir.add_output(m, "o", 0, h).unwrap();
            vec![g, h]
        },
        |v| v[0],
    );
    let (g, h) = (made[0], made[1]);
    let (mut net, _) = BitNet::open_with(&mut ir, m, &Serial, f).unwrap();
    net.aig_delete_rec(id(h), true);
    ensure(!live(&net, h), "the top is freed")?;
    ensure(live(&net, g), "the pinned fanin stays")?;
    net.aig_delete_rec(id(g), true);
    ensure(live(&net, g), "a pinned top is not freed")
}

/// `aig_replace` merges the new node `nr` into `old`: the pin of `nr` is on `old` afterwards.
fn replace_merge(f: Faults) -> Result<(), String> {
    let (mut ir, m, _, made) = module(
        |ir, m, [a, b, c]| {
            let old = ir.and(m, a, b, None).unwrap();
            let nr = ir.and(m, b, c, None).unwrap();
            ir.add_output(m, "o", 0, old).unwrap();
            vec![old, nr]
        },
        |v| v[1],
    );
    let (old, nr) = (made[0], made[1]);
    {
        let (mut net, _) = BitNet::open_with(&mut ir, m, &Serial, f).unwrap();
        net.aig_replace(id(old), LocalLit::new(id(nr), false), false);
        ensure(live(&net, old), "the old node keeps its id")?;
        ensure(net.pinned(id(old)), "the pin is on the node that stays")?;
        ensure(!net.pinned(id(nr)), "the merged node holds no pin")?;
        ensure(!live(&net, nr), "the merged node is gone")?;
        net.commit().unwrap();
    }
    ensure(
        ports(&ir, m) == vec![(Role::Sum(0), old)],
        "the role follows to the node that stays",
    )
}

/// `aig_replace` by a complemented literal: `old` becomes a buffer that goes away, the pin and
/// the role move to the replacement with its polarity.
fn replace_buffer(f: Faults) -> Result<(), String> {
    let (mut ir, m, [_, _, c], made) = module(
        |ir, m, [a, b, _]| {
            let old = ir.and(m, a, b, None).unwrap();
            ir.add_output(m, "o", 0, old).unwrap();
            vec![old]
        },
        |v| v[0],
    );
    let old = made[0];
    {
        let (mut net, _) = BitNet::open_with(&mut ir, m, &Serial, f).unwrap();
        net.aig_replace(id(old), LocalLit::new(id(c), true), false);
        ensure(net.pinned(id(c)), "the pin is on the replacement")?;
        ensure(!net.pinned(id(old)), "the buffer holds no pin")?;
        ensure(!live(&net, old), "the buffer is gone")?;
        net.commit().unwrap();
    }
    ensure(
        ports(&ir, m) == vec![(Role::Sum(0), c.not())],
        "the role follows with the polarity",
    )
}

type Case = fn(Faults) -> Result<(), String>;

/// The cases that rest on the guards of the delete paths.
const GUARDED: [(&str, Case); 4] = [
    ("delete_node cascade", cascade),
    ("unread xor operand", unread_xor_operand),
    ("aig_cleanup", cleanup),
    ("aig_delete_rec", delete_rec),
];

/// The cases that rest on the move of the pin by a replacement.
const MOVES: [(&str, Case); 4] = [
    ("open merges a pinned duplicate", unread_xor),
    ("aig_replace merge", replace_merge),
    ("aig_replace buffer", replace_buffer),
    ("replace", replace_moves),
];

#[test]
fn a_pinned_node_survives_every_delete_path_and_a_replacement_moves_the_pin() {
    for (name, case) in GUARDED.into_iter().chain(MOVES) {
        case(Faults::default()).unwrap_or_else(|e| panic!("{name}: {e}"));
    }
}

#[test]
fn the_fault_ignore_pins_fails_every_guarded_case() {
    let ignore = Faults {
        ignore_pins: true,
        ..Faults::default()
    };
    for (name, case) in GUARDED {
        assert!(
            case(ignore).is_err(),
            "{name}: the case passes with the guards off, so it checks nothing"
        );
    }
}

#[test]
fn the_fault_pins_not_moved_fails_every_move_case() {
    let f = Faults {
        pins_not_moved: true,
        ..Faults::default()
    };
    for (name, case) in MOVES {
        // the debug assertion of `propagate_buffers` (a buffer holds no pin) may fire first: a
        // panic is a failure of the case too
        let failed = std::panic::catch_unwind(|| case(f)).map_or(true, |r| r.is_err());
        assert!(
            failed,
            "{name}: the case passes with the pins left on the old node, so it checks nothing"
        );
    }
}
