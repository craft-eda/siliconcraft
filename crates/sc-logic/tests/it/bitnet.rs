//! The Bit IR as a network: a module session gives the algorithms the same network as an
//! `IncAig` made from the same AIG (the same ids, readers, levels and outputs), merges the
//! duplicates of the rows at open through `replace`, and writes its edits back.

#![allow(clippy::unwrap_used, reason = "a failed unwrap is a failed test")]

use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use sc_bit::aiger::{aig_to_module, module_to_aig};
use sc_bit::flat::{Par, Serial, split_parts};
use sc_bit::{BModuleId, BitIr, Lit};
use sc_logic::inc::IncAig;
use sc_logic::prelude::*;
use sc_logic::rwr::{from_inc, to_inc};
use sc_logic::{BitNet, LocalLit, Obj, from_aig, isomorphic, parity};

use super::network::{observe, scenario};

/// A map on `n` threads that take the next index from a counter.
struct Threads(usize);

impl Par for Threads {
    #[allow(
        clippy::disallowed_methods,
        reason = "the test map takes work from a counter on purpose, so the schedule changes from run to run, and puts the results back by index"
    )]
    fn map<R: Send, F: Fn(usize) -> R + Sync>(&self, n: usize, f: F) -> Vec<R> {
        let next = AtomicUsize::new(0);
        let out: Mutex<Vec<(usize, R)>> = Mutex::new(Vec::new());
        std::thread::scope(|s| {
            for _ in 0..self.0 {
                s.spawn(|| {
                    loop {
                        let i = next.fetch_add(1, Ordering::Relaxed);
                        if i >= n {
                            break;
                        }
                        let r = f(i);
                        out.lock().unwrap().push((i, r));
                    }
                });
            }
        });
        let mut v = out.into_inner().unwrap();
        v.sort_by_key(|x| x.0);
        v.into_iter().map(|x| x.1).collect()
    }

    #[allow(
        clippy::disallowed_methods,
        reason = "the test map takes parts from a shared iterator on purpose, so the schedule changes from run to run, and puts the results back by part"
    )]
    fn parts_mut<T: Send, R: Send, F: Fn(usize, &mut [T]) -> R + Sync>(
        &self,
        data: &mut [T],
        bounds: &[usize],
        f: F,
    ) -> Vec<R> {
        let todo = Mutex::new(split_parts(data, bounds).into_iter().enumerate());
        let out: Mutex<Vec<(usize, R)>> = Mutex::new(Vec::new());
        std::thread::scope(|s| {
            for _ in 0..self.0 {
                s.spawn(|| {
                    loop {
                        let next = todo.lock().unwrap().next();
                        let Some((i, part)) = next else { break };
                        let r = f(i, part);
                        out.lock().unwrap().push((i, r));
                    }
                });
            }
        });
        let mut v = out.into_inner().unwrap();
        v.sort_by_key(|x| x.0);
        v.into_iter().map(|x| x.1).collect()
    }
}

fn inputs() -> Vec<(String, sc_aiger::Aig)> {
    let mut v = parity::raw_inputs();
    v.extend(parity::refactor_inputs());
    v.extend(parity::dc2_inputs());
    v.extend(parity::balance_inputs());
    v.extend(parity::rewrite_inputs());
    v.extend(parity::sweep_inputs());
    v
}

/// The module of the strashed AIG, and the `IncAig` of the same network.
fn both(aig: &sc_aiger::Aig) -> Option<(BitIr, BModuleId, IncAig)> {
    let x = from_aig(aig).ok()?;
    let inc = to_inc(&x).ok()?;
    let mut ir = BitIr::new();
    let (m, _) = aig_to_module(&x.to_aig(), &mut ir, "m").unwrap();
    Some((ir, m, inc))
}

#[test]
fn the_session_is_the_network_of_incaig_on_every_parity_input() {
    let mut n_inputs = 0;
    for (name, aig) in inputs() {
        let Some((mut ir, m, mut inc)) = both(&aig) else {
            continue;
        };
        n_inputs += 1;
        let (mut net, rep) = BitNet::open(&mut ir, m, &Serial).unwrap();
        assert_eq!(rep.duplicates, 0, "{name}");
        assert_eq!(
            observe(&net),
            observe(&inc),
            "{name}: readers, levels, nodes"
        );
        assert_eq!(net.num_outputs(), inc.num_outputs(), "{name}");
        for k in 0..inc.num_outputs() {
            assert_eq!(net.output(k), inc.output(k), "{name} output {k}");
        }
        for id in 0..inc.num_ids() {
            assert_eq!(net.abc_id(id), inc.abc_id(id), "{name} abc_id {id}");
            assert_eq!(
                net.phase_real(LocalLit::new(id, false)),
                inc.phase_real(LocalLit::new(id, false))
            );
        }
        // the same edits give the same network
        net.renumber();
        inc.renumber();
        assert_eq!(observe(&net), observe(&inc), "{name} after renumber");
    }
    assert!(n_inputs >= 10, "{n_inputs} inputs");
}

#[test]
fn the_same_edits_give_the_same_network_and_commit_writes_it_back() {
    for (name, aig) in inputs() {
        let Some((mut ir, m, mut inc)) = both(&aig) else {
            continue;
        };
        let (mut net, _) = BitNet::open(&mut ir, m, &Serial).unwrap();
        // every seventh gate is replaced by its first operand, in id order, on both
        for g in (1 + inc.num_inputs()..inc.num_ids()).filter(|g| g % 7 == 3) {
            let (Some(a), Some(b)) = (inc.gate_of(g), net.gate_of(g)) else {
                assert_eq!(inc.gate_of(g).is_some(), net.gate_of(g).is_some(), "{name}");
                continue;
            };
            assert_eq!(a.fanins, b.fanins, "{name}");
            if inc.num_fanouts(g) > 0 {
                inc.replace(g, a.fanins[0], true);
                net.replace(g, b.fanins[0], true);
            }
        }
        assert_eq!(observe(&net), observe(&inc), "{name}");
        assert_eq!(net.take_unhashed(), inc.take_unhashed(), "{name}");
        let (_, done) = net.commit().unwrap();
        let dead = (0..inc.num_ids())
            .filter(|&i| inc.obj(i) == Obj::Dead)
            .count();
        assert_eq!(done.killed as usize, dead, "{name}");
        // the module reads as the network of the IncAig
        let back = from_aig(&module_to_aig(&ir, m).unwrap()).unwrap();
        let want = from_inc(&inc);
        assert!(isomorphic(&back, &want), "{name}");
    }
}

#[test]
fn a_second_storage_on_the_ir_gives_the_scenario_of_incaig() {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    for k in 0..3 {
        ir.add_input(m, &format!("i{k}"), 0).unwrap();
    }
    let (net, _) = BitNet::open(Box::new(ir), m, &Serial).unwrap();
    assert_eq!(scenario(net), scenario(IncAig::new(3)));
}

/// Inputs `a`, `b`, `c`; `g1 = a & b` and its copy `g2`; `h = g2 & c` read by `o0`, `g1` by `o1`.
fn with_copy() -> (BitIr, BModuleId, [Lit; 5]) {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let [a, b, c] = [0, 1, 2].map(|i| ir.add_input(m, "i", i).unwrap());
    let g1 = ir.and(m, a, b, None).unwrap();
    let g2 = ir.and(m, a, b, None).unwrap();
    let h = ir.and(m, g2, c, None).unwrap();
    ir.add_output(m, "o", 0, h).unwrap();
    ir.add_output(m, "o", 1, g1).unwrap();
    (ir, m, [a, b, c, g1, g2])
}

#[test]
fn a_duplicate_row_merges_into_the_lowest_through_replace_and_counts_as_an_edit() {
    let (mut ir, m, [a, b, c, g1, g2]) = with_copy();
    let h = ir.nodes_of(m).last().copied().unwrap();
    let (net, rep) = BitNet::open(&mut ir, m, &Serial).unwrap();
    assert_eq!((rep.duplicates, rep.merged, rep.kept), (1, 1, 0));
    assert_eq!(net.edits(), 1);
    // h reads g1 now, the copy is dead and out of the table
    let (g1l, g2l, hl) = (4, 5, 6);
    assert_eq!(net.obj(g2l), Obj::Dead);
    assert_eq!(
        net.gate_of(hl).unwrap().fanins,
        [LocalLit::new(3, false), LocalLit::new(g1l, false)]
    );
    assert_eq!(
        net.hash_get(
            sc_logic::Kind::And,
            [LocalLit::new(1, false), LocalLit::new(2, false)],
            0
        ),
        Some(LocalLit::new(g1l, false))
    );
    assert_eq!(net.level(hl), 2);
    let (_, done) = net.commit().unwrap();
    assert_eq!(done.killed, 1);
    assert!(!ir.is_alive(g2.node()) && ir.is_alive(g1.node()));
    assert_eq!(ir.fanins(h), [c, g1]);
    let _ = (a, b);
}

#[test]
fn the_merge_at_open_is_the_same_at_any_thread_count() {
    // many copies of few pairs, so the cascade merges readers that become equal in turn
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let ins: Vec<Lit> = (0..30).map(|i| ir.add_input(m, "i", i).unwrap()).collect();
    let mut s = 12345u64;
    let mut pick = |n: usize| {
        s = s
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (s >> 33) as usize % n
    };
    let mut pool: Vec<Lit> = ins.clone();
    for _ in 0..40_000 {
        let (a, b) = (pool[pick(pool.len())], pool[pick(pool.len())]);
        let b = Lit::from_raw(b.raw() ^ u32::from(pick(2) == 1));
        if a.node() != b.node() {
            let g = ir.and(m, a, b, None).unwrap();
            if pick(8) == 0 {
                pool.push(g);
            }
        }
    }
    let outs: Vec<Lit> = pool.iter().rev().take(50).copied().collect();
    for (k, o) in outs.into_iter().enumerate() {
        ir.add_output(m, "o", u32::try_from(k).unwrap(), o).unwrap();
    }
    let want = merged(&Serial, &ir, m);
    assert!(want.2 > 100, "{} merges", want.2);
    for n in [1, 8, 16] {
        assert_eq!(merged(&Threads(n), &ir, m), want, "{n} threads");
    }
}

/// What a session shows after the open: the network, the edits and the merge counts.
type Merged = (Vec<String>, u64, u32, u32);

fn merged<P: Par>(par: &P, ir: &BitIr, m: BModuleId) -> Merged {
    let mut copy = ir.clone();
    let (net, rep) = BitNet::open(&mut copy, m, par).unwrap();
    (observe(&net), net.edits(), rep.merged, rep.kept)
}

#[test]
fn an_xor_that_reads_a_duplicate_keeps_it_and_the_other_readers_move() {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let [a, b, c] = [0, 1, 2].map(|i| ir.add_input(m, "i", i).unwrap());
    let g1 = ir.and(m, a, b, None).unwrap();
    let g2 = ir.and(m, a, b, None).unwrap();
    let x = ir.xor(m, g2, c, None).unwrap();
    let h = ir.and(m, g2, c, None).unwrap();
    ir.add_output(m, "x", 0, x).unwrap();
    ir.add_output(m, "h", 0, h).unwrap();
    ir.add_output(m, "g", 0, g1).unwrap();
    let (net, rep) = BitNet::open(&mut ir, m, &Serial).unwrap();
    assert_eq!((rep.duplicates, rep.merged, rep.kept), (1, 0, 1));
    // the AND reads g1 now; the XOR still reads the copy, which stays alive
    assert_eq!(net.gate_of(7).unwrap().fanins[1].node(), 4);
    assert_eq!(net.gate_of(6).unwrap().fanins[1].node(), 5);
    assert!(net.is_live(5));
    let (_, done) = net.commit().unwrap();
    assert_eq!(done.killed, 0);
    assert!(ir.is_alive(g2.node()));
}

#[test]
fn the_slots_of_registers_cells_and_ports_are_outputs() {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let clk = ir.add_input(m, "clk", 0).unwrap();
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let g = ir.and(m, a, b, None).unwrap();
    let (_, q) = ir
        .dff(
            m,
            sc_bit::DffSpec {
                clk,
                d: g,
                en: None,
                async_ctrl: None,
                sync_ctrl: None,
            },
            "r",
            None,
        )
        .unwrap();
    ir.add_output(m, "q", 0, q).unwrap();
    let (mut net, _) = BitNet::open(&mut ir, m, &Serial).unwrap();
    // the clock and the data of the register, then ... the port: slots in order port, register
    assert_eq!(net.num_outputs(), 3);
    assert_eq!(net.output(0), LocalLit::new(5, false));
    assert_eq!(net.output(1), LocalLit::new(1, false));
    assert_eq!(net.output(2), LocalLit::new(4, false));
    // the register is an input of the AND algorithms, and it reads g
    assert_eq!(net.num_inputs(), 4);
    assert!(
        net.fanouts(4)
            .iter()
            .any(|r| matches!(r, sc_logic::Reader::Out(_)))
    );
    // the data of the register follows a replacement of g by a
    net.replace(4, LocalLit::new(2, true), true);
    let (_, _) = net.commit().unwrap();
    let info = ir.seq_info(sc_bit::SeqId::new(0));
    assert_eq!(info.data, Lit::new(a.node(), true));
}

/// Inputs `a`, `b`; rows `t1 = a & a` (also read by an XOR), `t2 = !a & !a`, `t3 = a ^ a`, a row
/// `r = t3 & b`, each read by an output; `t3` also complemented, and `t4 = a ^ b` that has one
/// complement set on an operand in the IR (an XOR that is not equal to the plain one).
fn with_ties() -> (BitIr, BModuleId, [Lit; 2]) {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let t1 = ir.and(m, a, a, None).unwrap();
    let t2 = ir.and(m, a.not(), a.not(), None).unwrap();
    let t3 = ir.xor(m, a, a, None).unwrap();
    let r = ir.and(m, t3, b, None).unwrap();
    let x = ir.xor(m, t1, b, None).unwrap();
    for (k, l) in [t1, t2, t3, t3.not(), r, x].into_iter().enumerate() {
        ir.add_output(m, "o", u32::try_from(k).unwrap(), l).unwrap();
    }
    (ir, m, [a, b])
}

#[test]
fn rows_with_equal_operands_are_replaced_at_open_and_count_as_edits() {
    let (mut ir, m, [a, b]) = with_ties();
    let t1 = Lit::new(ir.nodes_of(m)[2], false);
    let (net, rep) = BitNet::open(&mut ir, m, &Serial).unwrap();
    assert_eq!((rep.ties, rep.duplicates), (3, 0));
    // x & x is x, !x & !x is !x, x ^ x is 0 and its complement 1: the readers keep complements
    let outs: Vec<LocalLit> = (0..net.num_outputs()).map(|k| net.output(k)).collect();
    assert_eq!(outs[0], LocalLit::new(1, false));
    assert_eq!(outs[1], LocalLit::new(1, true));
    assert_eq!(outs[2], LocalLit::FALSE);
    assert_eq!(outs[3], LocalLit::FALSE.not());
    // r = 0 & b is the constant: it is read by the output only, which moved
    assert!(net.edits() >= 3, "{}", net.edits());
    // t1 is read by an XOR, so it stays alive with its operands; t2 and t3 are gone
    assert!(net.is_live(3));
    assert!(!net.is_live(4) && !net.is_live(5));
    let (_, done) = net.commit().unwrap();
    assert!(done.killed >= 2);
    assert!(ir.is_alive(t1.node()));
    // the written outputs: a, !a, 0, 1, the constant of r, the XOR still over the row t1
    let ports = ir.ports_of(m);
    let outs: Vec<u32> = ports
        .iter()
        .filter(|p| ir.port_info(**p).dir == sc_bit::BitPortDir::Out)
        .map(|p| ir.port_info(*p).driver)
        .collect();
    assert_eq!(&outs[..5], &[a.raw(), a.not().raw(), 0, 1, 0]);
    assert_eq!(
        ir.fanins(ir.nodes_of(m).last().copied().unwrap()),
        [b, Lit::from_raw(t1.raw())]
    );
    let _ = a;
}
