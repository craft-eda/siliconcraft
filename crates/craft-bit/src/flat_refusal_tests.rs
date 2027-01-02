#![allow(
    clippy::many_single_char_names,
    reason = "literals and ids read best as a, b, c, m, n"
)]
//! Tests of what the flat copy refuses, and of its behaviour against the hierarchy.

use std::collections::HashMap;

use craft_core::id::{DpRegionId, LibCellId};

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
fn a_slash_in_a_flop_name_below_the_top_is_refused_as_a_segment() {
    let mut ir = BitIr::new();
    let leaf = ir.add_module("leaf");
    let c = ir.add_input(leaf, "clk", 0).unwrap();
    let d = ir.add_input(leaf, "d", 0).unwrap();
    let spec = DffSpec {
        clk: c,
        d,
        en: None,
        async_ctrl: None,
        sync_ctrl: None,
    };
    let (_, q) = ir.dff(leaf, spec, "a/b", None).unwrap();
    ir.add_output(leaf, "y", 0, q).unwrap();
    let top = ir.add_module("top");
    let tc = ir.add_input(top, "clk", 0).unwrap();
    let x = ir.add_input(top, "x", 0).unwrap();
    let (_, o) = ir.inst(top, leaf, "u", &[tc, x]).unwrap();
    ir.add_output(top, "y", 0, o[0]).unwrap();
    let (k, m) = refusal(inline_all(&ir, top));
    assert_eq!(k, FlatRefusal::Segment);
    assert!(
        m.contains("sequential element a/b") && m.contains("module leaf"),
        "{m}"
    );
}

#[test]
fn inlining_an_already_flat_body_gives_its_names_back() {
    let mut ir = BitIr::new();
    let leaf = ir.add_module("leaf");
    let c = ir.add_input(leaf, "clk", 0).unwrap();
    let d = ir.add_input(leaf, "d", 0).unwrap();
    let spec = DffSpec {
        clk: c,
        d,
        en: None,
        async_ctrl: None,
        sync_ctrl: None,
    };
    let (_, q) = ir.dff(leaf, spec, "r[0]", None).unwrap();
    ir.add_output(leaf, "y", 0, q).unwrap();
    let top = ir.add_module("top");
    let tc = ir.add_input(top, "clk", 0).unwrap();
    let x = ir.add_input(top, "x", 0).unwrap();
    let (_, o) = ir.inst(top, leaf, "u0", &[tc, x]).unwrap();
    ir.add_output(top, "y", 0, o[0]).unwrap();
    let (once, _) = inline_all(&ir, top).unwrap();
    let once_top = once.modules()[0];
    let names = |b: &BitIr, m: BModuleId| -> Vec<String> {
        b.nodes_of(m)
            .into_iter()
            .filter_map(|n| b.seq_of(n))
            .map(|s| b.str(b.seq_name(s)).to_owned())
            .collect()
    };
    let before = names(&once, once_top);
    assert_eq!(before, ["u0/r[0]"]);
    let (twice, _) = inline_all(&once, once_top).unwrap();
    assert_eq!(names(&twice, twice.modules()[0]), before);
}

#[test]
fn a_slash_in_an_instance_name_is_refused_as_a_segment() {
    let mut ir = BitIr::new();
    let leaf = ir.add_module("leaf");
    let a = ir.add_input(leaf, "a", 0).unwrap();
    ir.add_output(leaf, "y", 0, a).unwrap();
    let top = ir.add_module("top");
    let x = ir.add_input(top, "x", 0).unwrap();
    let (_, o) = ir.inst(top, leaf, "a/b", &[x]).unwrap();
    ir.add_output(top, "y", 0, o[0]).unwrap();
    let (k, m) = refusal(inline_all(&ir, top));
    assert_eq!(k, FlatRefusal::Segment);
    assert!(
        m.contains("instance a/b") && m.contains("module top"),
        "{m}"
    );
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

#[test]
fn two_flops_with_one_name_in_a_module_are_refused_as_a_collision() {
    let mut ir = BitIr::new();
    let top = ir.add_module("top");
    let c = ir.add_input(top, "clk", 0).unwrap();
    let x = ir.add_input(top, "x", 0).unwrap();
    let spec = DffSpec {
        clk: c,
        d: x,
        en: None,
        async_ctrl: None,
        sync_ctrl: None,
    };
    let (_, p) = ir.dff(top, spec, "q", None).unwrap();
    let (_, q) = ir.dff(top, spec, "q", None).unwrap();
    ir.add_output(top, "y", 0, p).unwrap();
    ir.add_output(top, "z", 0, q).unwrap();
    let (k, m) = refusal(inline_all(&ir, top));
    assert_eq!(k, FlatRefusal::Name);
    assert!(
        m.contains("sequential element q") && m.contains("another element"),
        "{m}"
    );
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

/// `v` with the patterns where `act` is set forced to 1 (`Set`) or 0 (`Reset`).
fn force(v: u64, act: u64, sr: SetReset) -> u64 {
    match sr {
        SetReset::Set => v | act,
        SetReset::Reset => v & !act,
    }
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
                    let st = self.state.get(&k).copied().unwrap_or(0);
                    // An active asynchronous control forces the output at once.
                    match ir.seq_info(s).async_ctrl {
                        None => st,
                        Some((l, sr)) => {
                            let act = self.val(o, l);
                            force(st, act, sr)
                        }
                    }
                }
                NodeKind::InstOut => {
                    let [i, k] = ir.fanins(n).map(Lit::raw);
                    self.inst(o, BInstId::new(i))[k as usize]
                }
                NodeKind::CellOut => {
                    let [c, pin] = ir.fanins(n).map(Lit::raw);
                    let cell = CellId::new(c);
                    assert_eq!(
                        ir.cell_kind(cell),
                        CellKind::FullAdder,
                        "only adders are simulated"
                    );
                    let ins: Vec<u64> = ir
                        .cell_inputs(cell)
                        .into_iter()
                        .map(|l| self.val(o, l))
                        .collect();
                    let (a, b, c) = (ins[0], ins[1], ins[2]);
                    if pin == 0 {
                        a ^ b ^ c
                    } else {
                        (a & b) | (a & c) | (b & c)
                    }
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
                BitPortDir::Inout => {}
            }
        }
        let outs: Vec<u64> = outs.into_iter().map(|l| self.val(&mut o, l)).collect();
        for i in ir.insts_of(module) {
            self.inst(&mut o, i);
        }
        for n in ir.nodes_of(o.module) {
            if let Some(s) = ir.seq_of(n) {
                let info = ir.seq_info(s);
                let k = Self::key(&o.path, ir.str(ir.seq_name(s)));
                let st = self.state.get(&k).copied().unwrap_or(0);
                let d = self.val(&mut o, info.data);
                // The priority is the asynchronous control, then the synchronous control, then
                // the enable (a hold keeps the state).
                let mut nx = match info.en {
                    Some(e) => {
                        let ev = self.val(&mut o, e);
                        (ev & d) | (!ev & st)
                    }
                    None => d,
                };
                if let Some((l, sr)) = info.sync_ctrl {
                    let act = self.val(&mut o, l);
                    nx = force(nx, act, sr);
                }
                if let Some((l, sr)) = info.async_ctrl {
                    let act = self.val(&mut o, l);
                    nx = force(nx, act, sr);
                }
                self.next.insert(k, nx);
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

/// The modules `leaf` and `mid` of [`hand_design`]; with `tags` the two gates of the leaf that
/// are not outputs of the module carry the regions `tags`.
pub(crate) fn leaf_and_mid(
    ir: &mut BitIr,
    tags: Option<[DpRegionId; 2]>,
) -> (BModuleId, BModuleId) {
    let [t0, t1] = tags.map_or([None, None], |[a, b]| [Some(a), Some(b)]);
    let leaf = ir.add_module("leaf");
    let clk = ir.add_input(leaf, "clk", 0).unwrap();
    let a = ir.add_input(leaf, "a", 0).unwrap();
    let b = ir.add_input(leaf, "b", 0).unwrap();
    let en = ir.add_input(leaf, "en", 0).unwrap();
    let ra = ir.add_input(leaf, "ra", 0).unwrap();
    let rs = ir.add_input(leaf, "rs", 0).unwrap();
    let t = ir.xor(leaf, a, b, t0).unwrap();
    // An enable, an asynchronous set (value 1) and a synchronous reset (value 0) on
    // different signals.
    let spec = |d| DffSpec {
        clk,
        d,
        en: Some(en),
        async_ctrl: Some((ra, SetReset::Set)),
        sync_ctrl: Some((rs, SetReset::Reset)),
    };
    let (s, q) = ir.dff(leaf, spec(Lit::FALSE), "q", None).unwrap();
    let d = ir.and(leaf, t, q.not(), t1).unwrap();
    ir.seqs.data.set(s.raw(), d.raw());
    let y = ir.xor(leaf, q.not(), a, None).unwrap();
    let z = ir.and(leaf, t, q, None).unwrap();
    ir.add_output(leaf, "y", 0, y).unwrap();
    ir.add_output(leaf, "z", 0, z).unwrap();

    let mid = ir.add_module("mid");
    let clk_m = ir.add_input(mid, "clk", 0).unwrap();
    let a_m = ir.add_input(mid, "a", 0).unwrap();
    let b_m = ir.add_input(mid, "b", 0).unwrap();
    // The leaf inside `mid` has its controls tied: enabled, never set, never reset.
    let tied = [clk_m, a_m, b_m, Lit::TRUE, Lit::FALSE, Lit::FALSE];
    let (_, o) = ir.inst(mid, leaf, "l", &tied).unwrap();
    let zz = ir.xor(mid, o[1], a_m, None).unwrap();
    ir.add_output(mid, "y", 0, o[0]).unwrap();
    ir.add_output(mid, "z", 0, zz).unwrap();
    (leaf, mid)
}

/// The hand design.
/// `leaf(clk, a, b, en, ra, rs)`: `q <= (a ^ b) & !q`, `y = !q ^ a`, `z = (a ^ b) & q`.
/// `mid(clk, a, b)` holds one `leaf` named `l` and gives `y` and `z ^ a`.
/// `top(clk, a, b, c)` has the leaf `u1`, `u2` in series, two `mid` (`m1`, `m2`) and a flop `r`.
/// With `swap`, the instance `u2` gets its data inputs in the other order.
pub(crate) fn hand_design(swap: bool) -> (BitIr, BModuleId) {
    let mut ir = BitIr::new();
    let (leaf, mid) = leaf_and_mid(&mut ir, None);
    let top = ir.add_module("top");
    let clk = ir.add_input(top, "clk", 0).unwrap();
    let a = ir.add_input(top, "a", 0).unwrap();
    let b = ir.add_input(top, "b", 0).unwrap();
    let c = ir.add_input(top, "c", 0).unwrap();
    let e = ir.add_input(top, "e", 0).unwrap();
    let ra = ir.add_input(top, "ra", 0).unwrap();
    let rs = ir.add_input(top, "rs", 0).unwrap();
    let (_, u1) = ir.inst(top, leaf, "u1", &[clk, a, b, e, ra, rs]).unwrap();
    let (x, w) = if swap { (c, u1[0]) } else { (u1[0], c) };
    let (_, u2) = ir
        .inst(top, leaf, "u2", &[clk, x, w, e, ra.not(), rs])
        .unwrap();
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
pub(crate) fn same_behaviour((a, ta): (&BitIr, BModuleId), (b, tb): (&BitIr, BModuleId)) -> bool {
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
        // clk, a, b, c, e: any value; ra and rs are sparse, so that the flops keep their
        // state and load data in most patterns.
        let n_in = a
            .ports_of(ta)
            .into_iter()
            .filter(|p| a.ports.dir.get(p.raw()) == &BitPortDir::In)
            .count();
        let mut ins = vec![
            rnd(),
            rnd(),
            rnd(),
            rnd(),
            rnd(),
            rnd() & rnd() & rnd(),
            rnd() & rnd() & rnd(),
        ];
        ins.truncate(n_in.max(1));
        while ins.len() < n_in {
            ins.push(rnd());
        }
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
fn a_hierarchy_with_swapped_bindings_is_told_from_the_reference() {
    // The evaluator tells two designs apart: it is not blind to a binding.
    let (ir, top) = hand_design(false);
    let (bad, btop) = hand_design(true);
    assert!(!same_behaviour((&ir, top), (&bad, btop)));
}

/// The node that the input port `name` of the module `m` drives.
fn input_node(ir: &BitIr, m: BModuleId, name: &str) -> NodeId {
    ir.ports_of(m)
        .into_iter()
        .find(|p| ir.str(BStrId::new(*ir.ports.name.get(p.raw()))) == name)
        .map(|p| Lit::from_raw(*ir.ports.driver.get(p.raw())).node())
        .unwrap()
}

#[test]
fn the_simulation_sees_a_copy_that_binds_an_input_to_zero() {
    // The mutation is in the copy: one input of a copied instance (`c` into `u2`) is rewired
    // to constant false, as a copy that loses a binding would.
    let (ir, top) = hand_design(false);
    let (mut flat, _) = inline_all(&ir, top).unwrap();
    let fm = flat.modules()[0];
    assert!(same_behaviour((&ir, top), (&flat, fm)));
    let c = input_node(&flat, fm, "c");
    let (gate, at) = flat
        .nodes_of(fm)
        .into_iter()
        .filter(|&n| matches!(flat.node_kind(n), NodeKind::And | NodeKind::Xor))
        .find_map(|n| {
            let at = flat.fanins(n).iter().position(|l| l.node() == c)?;
            Some((n, at))
        })
        .unwrap();
    flat.set_fanin(gate, at, Lit::FALSE).unwrap();
    assert!(!same_behaviour((&ir, top), (&flat, fm)));
}

#[test]
fn the_simulation_sees_an_asynchronous_control_written_as_a_synchronous_one() {
    // The copy of the controls of a flop: swapping the two columns of `u1/q` is the fault
    // of a copy that writes the asynchronous control as the synchronous one.
    let (ir, top) = hand_design(false);
    let (mut flat, _) = inline_all(&ir, top).unwrap();
    let fm = flat.modules()[0];
    let seq = flat
        .nodes_of(fm)
        .into_iter()
        .filter_map(|n| flat.seq_of(n))
        .find(|&s| flat.str(flat.seq_name(s)) == "u1/q")
        .unwrap();
    let info = flat.seq_info(seq);
    assert!(info.async_ctrl.is_some() && info.sync_ctrl.is_some() && info.en.is_some());
    let (a, s) = (
        *flat.seqs.async_.get(seq.raw()),
        *flat.seqs.sync.get(seq.raw()),
    );
    flat.seqs.async_.set(seq.raw(), s);
    flat.seqs.sync.set(seq.raw(), a);
    assert!(!same_behaviour((&ir, top), (&flat, fm)));
}

#[test]
fn a_loop_through_gates_is_refused() {
    // The verifier rejects this value, so the test builds it with `set_fanin`, which does
    // not look for a loop: the output gate reads itself.
    let mut ir = BitIr::new();
    let top = ir.add_module("top");
    let a = ir.add_input(top, "a", 0).unwrap();
    let b = ir.add_input(top, "b", 0).unwrap();
    let g = ir.and(top, a, b, None).unwrap();
    ir.set_fanin(g.node(), 0, g).unwrap();
    ir.add_output(top, "y", 0, g).unwrap();
    let (k, m) = refusal(inline_all(&ir, top));
    assert_eq!(k, FlatRefusal::Loop);
    assert!(
        m.contains("loop through") && m.contains("module top"),
        "{m}"
    );
}

#[test]
fn a_fixed_cell_whose_pins_do_not_fit_its_inputs_is_refused() {
    // Malformed value, built directly: the master pin rows of the cell are gone while its
    // input rows are not.
    let mut ir = BitIr::new();
    let top = ir.add_module("top");
    let a = ir.add_input(top, "a", 0).unwrap();
    let (cell, o) = ir
        .fixed_cell(top, LibCellId::new(0), "f", &[(0, a)], &[1], None)
        .unwrap();
    ir.add_output(top, "y", 0, o[0]).unwrap();
    ir.cells.master_start.set(cell.raw(), NONE);
    let (k, m) = refusal(inline_all(&ir, top));
    assert_eq!(k, FlatRefusal::PortCount);
    assert!(
        m.contains("fixed cell f") && m.contains("0 input pins and 1 inputs"),
        "{m}"
    );
}

// ---- the partial copy ----

/// `ir` with the bodies of `parents` replaced by their partial copy that keeps the instances of
/// `stop`, and the modules nothing names retired: what the stage `lower` does in shared mode.
fn partial_copy(ir: &BitIr, top: BModuleId, parents: &[BModuleId], stop: &[BModuleId]) -> BitIr {
    use crate::flat::{FlatPlan, Serial};
    let parts: Vec<(BModuleId, BitIr)> = parents
        .iter()
        .map(|&p| {
            let plan = FlatPlan::new_with(ir, p, &Serial, None, stop).unwrap();
            (p, plan.build(&Serial, None).unwrap())
        })
        .collect();
    let mut out = ir.clone();
    for (p, part) in &parts {
        out.replace_body(*p, part).unwrap();
    }
    out.retire_unreachable(top);
    out
}

#[test]
fn the_partial_copy_behaves_as_the_hierarchy_with_stops_at_depth_one_and_two() {
    let (ir, top) = hand_design(false);
    let mid = ir
        .modules()
        .into_iter()
        .find(|&m| ir.module_name(m) == "mid")
        .unwrap();
    let leaf = ir
        .modules()
        .into_iter()
        .find(|&m| ir.module_name(m) == "leaf")
        .unwrap();
    // Depth 1: the `mid`s stay instances of the top, the leaves of the top and of `mid` are
    // copied (two parents). Depth 2: the leaves stay, in the top and in the copied `mid`s.
    for (parents, stop) in [(vec![top, mid], vec![mid]), (vec![top], vec![leaf])] {
        let copy = partial_copy(&ir, top, &parents, &stop);
        let names = |m| -> Vec<String> {
            let mut v: Vec<String> = copy
                .insts_of(m)
                .into_iter()
                .map(|i| copy.str(copy.inst_name(i)).to_owned())
                .collect();
            v.sort();
            v
        };
        if stop == [mid] {
            assert_eq!(names(top), ["m1", "m2"]);
            assert_eq!(names(mid), Vec::<String>::new());
        } else {
            assert_eq!(names(top), ["m1/l", "m2/l", "u1", "u2"]);
        }
        assert!(same_behaviour((&ir, top), (&copy, top)), "{stop:?}");
    }
}
