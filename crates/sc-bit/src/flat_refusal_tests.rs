#![allow(
    clippy::many_single_char_names,
    reason = "literals and ids read best as a, b, c, m, n"
)]
//! Tests of what the flat copy refuses, and of its behaviour against the hierarchy.

use std::collections::HashMap;

use sc_core::id::LibCellId;

use crate::flat::{FlatError, FlatRefusal, FlatStats, inline_all};
use crate::*;

fn refusal(r: Result<(BitIr, FlatStats), FlatError>) -> (FlatRefusal, String) {
    match r {
        Err(FlatError::Refused(k, m)) => (k, m),
        Err(FlatError::Build(d)) => panic!("a builder error: {}", d.message),
        Ok(_) => panic!("the copy was not refused"),
    }
}

/// `leaf(a, b)` gives `y = a & b`.
fn and_leaf(ir: &mut BitIr) -> BModuleId {
    let leaf = ir.add_module("leaf");
    let a = ir.add_input(leaf, "a", 0).unwrap();
    let b = ir.add_input(leaf, "b", 0).unwrap();
    let y = ir.and(leaf, a, b, None).unwrap();
    ir.add_output(leaf, "y", 0, y).unwrap();
    leaf
}

#[test]
fn a_tri_state_port_of_the_top_is_refused() {
    let mut ir = BitIr::new();
    let top = ir.add_module("top");
    let a = ir.add_input(top, "a", 0).unwrap();
    ir.add_tri_output(top, "t", 0, Lit::TRUE, a, LibCellId::new(0))
        .unwrap();
    let (k, m) = refusal(inline_all(&ir, top));
    assert_eq!(k, FlatRefusal::TriState);
    assert!(
        m.contains("module top") && m.contains("tri-state port t[0]"),
        "{m}"
    );
}

#[test]
fn a_tri_state_port_below_the_top_is_refused_and_named() {
    let mut ir = BitIr::new();
    let leaf = ir.add_module("leaf");
    let a = ir.add_input(leaf, "a", 0).unwrap();
    ir.add_tri_output(leaf, "t", 0, Lit::TRUE, a, LibCellId::new(0))
        .unwrap();
    let top = ir.add_module("top");
    let x = ir.add_input(top, "x", 0).unwrap();
    // The checked builder refuses this instance; a loaded value could still hold it.
    let (_, o) = ir.raw_inst(top, leaf, "u", &[x], 0);
    assert_eq!(o.len(), 0);
    ir.add_output(top, "y", 0, x).unwrap();
    let (k, m) = refusal(inline_all(&ir, top));
    assert_eq!(k, FlatRefusal::TriState);
    assert!(
        m.contains("module leaf") && m.contains("tri-state port t[0]"),
        "{m}"
    );
}

#[test]
fn an_instance_with_too_few_inputs_is_refused() {
    let mut ir = BitIr::new();
    let leaf = and_leaf(&mut ir);
    let top = ir.add_module("top");
    let x = ir.add_input(top, "x", 0).unwrap();
    let (_, o) = ir.raw_inst(top, leaf, "u", &[x], 1);
    ir.add_output(top, "y", 0, o[0]).unwrap();
    let (k, m) = refusal(inline_all(&ir, top));
    assert_eq!(k, FlatRefusal::PortCount);
    assert!(
        m.contains("binds 1 inputs, the module has 2") && m.contains("leaf"),
        "{m}"
    );
}

#[test]
fn an_instance_output_that_the_callee_lacks_is_refused() {
    let mut ir = BitIr::new();
    let leaf = and_leaf(&mut ir);
    let top = ir.add_module("top");
    let x = ir.add_input(top, "x", 0).unwrap();
    let (_, o) = ir.raw_inst(top, leaf, "u", &[x, x], 2);
    ir.add_output(top, "y", 0, o[1]).unwrap();
    let (k, m) = refusal(inline_all(&ir, top));
    assert_eq!(k, FlatRefusal::PortCount);
    assert!(
        m.contains("output 1 of instance u") && m.contains("it has 1"),
        "{m}"
    );
}

#[test]
fn an_input_that_no_port_binds_is_refused_and_not_zero() {
    let mut ir = BitIr::new();
    let top = ir.add_module("top");
    let a = ir.add_input(top, "a", 0).unwrap();
    let b = ir.add_input(top, "b", 0).unwrap();
    ir.add_output(top, "y", 0, a).unwrap();
    ir.add_output(top, "z", 0, b).unwrap();
    // Port `b` stops being an input: its node is bound by nothing and an output reads it.
    let p = ir.ports_of(top)[1];
    ir.ports.dir.set(p.raw(), BitPortDir::Out);
    let (k, m) = refusal(inline_all(&ir, top));
    assert_eq!(k, FlatRefusal::Unbound);
    assert!(
        m.contains("is bound by no port") && m.contains("module top"),
        "{m}"
    );
}

#[test]
fn a_cell_without_outputs_is_refused() {
    let mut ir = BitIr::new();
    let top = ir.add_module("top");
    let a = ir.add_input(top, "a", 0).unwrap();
    ir.raw_cell(
        top,
        CellKind::FullAdder,
        LibCellId::new(0),
        &[a, a, a],
        0,
        None,
    );
    ir.add_output(top, "y", 0, a).unwrap();
    let (k, m) = refusal(inline_all(&ir, top));
    assert_eq!(k, FlatRefusal::NoOutputs);
    assert!(
        m.contains("has no outputs") && m.contains("module top"),
        "{m}"
    );
}

/// `leaf` has the flop `q`; `top` has an instance `u` of it and its own flop `u/q`.
fn colliding_flops() -> (BitIr, BModuleId) {
    let mut ir = BitIr::new();
    let leaf = ir.add_module("leaf");
    let clk = ir.add_input(leaf, "clk", 0).unwrap();
    let d = ir.add_input(leaf, "d", 0).unwrap();
    let spec = |clk, d| DffSpec {
        clk,
        d,
        en: None,
        async_ctrl: None,
        sync_ctrl: None,
    };
    let (_, q) = ir.dff(leaf, spec(clk, d), "q", None).unwrap();
    ir.add_output(leaf, "y", 0, q).unwrap();
    let top = ir.add_module("top");
    let c = ir.add_input(top, "clk", 0).unwrap();
    let x = ir.add_input(top, "x", 0).unwrap();
    let (_, o) = ir.inst(top, leaf, "u", &[c, x]).unwrap();
    // An escaped name with a slash: its flat name is the one of the flop of the instance.
    let (_, r) = ir.dff(top, spec(c, o[0]), "u/q", None).unwrap();
    ir.add_output(top, "y", 0, r).unwrap();
    (ir, top)
}

#[test]
fn a_slash_in_a_name_that_collides_with_the_path_is_refused() {
    let (ir, top) = colliding_flops();
    let (k, m) = refusal(inline_all(&ir, top));
    assert_eq!(k, FlatRefusal::Name);
    assert!(m.contains("u/q") && m.contains("another element"), "{m}");
}

#[test]
fn two_fixed_cells_with_one_flat_name_are_refused() {
    let mut ir = BitIr::new();
    let leaf = ir.add_module("leaf");
    let a = ir.add_input(leaf, "a", 0).unwrap();
    let (_, o) = ir
        .fixed_cell(leaf, LibCellId::new(0), "f", &[(0, a)], &[1], None)
        .unwrap();
    ir.add_output(leaf, "y", 0, o[0]).unwrap();
    let top = ir.add_module("top");
    let x = ir.add_input(top, "x", 0).unwrap();
    let (_, o) = ir.inst(top, leaf, "u", &[x]).unwrap();
    let (_, p) = ir
        .fixed_cell(top, LibCellId::new(0), "u/f", &[(0, o[0])], &[1], None)
        .unwrap();
    ir.add_output(top, "y", 0, p[0]).unwrap();
    let (k, m) = refusal(inline_all(&ir, top));
    assert_eq!(k, FlatRefusal::Name);
    assert!(m.contains("u/f") && m.contains("another cell"), "{m}");
}

// ---- simulation ----

/// A reference evaluator that follows the instances (no copy): 64 patterns a word, one step a
/// cycle. The state of a flop is keyed by the instance path and its name, like a flat name.
struct Sim<'a> {
    ir: &'a BitIr,
    state: HashMap<String, u64>,
    next: HashMap<String, u64>,
}

struct Occ {
    path: String,
    module: BModuleId,
    memo: HashMap<u32, u64>,
    insts: HashMap<u32, Vec<u64>>,
}

impl Sim<'_> {
    fn key(path: &str, name: &str) -> String {
        if path.is_empty() {
            name.to_owned()
        } else {
            format!("{path}/{name}")
        }
    }

    fn val(&mut self, o: &mut Occ, l: Lit) -> u64 {
        let n = l.node();
        let v = if n.raw() == 0 {
            0
        } else if let Some(&v) = o.memo.get(&n.raw()) {
            v
        } else {
            let ir = self.ir;
            let v = match ir.node_kind(n) {
                NodeKind::And => {
                    let [a, b] = ir.fanins(n);
                    self.val(o, a) & self.val(o, b)
                }
                NodeKind::Xor => {
                    let [a, b] = ir.fanins(n);
                    self.val(o, a) ^ self.val(o, b)
                }
                NodeKind::Dff => {
                    let s = ir.seq_of(n).unwrap();
                    let k = Self::key(&o.path, ir.str(ir.seq_name(s)));
                    self.state.get(&k).copied().unwrap_or(0)
                }
                NodeKind::InstOut => {
                    let [i, k] = ir.fanins(n).map(Lit::raw);
                    self.inst(o, BInstId::new(i))[k as usize]
                }
                other => panic!("{other:?} is not simulated"),
            };
            o.memo.insert(n.raw(), v);
            v
        };
        if l.is_compl() { !v } else { v }
    }

    fn inst(&mut self, o: &mut Occ, i: BInstId) -> Vec<u64> {
        if let Some(v) = o.insts.get(&i.raw()) {
            return v.clone();
        }
        let ir = self.ir;
        let ins: Vec<u64> = ir
            .inst_inputs(i)
            .into_iter()
            .map(|l| self.val(o, l))
            .collect();
        let path = Self::key(&o.path, ir.str(ir.inst_name(i)));
        let outs = self.run(ir.inst_callee(i), &path, &ins);
        o.insts.insert(i.raw(), outs.clone());
        outs
    }

    /// The outputs of `module` for the inputs `ins`; the next state of its flops is recorded.
    fn run(&mut self, module: BModuleId, path: &str, ins: &[u64]) -> Vec<u64> {
        let ir = self.ir;
        let mut o = Occ {
            path: path.to_owned(),
            module,
            memo: HashMap::new(),
            insts: HashMap::new(),
        };
        let mut next_in = 0;
        let mut outs = Vec::new();
        for p in ir.ports_of(module) {
            let driver = Lit::from_raw(*ir.ports.driver.get(p.raw()));
            match ir.ports.dir.get(p.raw()) {
                BitPortDir::In => {
                    o.memo.insert(driver.node().raw(), ins[next_in]);
                    next_in += 1;
                }
                BitPortDir::Out => outs.push(driver),
                BitPortDir::TriOut => panic!("a tri-state port"),
            }
        }
        let outs: Vec<u64> = outs.into_iter().map(|l| self.val(&mut o, l)).collect();
        for i in ir.insts_of(module) {
            self.inst(&mut o, i);
        }
        for n in ir.nodes_of(o.module) {
            if let Some(s) = ir.seq_of(n) {
                let d = self.val(&mut o, ir.seq_info(s).data);
                let k = Self::key(&o.path, ir.str(ir.seq_name(s)));
                self.next.insert(k, d);
            }
        }
        outs
    }

    fn cycle(&mut self, top: BModuleId, ins: &[u64]) -> Vec<u64> {
        self.next.clear();
        let outs = self.run(top, "", ins);
        self.state = std::mem::take(&mut self.next);
        outs
    }
}

/// `leaf(clk, a, b)`: `q <= (a ^ b) & !q`, `y = !q ^ a`, `z = (a ^ b) & q`.
/// `mid(clk, a, b)` holds one `leaf` named `l` and gives `y` and `z ^ a`.
/// `top(clk, a, b, c)` has the leaf `u1`, `u2` in series, two `mid` (`m1`, `m2`) and a flop `r`.
/// With `swap`, the instance `u2` gets its data inputs in the other order.
fn hand_design(swap: bool) -> (BitIr, BModuleId) {
    let mut ir = BitIr::new();
    let leaf = ir.add_module("leaf");
    let clk = ir.add_input(leaf, "clk", 0).unwrap();
    let a = ir.add_input(leaf, "a", 0).unwrap();
    let b = ir.add_input(leaf, "b", 0).unwrap();
    let t = ir.xor(leaf, a, b, None).unwrap();
    let spec = |d| DffSpec {
        clk,
        d,
        en: None,
        async_ctrl: None,
        sync_ctrl: None,
    };
    let (s, q) = ir.dff(leaf, spec(Lit::FALSE), "q", None).unwrap();
    let d = ir.and(leaf, t, q.not(), None).unwrap();
    ir.seqs.data.set(s.raw(), d.raw());
    let y = ir.xor(leaf, q.not(), a, None).unwrap();
    let z = ir.and(leaf, t, q, None).unwrap();
    ir.add_output(leaf, "y", 0, y).unwrap();
    ir.add_output(leaf, "z", 0, z).unwrap();

    let mid = ir.add_module("mid");
    let clk_m = ir.add_input(mid, "clk", 0).unwrap();
    let a_m = ir.add_input(mid, "a", 0).unwrap();
    let b_m = ir.add_input(mid, "b", 0).unwrap();
    let (_, o) = ir.inst(mid, leaf, "l", &[clk_m, a_m, b_m]).unwrap();
    let zz = ir.xor(mid, o[1], a_m, None).unwrap();
    ir.add_output(mid, "y", 0, o[0]).unwrap();
    ir.add_output(mid, "z", 0, zz).unwrap();

    let top = ir.add_module("top");
    let clk = ir.add_input(top, "clk", 0).unwrap();
    let a = ir.add_input(top, "a", 0).unwrap();
    let b = ir.add_input(top, "b", 0).unwrap();
    let c = ir.add_input(top, "c", 0).unwrap();
    let (_, u1) = ir.inst(top, leaf, "u1", &[clk, a, b]).unwrap();
    let (x, w) = if swap { (c, u1[0]) } else { (u1[0], c) };
    let (_, u2) = ir.inst(top, leaf, "u2", &[clk, x, w]).unwrap();
    let (_, m1) = ir.inst(top, mid, "m1", &[clk, u2[1], a]).unwrap();
    let (_, m2) = ir.inst(top, mid, "m2", &[clk, m1[0], u1[1]]).unwrap();
    let sum = ir.xor(top, m2[1], u2[0], None).unwrap();
    let (_, r) = ir
        .dff(
            top,
            DffSpec {
                clk,
                d: sum,
                en: None,
                async_ctrl: None,
                sync_ctrl: None,
            },
            "r",
            None,
        )
        .unwrap();
    let z = ir.xor(top, r, m1[1], None).unwrap();
    ir.add_output(top, "y", 0, u2[0]).unwrap();
    ir.add_output(top, "z", 0, z).unwrap();
    (ir, top)
}

/// Whether the two values give the same outputs over the same fixed-seed patterns, cycle by
/// cycle.
fn same_behaviour((a, ta): (&BitIr, BModuleId), (b, tb): (&BitIr, BModuleId)) -> bool {
    let mut x = 0x5eed_u64;
    let mut rnd = move || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x
    };
    let new = |ir| Sim {
        ir,
        state: HashMap::new(),
        next: HashMap::new(),
    };
    let (mut sa, mut sb) = (new(a), new(b));
    let mut same = true;
    for _ in 0..12 {
        // `clk` is not a data signal here; it takes any value.
        let ins = [rnd(), rnd(), rnd(), rnd()];
        same &= sa.cycle(ta, &ins) == sb.cycle(tb, &ins);
    }
    same
}

#[test]
fn the_flat_copy_behaves_as_the_hierarchy() {
    let (ir, top) = hand_design(false);
    let (flat, stats) = inline_all(&ir, top).unwrap();
    assert_eq!(stats.occurrences, 1 + 2 + 2 + 2);
    assert_eq!(flat.modules().len(), 1);
    let fm = flat.modules()[0];
    assert_eq!(flat.insts_of(fm).len(), 0);
    assert!(same_behaviour((&ir, top), (&flat, fm)));
}

#[test]
fn the_simulation_sees_two_swapped_bindings() {
    let (ir, top) = hand_design(false);
    let (bad, btop) = hand_design(true);
    // The mutated hierarchy differs from the reference, and so does its copy.
    assert!(!same_behaviour((&ir, top), (&bad, btop)));
    let (flat, _) = inline_all(&bad, btop).unwrap();
    assert!(!same_behaviour((&ir, top), (&flat, flat.modules()[0])));
}
