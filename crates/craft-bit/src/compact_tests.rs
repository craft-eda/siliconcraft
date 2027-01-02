//! Tests of the compaction of the stored body (`BitIr::compact_module`,
//! `BitBody::commit_compact_with`, `NodeMap`).
#![allow(clippy::unwrap_used, reason = "a failed unwrap is a failed test")]
#![allow(
    clippy::many_single_char_names,
    clippy::cast_possible_truncation,
    reason = "literals read best as a, b, g, x; the test sizes are small"
)]

use std::collections::BTreeMap;

use craft_api::diag::Diagnostic;
use craft_core::id::{DpRegionId, LibCellId};
use craft_db::Role;

use crate::flat::Serial;
use crate::flat_par_tests::Threads;
use crate::verify::verify;
use crate::verify_tests::regions;
use crate::wires::WireMember;
use crate::*;

/// The value of a leaf in trial `seed`: a function of what the leaf is (its owner row and pin),
/// which a compaction does not change.
fn leaf_value(ir: &BitIr, n: u32, seed: u64) -> bool {
    let f = ir.nodes.fanin.get(n);
    let k = ir.nodes.kind.get(n).code();
    let mut h = seed ^ 0x9e37_79b9_7f4a_7c15;
    for w in [u64::from(k), u64::from(f[0]), u64::from(f[1])] {
        h = (h ^ w).wrapping_mul(0x0100_0000_01b3).rotate_left(23);
        h ^= h >> 17;
    }
    h & 1 == 1
}

fn eval(ir: &BitIr, memo: &mut BTreeMap<u32, bool>, lit: u32, seed: u64) -> bool {
    // an explicit stack: the chains of the tests are tens of thousands of gates long
    let mut stack = vec![lit >> 1];
    while let Some(&n) = stack.last() {
        if n == 0 || memo.contains_key(&n) {
            stack.pop();
            continue;
        }
        match ir.nodes.kind.get(n) {
            NodeKind::And | NodeKind::Xor => {
                let [a, b] = *ir.nodes.fanin.get(n);
                let todo: Vec<u32> = [a >> 1, b >> 1]
                    .into_iter()
                    .filter(|&c| c != 0 && !memo.contains_key(&c))
                    .collect();
                if todo.is_empty() {
                    let val = |l: u32| memo.get(&(l >> 1)).copied().unwrap_or(false) ^ (l & 1 == 1);
                    let (x, y) = (val(a), val(b));
                    let v = if *ir.nodes.kind.get(n) == NodeKind::And {
                        x & y
                    } else {
                        x ^ y
                    };
                    memo.insert(n, v);
                    stack.pop();
                } else {
                    stack.extend(todo);
                }
            }
            _ => {
                memo.insert(n, leaf_value(ir, n, seed));
                stack.pop();
            }
        }
    }
    memo.get(&(lit >> 1)).copied().unwrap_or(false) ^ (lit & 1 == 1)
}

/// The values of the drivers of every output port of `m`, in port order, in 16 trials.
fn function(ir: &BitIr, m: BModuleId) -> Vec<Vec<bool>> {
    (0..16)
        .map(|seed| {
            let mut memo = BTreeMap::new();
            ir.ports_of(m)
                .into_iter()
                .filter(|p| *ir.ports.dir.get(p.raw()) == BitPortDir::Out)
                .map(|p| eval(ir, &mut memo, *ir.ports.driver.get(p.raw()), seed))
                .collect()
        })
        .collect()
}

struct Fixture {
    ir: BitIr,
    m: BModuleId,
    o: BModuleId,
    dead: Vec<NodeId>,
    live: Vec<Lit>,
    other_before: Vec<u32>,
}

/// Module `t` with every kind of holder, module `o` between its rows and after them, and dead
/// gates (and a dead register) in the middle of `t`.
fn fixture() -> Fixture {
    let mut ir = BitIr::new();
    let m = ir.add_module("t");
    let o = ir.add_module("o");
    let clk = ir.add_input(m, "clk", 0).unwrap();
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let d1 = ir.and(m, a, b, None).unwrap();
    let d2 = ir.xor(m, d1, a, None).unwrap();
    let oa = ir.add_input(o, "oa", 0).unwrap();
    let ob = ir.add_input(o, "ob", 0).unwrap();
    let og = ir.and(o, oa, ob, None).unwrap();
    ir.add_output(o, "oy", 0, og).unwrap();
    // two dead gates in front of the ones the register reads
    let x1 = ir.xor(m, a, b, None).unwrap();
    let x2 = ir.and(m, x1, a, None).unwrap();
    let g1 = ir.and(m, a, Lit::new(b.node(), true), None).unwrap();
    let (_, ha) = ir
        .cell(m, CellKind::HalfAdder, LibCellId::new(0), &[g1, b], None)
        .unwrap();
    let (_, dead_q) = ir
        .dff(
            m,
            DffSpec {
                clk,
                d: d2,
                en: None,
                async_ctrl: None,
                sync_ctrl: None,
            },
            "dead",
            None,
        )
        .unwrap();
    let g2 = ir.xor(m, ha[0], g1, None).unwrap();
    let ga = ir.xor(m, a, b, None).unwrap();
    let (_, q) = ir
        .dff(
            m,
            DffSpec {
                clk,
                d: g2,
                en: Some(g1),
                async_ctrl: Some((ga, SetReset::Reset)),
                sync_ctrl: Some((g1, SetReset::Reset)),
            },
            "q",
            None,
        )
        .unwrap();
    let (_, fo) = ir
        .fixed_cell(m, LibCellId::new(1), "u_drv", &[(0, g2)], &[2], None)
        .unwrap();
    let io = ir.add_inout(m, "io", 0).unwrap();
    ir.add_wire(
        m,
        "io",
        &[WireMember::Port(io), WireMember::Drive(fo[0].node())],
    )
    .unwrap();
    let g3 = ir.and(m, q, g2, None).unwrap();
    ir.add_output(m, "y0", 0, g3).unwrap();
    ir.add_output(m, "y1", 0, Lit::new(g2.node(), true))
        .unwrap();
    ir.add_tri_output(m, "t", 0, g1, g3, LibCellId::new(2))
        .unwrap();
    ir.set_arith_ports(
        m,
        DpRegionId::new(0),
        vec![(Role::Sum(0), g3), (Role::Cout, Lit::new(g2.node(), true))],
    );
    let callee = ir.add_module("c");
    let ci = ir.add_input(callee, "ci", 0).unwrap();
    ir.add_output(callee, "co", 0, ci).unwrap();
    let (_, io_out) = ir.inst(m, callee, "u_c", &[g3]).unwrap();
    ir.add_output(m, "y3", 0, io_out[0]).unwrap();
    let og2 = ir.and(o, og, oa, None).unwrap();
    ir.add_output(o, "oz", 0, og2).unwrap();
    // the dead rows: the gates d1, d2 and the register that reads d2
    ir.kill_nodes(&[dead_q.node(), d2.node(), d1.node(), x2.node(), x1.node()])
        .unwrap();
    let other_before: Vec<u32> = ir.rows_of(o).nodes.clone();
    Fixture {
        ir,
        m,
        o,
        dead: vec![d1.node(), d2.node(), x1.node(), x2.node()],
        live: vec![g1, g2, g3, q, ga],
        other_before,
    }
}

#[test]
fn compaction_drops_dead_gates_keeps_the_function_and_leaves_other_modules_alone() {
    let mut f = fixture();
    let before = f.ir.clone();
    let fun = function(&f.ir, f.m);
    let fun_o = function(&f.ir, f.o);
    let map = f.ir.compact_module(f.m, &Serial).unwrap();
    assert!(!map.is_identity());
    // the four dead gates are gone
    for d in &f.dead {
        assert_eq!(map.node(*d), None);
    }
    // the dead gates and the dead register go, and nothing else
    assert_eq!(map.dropped(), 5);
    let owned_before = before.rows_of(f.m).nodes.clone();
    let live_before = owned_before
        .iter()
        .filter(|&&r| before.is_alive(NodeId::new(r)))
        .count();
    let live_after =
        f.ir.rows_of(f.m)
            .nodes
            .iter()
            .filter(|&&r| f.ir.is_alive(NodeId::new(r)))
            .count();
    assert_eq!(live_before, live_after);
    // the register that died names no node
    let dead_seq = (0..before.seqs.node.len())
        .find(|&s| !before.is_alive(NodeId::new(*before.seqs.node.get(s))))
        .unwrap();
    assert_eq!(*f.ir.seqs.node.get(dead_seq), NONE);
    assert!(f.ir.seq_live(SeqId::new(dead_seq)).is_none());
    // another module's ids are untouched; the live rows are the same kinds
    assert_eq!(f.ir.rows_of(f.o).nodes, f.other_before);
    for (i, &l) in f.live.iter().enumerate() {
        let n = map.lit(l).unwrap();
        assert_eq!(
            f.ir.node_kind(n.node()),
            before.node_kind(l.node()),
            "live {i}"
        );
    }
    assert_eq!(function(&f.ir, f.m), fun);
    assert_eq!(function(&f.ir, f.o), fun_o);
    let rep = verify(&f.ir, &regions(4));
    assert!(rep.is_ok(), "{rep:?}");
    // the roles follow their nodes
    let roles = f.ir.arith_ports(f.m, DpRegionId::new(0)).to_vec();
    let want: Vec<(Role, Lit)> = before
        .arith_ports(f.m, DpRegionId::new(0))
        .iter()
        .map(|&(r, l)| (r, map.lit(l).unwrap()))
        .collect();
    assert_eq!(roles, want);
}

/// Each holder of an id outside the node table reads the node it read before, on its new id.
#[test]
fn every_holder_of_a_row_id_follows_its_row() {
    let mut f = fixture();
    let before = f.ir.clone();
    let map = f.ir.compact_module(f.m, &Serial).unwrap();
    let new = |l: u32| map.lit(Lit::from_raw(l)).map(Lit::raw);
    // registers: the node follows its row, the controls, data and inputs follow their rows
    for s in 0..before.seqs.node.len() {
        let node = *before.seqs.node.get(s);
        if before.is_alive(NodeId::new(node)) {
            assert_eq!(
                Some(*f.ir.seqs.node.get(s)),
                map.node(NodeId::new(node)).map(NodeId::raw),
                "seq {s} node"
            );
            assert_eq!(Some(*f.ir.seqs.data.get(s)), new(*before.seqs.data.get(s)));
            let c = *before.seqs.ctrl.get(s);
            let after = *f.ir.seqs.ctrl.get(s);
            for (k, v) in c.iter().enumerate() {
                assert_eq!(Some(after[k]), new(*v), "ctrl {s} {k}");
            }
            assert_eq!(Some(*f.ir.seqs.sync.get(s)), new(*before.seqs.sync.get(s)));
            assert_eq!(
                Some(*f.ir.seqs.async_.get(s)),
                new(*before.seqs.async_.get(s)),
                "async {s}"
            );
        } else {
            // a dead register names no node and reads the constant where its driver is gone
            assert_eq!(*f.ir.seqs.node.get(s), NONE);
            assert_eq!(*f.ir.seqs.data.get(s), 0);
        }
    }
    for p in 0..before.ports.driver.len() {
        if *before.ports.module.get(p) == f.m.raw() && *before.ports.driver.get(p) != NONE {
            assert_eq!(
                Some(*f.ir.ports.driver.get(p)),
                new(*before.ports.driver.get(p)),
                "port {p}"
            );
        }
    }
    for i in 0..before.cells.pin_lit.len() {
        assert_eq!(
            Some(*f.ir.cells.pin_lit.get(i)),
            new(*before.cells.pin_lit.get(i)),
            "cell pin {i}"
        );
    }
    for i in 0..before.insts.pin_lit.len() {
        assert_eq!(
            Some(*f.ir.insts.pin_lit.get(i)),
            new(*before.insts.pin_lit.get(i)),
            "instance pin {i}"
        );
    }
    assert_eq!(
        Some(*f.ir.tris.en.get(0)),
        new(*before.tris.en.get(0)),
        "tri en"
    );
    assert_eq!(
        Some(*f.ir.tris.data.get(0)),
        new(*before.tris.data.get(0)),
        "tri data"
    );
    // the node that drives a wire follows its row
    let drive = |ir: &BitIr| {
        (0..ir.wires.kind.len())
            .filter(|&i| *ir.wires.kind.get(i) == 3)
            .map(|i| *ir.wires.a.get(i))
            .collect::<Vec<u32>>()
    };
    let want: Vec<u32> = drive(&before)
        .into_iter()
        .map(|n| map.node(NodeId::new(n)).unwrap().raw())
        .collect();
    assert_eq!(drive(&f.ir), want);
    assert!(
        map.lit(f.live[0]) != Some(f.live[0]) && map.lit(f.live[4]) != Some(f.live[4]),
        "the fixture moves the gates the register reads"
    );
    assert_eq!(
        f.ir.rows_of(f.m).nodes.len(),
        before.rows_of(f.m).nodes.len()
    );
}

#[test]
fn the_dead_rows_at_the_end_of_the_table_leave_it() {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let g = ir.and(m, a, b, None).unwrap();
    let x = ir.xor(m, g, a, None).unwrap();
    let h = ir.and(m, x, b, None).unwrap();
    ir.add_output(m, "y", 0, g).unwrap();
    ir.kill_nodes(&[h.node(), x.node()]).unwrap();
    assert_eq!(ir.node_count(), 6);
    let map = ir.compact_module(m, &Serial).unwrap();
    assert_eq!(map.dropped(), 2);
    assert_eq!(ir.node_count(), 4, "the table ends at the last live row");
    assert_eq!(ir.rows_of(m).nodes, vec![1, 2, 3]);
    assert!(verify(&ir, &regions(1)).is_ok());
}

#[test]
fn a_module_with_nothing_dead_is_the_same_value_and_the_identity() {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let g = ir.and(m, a, b, None).unwrap();
    ir.add_output(m, "y", 0, g).unwrap();
    let before = ir.clone();
    let map = ir.compact_module(m, &Serial).unwrap();
    assert!(map.is_identity() && map.dropped() == 0 && map.moved() == 0);
    assert!(ir.content_eq(&before));
    assert_eq!(map.lit(g), Some(g));
    // a module compacted twice: the second changes nothing
    let mut f = fixture();
    f.ir.compact_module(f.m, &Serial).unwrap();
    let once = f.ir.clone();
    let again = f.ir.compact_module(f.m, &Serial).unwrap();
    assert!(again.moved() == 0 && again.dropped() == 0);
    assert!(f.ir.content_eq(&once));
    // a module of one run of ids: the second is the identity
    let (mut ir, m) = flat_module();
    ir.compact_module(m, &Serial).unwrap();
    assert!(ir.compact_module(m, &Serial).unwrap().is_identity());
}

/// The session: gates made, deleted and a renumbering that reverses three gates. The new rows
/// follow the local ids of the session.
#[test]
fn the_rows_are_numbered_in_session_order_at_commit() {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let g = ir.and(m, a, b, None).unwrap();
    let x = ir.xor(m, g, a, None).unwrap();
    let h = ir.and(m, x, b, None).unwrap();
    ir.add_output(m, "y", 0, h).unwrap();
    let fun = function(&ir, m);
    let (mut body, _) = BitBody::open(&mut ir, m, &Serial).unwrap();
    // locals: 1 a, 2 b, 3 g, 4 x, 5 h. A gate made, then the renumbering puts h before g.
    let k = body.push_gate(false, [2, 4], 0, 0);
    body.set_state(k, State::Dead);
    body.permute(&[0, 1, 2, 5, 4, 3, u32::MAX], 6);
    let (_, done, map) = body.commit_compact_with(&Serial).unwrap();
    assert_eq!((done.killed, done.made), (0, 0));
    // rows: h, x, g in the order of the new local ids 3, 4, 5
    let row = |n: NodeId| map.node(n).unwrap().raw();
    assert_eq!(
        (row(h.node()), row(x.node()), row(g.node())),
        (3, 4, 5),
        "h, x, g"
    );
    assert!(verify(&ir, &regions(1)).is_ok());
    assert_eq!(function(&ir, m), fun);
    // operands are sorted again after the renumbering
    for n in 3..6 {
        let f = *ir.nodes.fanin.get(n);
        assert!(f[0] <= f[1], "row {n}: {f:?}");
    }
}

/// A gate dead and a gate made: the dead row goes and the row made takes its place.
#[test]
fn a_commit_that_kills_and_makes_gates_numbers_the_survivors_in_order() {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let g = ir.and(m, a, b, None).unwrap();
    let x = ir.xor(m, g, a, None).unwrap();
    ir.add_output(m, "y", 0, x).unwrap();
    ir.set_module_scopes(m, 6).unwrap();
    let fun = function(&ir, m);
    let (mut body, _) = BitBody::open(&mut ir, m, &Serial).unwrap();
    // g (local 3) is replaced by a gate made that is the same function
    let n = body.push_gate(false, [2, 4], 0, 5);
    body.set_fanins(4, [2, n << 1]);
    body.set_state(3, State::Dead);
    let (_, done, map) = body.commit_compact_with(&Serial).unwrap();
    assert_eq!((done.killed, done.made), (1, 1));
    assert_eq!(map.node(g.node()), None);
    // x moves up, the row made follows it (a, b, x, new)
    assert_eq!(map.node(x.node()).map(NodeId::raw), Some(3));
    assert_eq!(ir.node_count(), 5);
    assert_eq!(*ir.nodes.origin.get(4), 5, "the origin moves with the row");
    let rep = verify(&ir, &regions(1));
    assert!(rep.is_ok(), "{rep:?}");
    assert_eq!(function(&ir, m), fun);
}

/// The outputs of a cell stay consecutive and in pin order when a renumbering splits them.
#[test]
fn the_outputs_of_a_cell_stay_together_after_a_renumbering() {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let (_, o) = ir
        .cell(m, CellKind::HalfAdder, LibCellId::new(0), &[a, b], None)
        .unwrap();
    let g = ir.and(m, o[0], o[1], None).unwrap();
    ir.add_output(m, "y", 0, g).unwrap();
    let fun = function(&ir, m);
    let (mut body, _) = BitBody::open(&mut ir, m, &Serial).unwrap();
    // locals: 1 a, 2 b, 3 sum, 4 carry, 5 g. The renumbering puts the carry first and the gate
    // between the two outputs.
    body.permute(&[0, 1, 2, 5, 3, 4], 6);
    let (_, _, map) = body.commit_compact_with(&Serial).unwrap();
    let (s, c) = (
        map.node(o[0].node()).unwrap().raw(),
        map.node(o[1].node()).unwrap().raw(),
    );
    assert_eq!(
        (s, c),
        (o[0].node().raw(), o[1].node().raw()),
        "leaves stay"
    );
    assert_eq!(c, s + 1, "consecutive");
    let rep = verify(&ir, &regions(1));
    assert!(rep.is_ok(), "{rep:?}");
    assert_eq!(function(&ir, m), fun);
}

/// A body with many rows (more than a block), a quarter of them dead: the same value and map at
/// every thread count.
#[test]
fn the_result_is_the_same_at_any_thread_count() {
    let build = || {
        let mut ir = BitIr::new();
        let m = ir.add_module("m");
        let mut lits: Vec<Lit> = (0..8).map(|i| ir.add_input(m, "i", i).unwrap()).collect();
        let mut s = 0x1234_5678_9abc_def0u64;
        let mut next = || {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            s
        };
        for i in 0..50_000usize {
            let (x, y) = (next() as usize % lits.len(), next() as usize % lits.len());
            if lits[x].node() == lits[y].node() {
                continue;
            }
            let c = Lit::new(lits[y].node(), next() & 1 == 1);
            let g = if next() & 1 == 1 {
                ir.and(m, lits[x], c, None).unwrap()
            } else {
                ir.xor(m, lits[x], lits[y], None).unwrap()
            };
            if i % 4 != 0 {
                lits.push(g);
            }
        }
        for (i, l) in lits.iter().rev().take(64).enumerate() {
            ir.add_output(m, "o", i as u32, *l).unwrap();
        }
        // kill the unread gates (the dropped ones and what only they read)
        let unread = ir.unread_nodes().unwrap();
        ir.kill_nodes(&unread).unwrap();
        (ir, m)
    };
    let (base, m) = build();
    let mut one = base.clone();
    let map1 = one.compact_module(m, &Serial).unwrap();
    assert!(map1.dropped() > 10_000, "{}", map1.dropped());
    let fun = function(&base, m);
    assert_eq!(function(&one, m), fun);
    assert!(verify(&one, &regions(1)).is_ok());
    for t in [1, 8, 16] {
        let mut ir = base.clone();
        let map = ir.compact_module(m, &Threads(t)).unwrap();
        assert!(map == map1, "{t} threads: the map");
        assert!(ir.content_eq(&one), "{t} threads: the value");
    }
}

/// The session path at 1, 8 and 16 threads, with a renumbering that reverses the gates.
#[test]
fn the_commit_with_a_renumbering_is_the_same_at_any_thread_count() {
    let build = || {
        let mut ir = BitIr::new();
        let m = ir.add_module("m");
        let a = ir.add_input(m, "a", 0).unwrap();
        let b = ir.add_input(m, "b", 0).unwrap();
        let mut prev = ir.and(m, a, b, None).unwrap();
        for i in 0..40_000u32 {
            let side = if i % 2 == 0 { a } else { b };
            prev = if i % 3 == 0 {
                ir.xor(m, prev, side, None).unwrap()
            } else {
                ir.and(m, prev, Lit::new(side.node(), i % 5 == 0), None)
                    .unwrap()
            };
        }
        ir.add_output(m, "y", 0, prev).unwrap();
        (ir, m)
    };
    let session = |t: usize| {
        let (mut ir, m) = build();
        let (mut body, _) = BitBody::open(&mut ir, m, &Serial).unwrap();
        let n = body.id_bound();
        // the gates in reverse order, the two inputs in place
        let mut new_of = vec![0u32; n as usize];
        new_of[1] = 1;
        new_of[2] = 2;
        for l in 3..n {
            new_of[l as usize] = 3 + (n - 1 - l);
        }
        body.permute(&new_of, n);
        let map = if t == 0 {
            body.commit_compact_with(&Serial).unwrap().2
        } else {
            body.commit_compact_with(&Threads(t)).unwrap().2
        };
        (ir, m, map)
    };
    let (base_ir, m, base_map) = session(0);
    assert_eq!(
        base_map.moved(),
        40_000,
        "every gate but the middle one got another row"
    );
    for t in [1, 8, 16] {
        let (ir, _, map) = session(t);
        assert!(map == base_map, "{t} threads: the map");
        assert!(ir.content_eq(&base_ir), "{t} threads: the value");
    }
    let (orig, om) = build();
    assert_eq!(function(&base_ir, m), function(&orig, om));
    assert!(verify(&base_ir, &regions(1)).is_ok());
}

/// A live row that reads a dead gate is an invalid IR: the compaction says so and writes
/// nothing.
#[test]
fn a_live_holder_of_a_dead_gate_is_refused_and_nothing_is_written() {
    let mut f = fixture();
    // g1 (the first gate after the dead ones) dies while the cell and a register still read it
    let g1 = f.live[0].node();
    f.ir.nodes.alive.set(g1.raw(), false);
    let before = f.ir.clone();
    let e = f.ir.compact_module(f.m, &Serial).unwrap_err();
    assert_eq!(e.code().as_str(), "BIT0101");
    assert!(e.message.contains("dead"), "{}", e.message);
    assert!(f.ir.content_eq(&before), "nothing was written");
}

/// Two gates change places: the gate that reads both has its operands in the other order and
/// the stored row is sorted again (rows keep their operands in ascending order).
#[test]
fn a_gate_whose_operands_change_places_has_its_row_sorted_again() {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let g1 = ir.and(m, a, b, None).unwrap();
    let g2 = ir.and(m, a, Lit::new(b.node(), true), None).unwrap();
    let h = ir.xor(m, g1, g2, None).unwrap();
    ir.add_output(m, "y", 0, h).unwrap();
    let fun = function(&ir, m);
    let (mut body, _) = BitBody::open(&mut ir, m, &Serial).unwrap();
    // locals: 3 g1, 4 g2, 5 h; the renumbering swaps g1 and g2
    body.permute(&[0, 1, 2, 4, 3, 5], 6);
    let (_, _, map) = body.commit_compact_with(&Serial).unwrap();
    assert_eq!(map.node(g1.node()).map(NodeId::raw), Some(4));
    assert_eq!(map.node(g2.node()).map(NodeId::raw), Some(3));
    assert_eq!(ir.nodes.fanin.get(5), &[6, 8], "h reads g2 then g1");
    let rep = verify(&ir, &regions(1));
    assert!(rep.is_ok(), "{rep:?}");
    assert_eq!(function(&ir, m), fun);
}

/// The same for a slot: a live register whose data is a dead gate.
#[test]
fn a_live_slot_that_reads_a_dead_gate_is_refused() {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let clk = ir.add_input(m, "clk", 0).unwrap();
    let a = ir.add_input(m, "a", 0).unwrap();
    let g = ir.and(m, a, clk, None).unwrap();
    let h = ir.and(m, a, Lit::new(clk.node(), true), None).unwrap();
    let spec = DffSpec {
        clk,
        d: g,
        en: None,
        async_ctrl: None,
        sync_ctrl: None,
    };
    let (_, q) = ir.dff(m, spec, "q", None).unwrap();
    ir.add_output(m, "y", 0, q).unwrap();
    ir.add_output(m, "z", 0, h).unwrap();
    ir.nodes.alive.set(g.node().raw(), false);
    let before = ir.clone();
    let e = ir.compact_module(m, &Serial).unwrap_err();
    assert_eq!(e.code().as_str(), "BIT0101");
    assert!(e.message.contains("reads a row that is dead"), "{e:?}");
    assert!(ir.content_eq(&before), "nothing was written");
}

/// One module of one run of ids with dead gates and a dead register in the middle, then live
/// rows after them; `a`, `b`, a register, gates.
fn flat_module() -> (BitIr, BModuleId) {
    let mut ir = BitIr::new();
    let m = ir.add_module("flat");
    let clk = ir.add_input(m, "clk", 0).unwrap();
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let d1 = ir.and(m, a, b, None).unwrap();
    let spec = DffSpec {
        clk,
        d: d1,
        en: None,
        async_ctrl: None,
        sync_ctrl: None,
    };
    let (_, dead_q) = ir.dff(m, spec, "dead", None).unwrap();
    let g1 = ir.xor(m, a, b, None).unwrap();
    let spec = DffSpec {
        clk,
        d: g1,
        en: None,
        async_ctrl: None,
        sync_ctrl: None,
    };
    let (_, q) = ir.dff(m, spec, "q", None).unwrap();
    let d2 = ir.and(m, dead_q, a, None).unwrap();
    let g2 = ir.and(m, q, g1, None).unwrap();
    ir.add_output(m, "y", 0, g2).unwrap();
    ir.kill_nodes(&[d2.node(), dead_q.node(), d1.node()])
        .unwrap();
    (ir, m)
}

/// A module of one run of ids: every dead row leaves the table and the live rows are the first
/// ids of the module, in order.
#[test]
fn a_flat_module_loses_every_dead_row_and_numbers_the_live_ones_in_order() {
    let (mut ir, m) = flat_module();
    let before = ir.clone();
    let fun = function(&ir, m);
    let rows = ir.node_count();
    let live = (0..rows)
        .filter(|&n| before.is_alive(NodeId::new(n)))
        .count() as u32;
    let map = ir.compact_module(m, &Serial).unwrap();
    assert_eq!(map.dropped(), rows - live);
    assert_eq!(ir.node_count(), live, "the table holds the live rows only");
    assert!((0..live).all(|n| ir.is_alive(NodeId::new(n))));
    assert_eq!(ir.rows_of(m).nodes, (1..live).collect::<Vec<u32>>());
    // the order of the live rows is kept
    let mut new_ids = Vec::new();
    for n in 0..rows {
        if let Some(x) = map.node(NodeId::new(n))
            && before.is_alive(NodeId::new(n))
        {
            new_ids.push(x.raw());
        }
    }
    assert_eq!(new_ids, (0..live).collect::<Vec<u32>>());
    let rep = verify(&ir, &regions(1));
    assert!(rep.is_ok(), "{rep:?}");
    assert_eq!(function(&ir, m), fun);
    // the table is shorter than before at every thread count, the same value at each
    for t in [1, 8, 16] {
        let mut other = before.clone();
        let mp = other.compact_module(m, &Threads(t)).unwrap();
        assert!(mp == map && other.content_eq(&ir), "{t} threads");
    }
}

/// A role of an input on a row that went is `BIT0101` and nothing is written; a role of an
/// output goes with its row and is counted.
#[test]
fn a_role_on_a_dropped_row_is_refused_or_pruned_by_its_kind() {
    let build = |role: Role| {
        let mut ir = BitIr::new();
        let m = ir.add_module("m");
        let a = ir.add_input(m, "a", 0).unwrap();
        let b = ir.add_input(m, "b", 0).unwrap();
        let g = ir.and(m, a, b, None).unwrap();
        let h = ir.xor(m, a, b, None).unwrap();
        ir.add_output(m, "y", 0, h).unwrap();
        ir.set_arith_ports(m, DpRegionId::new(0), vec![(role, g), (Role::Sum(1), h)]);
        ir.kill_nodes(&[g.node()]).unwrap();
        (ir, m)
    };
    // an operand role cannot go
    let (mut ir, m) = build(Role::A(0));
    let before = ir.clone();
    let e = ir.compact_module(m, &Serial).unwrap_err();
    assert_eq!(e.code().as_str(), "BIT0126");
    assert!(e.message.contains("role A(0) of region 0"), "{}", e.message);
    assert!(ir.content_eq(&before), "nothing was written");
    // an output role goes with the row, and the other roles follow their rows
    let (mut ir, m) = build(Role::Sum(0));
    let map = ir.compact_module(m, &Serial).unwrap();
    assert_eq!(map.roles_pruned(), [(DpRegionId::new(0), Role::Sum(0))]);
    let roles = ir.arith_ports(m, DpRegionId::new(0)).to_vec();
    assert_eq!(roles.len(), 1);
    assert_eq!(roles[0].0, Role::Sum(1));
    assert!(ir.is_alive(roles[0].1.node()));
    assert_eq!(ir.node_kind(roles[0].1.node()), NodeKind::Xor);
}

/// The error of a compaction after a session leaves the value as it was, the session
/// included.
#[test]
fn a_commit_that_cannot_compact_writes_nothing() {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let g = ir.and(m, a, b, None).unwrap();
    let h = ir.xor(m, a, b, None).unwrap();
    ir.add_output(m, "y", 0, h).unwrap();
    ir.set_arith_ports(
        m,
        DpRegionId::new(0),
        vec![(Role::A(0), g), (Role::Sum(0), h)],
    );
    ir.kill_nodes(&[g.node()]).unwrap();
    let before = ir.clone();
    let (mut body, _) = BitBody::open(&mut ir, m, &Serial).unwrap();
    // an edit that the commit would write
    let n = body.push_gate(false, [2, 4], 0, 0);
    assert!(n > 0);
    let e = body.commit_compact_with(&Serial).err().unwrap();
    assert_eq!(e.code().as_str(), "BIT0126");
    assert!(e.message.contains("cannot go"), "{}", e.message);
    assert!(ir.content_eq(&before), "the session was not written either");
    assert_eq!(ir.node_count(), before.node_count());
}

/// The hook runs once on the clone between the write of the session and the compaction: the
/// roles that it takes out are not refused, what it returns comes back, and an error of the
/// hook leaves the value as it was.
#[test]
fn the_hook_of_a_commit_with_compaction_runs_between_the_write_and_the_compaction() {
    let build = || {
        let mut ir = BitIr::new();
        let m = ir.add_module("m");
        let a = ir.add_input(m, "a", 0).unwrap();
        let b = ir.add_input(m, "b", 0).unwrap();
        let g = ir.and(m, a, b, None).unwrap();
        let h = ir.xor(m, a, b, None).unwrap();
        ir.add_output(m, "y", 0, h).unwrap();
        ir.set_arith_ports(
            m,
            DpRegionId::new(0),
            vec![(Role::A(0), g), (Role::Sum(0), h)],
        );
        ir.kill_nodes(&[g.node()]).unwrap();
        (ir, m)
    };
    // the hook takes the operand role out: the compaction passes and the value returns
    let (mut ir, m) = build();
    let (body, _) = BitBody::open(&mut ir, m, &Serial).unwrap();
    let mut seen = Vec::new();
    let (_, _, (map, got)) = body
        .commit_compact_hooked(&Serial, |work, module| {
            seen.push(module);
            let kept: Vec<_> = work
                .arith_ports(module, DpRegionId::new(0))
                .iter()
                .copied()
                .filter(|(r, _)| *r != Role::A(0))
                .collect();
            work.set_arith_ports(module, DpRegionId::new(0), kept);
            Ok(7u32)
        })
        .unwrap();
    assert_eq!((got, seen), (7, vec![m]));
    assert!(map.dropped() > 0 && map.roles_pruned().is_empty());
    let roles: Vec<Role> = ir
        .arith_ports(m, DpRegionId::new(0))
        .iter()
        .map(|p| p.0)
        .collect();
    assert_eq!(roles, [Role::Sum(0)]);
    // a hook that fails: nothing is written
    let (mut ir, m) = build();
    let before = ir.clone();
    let (body, _) = BitBody::open(&mut ir, m, &Serial).unwrap();
    let e = body
        .commit_compact_hooked(&Serial, |_, _| -> Result<(), Diagnostic> {
            Err(Diagnostic::new(
                crate::codes::BIT0101,
                "hook failed".to_owned(),
            ))
        })
        .err()
        .unwrap();
    assert!(e.message.contains("hook failed"), "{}", e.message);
    assert!(ir.content_eq(&before));
    // a hook that leaves the operand role: the compaction refuses it
    let (mut ir, m) = build();
    let (body, _) = BitBody::open(&mut ir, m, &Serial).unwrap();
    let e = body
        .commit_compact_hooked(&Serial, |_, _| Ok(()))
        .err()
        .unwrap();
    assert_eq!(e.code().as_str(), "BIT0126");
}

/// A role on a row that is dead at open holds nothing: the session opens with no pin on it, and
/// the commit with a compaction takes the role out through the hook (a role on a live row is
/// still a pin).
#[test]
fn a_role_on_a_dead_row_opens_without_a_pin_and_goes_at_the_commit() {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let g = ir.and(m, a, b, None).unwrap();
    let h = ir.xor(m, a, b, None).unwrap();
    ir.add_output(m, "y", 0, h).unwrap();
    let r = DpRegionId::new(0);
    ir.set_arith_ports(m, r, vec![(Role::Sum(0), g), (Role::Sum(1), h)]);
    ir.kill_nodes(&[g.node()]).unwrap();
    let (body, _) = BitBody::open(&mut ir, m, &Serial).unwrap();
    let holders = body.role_holders();
    assert_eq!(
        holders.len(),
        1,
        "only the live row holds a role: {holders:?}"
    );
    assert_eq!(holders[0].1, 1);
    let (_, _, (map, ())) = body
        .commit_compact_hooked(&Serial, |work, module| {
            let kept: Vec<_> = work
                .arith_ports(module, r)
                .iter()
                .copied()
                .filter(|(_, l)| work.is_alive(l.node()))
                .collect();
            work.set_arith_ports(module, r, kept);
            Ok(())
        })
        .unwrap();
    assert!(map.dropped() > 0);
    let roles: Vec<Role> = ir.arith_ports(m, r).iter().map(|p| p.0).collect();
    assert_eq!(roles, [Role::Sum(1)]);
    // without the hook the dead output role is taken out by the compaction itself and listed
    let mut ir2 = BitIr::new();
    let m2 = ir2.add_module("m");
    let a = ir2.add_input(m2, "a", 0).unwrap();
    let b = ir2.add_input(m2, "b", 0).unwrap();
    let g = ir2.and(m2, a, b, None).unwrap();
    let h = ir2.xor(m2, a, b, None).unwrap();
    ir2.add_output(m2, "y", 0, h).unwrap();
    ir2.set_arith_ports(m2, r, vec![(Role::Sum(0), g), (Role::Sum(1), h)]);
    ir2.kill_nodes(&[g.node()]).unwrap();
    let (body, _) = BitBody::open(&mut ir2, m2, &Serial).unwrap();
    let (_, _, map) = body.commit_compact_with(&Serial).unwrap();
    assert_eq!(map.roles_pruned(), [(r, Role::Sum(0))]);
}

/// A mark taken before a compaction names rows that may not exist any more: `BIT0125`.
#[test]
fn a_mark_from_before_a_compaction_is_refused() {
    let (mut ir, m) = flat_module();
    let mark = ir.mark();
    ir.compact_module(m, &Serial).unwrap();
    let e = ir.resolve_placeholders_since(mark, &[]).unwrap_err();
    assert_eq!(e.code().as_str(), "BIT0125");
    assert!(e.message.contains("1 compaction(s)"), "{}", e.message);
    // a mark taken after it is fine
    let mark = ir.mark();
    assert_eq!(ir.resolve_placeholders_since(mark, &[]).unwrap(), 0);
}

/// A module that ends the table: a live gate that a dead register reads (as data and enable) is
/// the last row of the module after the register is gone.
fn dead_register_module() -> (BitIr, BModuleId, BPortId, NodeId, SeqId) {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let clk = ir.add_input(m, "clk", 0).unwrap();
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let keep = ir.and(m, a, b, None).unwrap();
    let last = ir.xor(m, a, b, None).unwrap();
    let spec = DffSpec {
        clk,
        d: last,
        en: Some(last),
        async_ctrl: Some((last, SetReset::Set)),
        sync_ctrl: Some((Lit::new(last.node(), true), SetReset::Reset)),
    };
    let (seq, q) = ir.dff(m, spec, "q", None).unwrap();
    ir.add_output(m, "y", 0, keep).unwrap();
    ir.add_output(m, "z", 0, last).unwrap();
    let z = ir.last_port().unwrap();
    ir.kill_nodes(&[q.node()]).unwrap();
    (ir, m, z, last.node(), seq)
}

/// A dead register names no node after a compaction and holds no id: two compactions in a row
/// (the second drops the row its slots read) and a checkpoint write and load keep a value that
/// verifies.
#[test]
fn a_dead_register_holds_no_id_after_two_compactions_and_a_checkpoint_round_trip() {
    let (mut ir, m, z, last, seq) = dead_register_module();
    let map = ir.compact_module(m, &Serial).unwrap();
    assert_eq!(map.dropped(), 1);
    assert_eq!(*ir.seqs.node.get(seq.raw()), NONE);
    // the slots hold the canonical values and the flags are clear
    assert_eq!(*ir.seqs.ctrl.get(seq.raw()), [0, NONE]);
    assert_eq!(*ir.seqs.data.get(seq.raw()), 0);
    assert_eq!(*ir.seqs.async_.get(seq.raw()), NONE);
    assert_eq!(*ir.seqs.sync.get(seq.raw()), NONE);
    assert_eq!(*ir.seqs.flags.get(seq.raw()), 0);
    let rep = verify(&ir, &regions(1));
    assert!(rep.is_ok(), "{rep:?}");
    // a value with a register that names no node survives the checkpoint
    let loaded = crate::ext_tests::through_checkpoint(&ir, 1).unwrap();
    assert!(loaded.content_eq(&ir));
    assert!(verify(&loaded, &regions(1)).is_ok());
    // the second compaction drops the last row of the table
    let last = map.node(last).unwrap();
    ir.set_port_driver(m, z, Lit::FALSE).unwrap();
    ir.kill_nodes(&[last]).unwrap();
    let rows = ir.node_count();
    let again = ir.compact_module(m, &Serial).unwrap();
    assert_eq!(again.dropped(), 1);
    assert!(ir.node_count() < rows, "the table is shorter");
    let rep = verify(&ir, &regions(1));
    assert!(rep.is_ok(), "{rep:?}");
    let loaded = crate::ext_tests::through_checkpoint(&ir, 1).unwrap();
    assert!(loaded.content_eq(&ir));
    assert!(verify(&loaded, &regions(1)).is_ok());
    assert!(loaded.seq_live(seq).is_none());
    assert!(!loaded.is_alive(NodeId::new(*loaded.seqs.node.get(seq.raw()))));
}

/// The fixture after a compaction: a register with no node among live ones, written and loaded.
#[test]
fn a_compacted_value_with_a_dead_register_survives_write_load_and_verify() {
    let mut f = fixture();
    f.ir.compact_module(f.m, &Serial).unwrap();
    assert!((0..f.ir.seqs.node.len()).any(|s| *f.ir.seqs.node.get(s) == NONE));
    let rep = verify(&f.ir, &regions(4));
    assert!(rep.is_ok(), "{rep:?}");
    let loaded = crate::ext_tests::through_checkpoint(&f.ir, 4).unwrap();
    assert!(loaded.content_eq(&f.ir));
    let rep = verify(&loaded, &regions(4));
    assert!(rep.is_ok(), "{rep:?}");
}

/// Dead rows stay when other rows follow the module in the table, and `dead_left` counts them;
/// a flat module leaves none.
#[test]
fn the_map_counts_the_dead_rows_that_stay() {
    let mut f = fixture();
    let map = f.ir.compact_module(f.m, &Serial).unwrap();
    assert!(
        map.dead_left() > 0,
        "module `o` follows the module in the table"
    );
    assert!(!map.left_as_is());
    let (mut ir, m) = flat_module();
    assert_eq!(ir.compact_module(m, &Serial).unwrap().dead_left(), 0);
}

/// A block of outputs that fits no run of ids leaves the module as it is (the rows of the
/// block are made to be one group by hand, as a value that the verifier refuses would be).
#[test]
fn a_block_that_fits_no_run_leaves_the_module_as_it_is() {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let o = ir.add_module("o");
    let a = ir.add_input(m, "a", 0).unwrap();
    let ox = ir.add_input(o, "ox", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let oy = ir.add_input(o, "oy", 0).unwrap();
    let (c0, outs0) = ir
        .cell(m, CellKind::HalfAdder, LibCellId::new(0), &[a, b], None)
        .unwrap();
    let oz = ir.add_input(o, "oz", 0).unwrap();
    let (_, outs1) = ir
        .cell(m, CellKind::HalfAdder, LibCellId::new(0), &[a, b], None)
        .unwrap();
    let w = ir_and(&mut ir, o, ox, oy, oz);
    ir.add_output(o, "q", 0, w).unwrap();
    // the two outputs of the second cell become pins 2 and 3 of the first: a group of four
    for (k, n) in outs1.iter().enumerate() {
        ir.nodes.fanin.set(n.node().raw(), [c0.raw(), 2 + k as u32]);
    }
    assert_eq!(outs0.len(), 2);
    let dead = ir.and(m, a, b, None).unwrap();
    ir.kill_nodes(&[dead.node()]).unwrap();
    let before = ir.clone();
    let map = ir.compact_module(m, &Serial).unwrap();
    assert!(map.left_as_is() && map.is_identity());
    assert_eq!(map.dead_left(), 0);
    assert!(ir.content_eq(&before), "nothing was written");
}

fn ir_and(ir: &mut BitIr, m: BModuleId, a: Lit, b: Lit, c: Lit) -> Lit {
    let x = ir.and(m, a, b, None).unwrap();
    ir.and(m, x, c, None).unwrap()
}

/// The roles that go are listed by region and role, in region order.
#[test]
fn the_roles_that_go_are_listed_by_region() {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let s0 = ir.and(m, a, b, None).unwrap();
    let s1 = ir.xor(m, a, b, None).unwrap();
    let co = ir.and(m, s0, a, None).unwrap();
    let keep = ir.xor(m, s0, b, None).unwrap();
    ir.add_output(m, "y", 0, keep).unwrap();
    ir.set_arith_ports(
        m,
        DpRegionId::new(1),
        vec![(Role::A(0), a), (Role::Cout, co), (Role::Sum(0), keep)],
    );
    ir.set_arith_ports(
        m,
        DpRegionId::new(0),
        vec![(Role::B(0), b), (Role::Sum(1), s1), (Role::Sum(0), keep)],
    );
    ir.kill_nodes(&[co.node(), s1.node()]).unwrap();
    let map = ir.compact_module(m, &Serial).unwrap();
    assert_eq!(
        map.roles_pruned(),
        [
            (DpRegionId::new(0), Role::Sum(1)),
            (DpRegionId::new(1), Role::Cout)
        ]
    );
}

/// A wire driven by a row that goes is `BIT0127`, and nothing is written.
#[test]
fn a_wire_driven_by_a_dropped_row_is_refused() {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let a = ir.add_input(m, "a", 0).unwrap();
    let io = ir.add_inout(m, "io", 0).unwrap();
    let (_, fo) = ir
        .fixed_cell(m, LibCellId::new(1), "u_drv", &[(0, a)], &[2], None)
        .unwrap();
    ir.add_wire(
        m,
        "io",
        &[WireMember::Port(io), WireMember::Drive(fo[0].node())],
    )
    .unwrap();
    let g = ir.and(m, a, a, None).unwrap();
    ir.add_output(m, "y", 0, g).unwrap();
    // the builder refuses to kill the driver, so the row is made dead by hand
    ir.nodes.alive.set(fo[0].node().raw(), false);
    let before = ir.clone();
    let e = ir.compact_module(m, &Serial).unwrap_err();
    assert_eq!(e.code().as_str(), "BIT0127");
    assert!(
        e.message.contains("driven by the dead row"),
        "{}",
        e.message
    );
    assert!(ir.content_eq(&before), "nothing was written");
}
