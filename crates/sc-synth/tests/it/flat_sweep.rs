//! The sweep after the inline (`hier.mode = flat`): a register that holds its reset value in one
//! instance of a module and not in another is replaced in the first only, and the flat body
//! behaves as the hierarchy.
#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "tests; literals read best as a, b, m"
)]

use std::collections::HashMap;

use sc_api::knob::Knobs;
use sc_bit::{BInstId, BModuleId, BitIr, BitPortDir, DffSpec, Lit, NodeKind, SetReset};
use sc_check::CheckOpts;
use sc_db::DpRegionTable;
use sc_kernel::Env;
use sc_sat::Budget;
use sc_synth::inline::inline_flat;
use sc_synth::{
    BitRefinement, BitSubject, HoldConstants, HoldInputs, RemoveUnread, SynthKnobs, run_pass,
};

fn env() -> Env {
    let mut env = Env::default();
    for d in SynthKnobs::defs() {
        env.knobs.insert(d.name, d.default);
    }
    env.step = "sweep_flat".into();
    env.seed = 1;
    env
}

/// `leaf(clk, rst_n, en, d)`: `q` (reset 0, enable `en`, data `d`), `p` (reset 0, data `q`),
/// `y = q ^ p`. `top(clk, rst_n, en, x)`: `u1` with `d = 0`, `u2` with `d = x`; both outputs.
/// So `q` and `p` hold 0 in `u1` only, and `p` only once `q` is known (a chain).
fn design() -> (BitIr, BModuleId) {
    design_with(Lit::FALSE)
}

/// [`design`] with `u1.d` tied to `d1`.
fn design_with(d1: Lit) -> (BitIr, BModuleId) {
    let mut ir = BitIr::new();
    let leaf = ir.add_module("leaf");
    let clk = ir.add_input(leaf, "clk", 0).unwrap();
    let rst = ir.add_input(leaf, "rst_n", 0).unwrap();
    let en = ir.add_input(leaf, "en", 0).unwrap();
    let d = ir.add_input(leaf, "d", 0).unwrap();
    let spec = |d, en| DffSpec {
        clk,
        d,
        en,
        async_ctrl: Some((rst.not(), SetReset::Reset)),
        sync_ctrl: None,
    };
    let (_, q) = ir.dff(leaf, spec(d, Some(en)), "q", None).unwrap();
    let (_, p) = ir.dff(leaf, spec(q, None), "p", None).unwrap();
    let y = ir.xor(leaf, q, p, None).unwrap();
    ir.add_output(leaf, "y", 0, y).unwrap();
    let top = ir.add_module("top");
    let clk = ir.add_input(top, "clk", 0).unwrap();
    let rst = ir.add_input(top, "rst_n", 0).unwrap();
    let en = ir.add_input(top, "en", 0).unwrap();
    let x = ir.add_input(top, "x", 0).unwrap();
    let (_, o1) = ir.inst(top, leaf, "u1", &[clk, rst, en, d1]).unwrap();
    let (_, o2) = ir.inst(top, leaf, "u2", &[clk, rst, en, x]).unwrap();
    ir.add_output(top, "y1", 0, o1[0]).unwrap();
    ir.add_output(top, "y2", 0, o2[0]).unwrap();
    (ir, top)
}

/// The hold step and the removal, as `synth.remove_unread` runs them. Returns the subject, the
/// register bits replaced by their reset constant and the register bits removed.
fn sweep(ir: BitIr, tops: Vec<BModuleId>) -> (BitSubject, u32, u32) {
    let mut s = BitSubject {
        ir,
        regions: DpRegionTable::default(),
        libs: None,
        tops,
        kept: vec![],
    };
    let inputs = HoldInputs {
        resets: vec![("rst_n".to_owned(), false)],
        clock: Some("clk".to_owned()),
    };
    let opts = CheckOpts {
        sim_words: 4,
        budget: Budget::conflicts(2000),
        escalation: 0,
        members: 1,
        local: false,
        seed: 7,
    };
    let (mut hold, refinement) = HoldConstants::proving(inputs, opts);
    run_pass(&mut env(), &mut hold, &mut s, &refinement).unwrap();
    let mut rm = RemoveUnread::default();
    run_pass(&mut env(), &mut rm, &mut s, &BitRefinement).unwrap();
    (s, hold.replaced, rm.registers())
}

fn names(ir: &BitIr, m: BModuleId) -> Vec<String> {
    let mut v: Vec<String> = ir
        .nodes_of(m)
        .into_iter()
        .filter(|&n| ir.is_alive(n))
        .filter_map(|n| ir.seq_of(n))
        .map(|s| ir.str(ir.seq_name(s)).to_owned())
        .collect();
    v.sort();
    v
}

fn flat_top(ir: &BitIr) -> BModuleId {
    let m = ir.modules();
    assert_eq!(m.len(), 1);
    m[0]
}

// ---- a reference evaluator that follows the instances: 64 patterns a word ----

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

fn key(path: &str, name: &str) -> String {
    if path.is_empty() {
        name.to_owned()
    } else {
        format!("{path}/{name}")
    }
}

fn force(v: u64, act: u64, sr: SetReset) -> u64 {
    match sr {
        SetReset::Set => v | act,
        SetReset::Reset => v & !act,
    }
}

impl Sim<'_> {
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
                    let st = self
                        .state
                        .get(&key(&o.path, ir.str(ir.seq_name(s))))
                        .copied()
                        .unwrap_or(0);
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
        let path = key(&o.path, ir.str(ir.inst_name(i)));
        let outs = self.run(ir.inst_callee(i), &path, &ins);
        o.insts.insert(i.raw(), outs.clone());
        outs
    }

    fn run(&mut self, module: BModuleId, path: &str, ins: &[u64]) -> Vec<u64> {
        let ir = self.ir;
        let mut o = Occ {
            path: path.to_owned(),
            module,
            memo: HashMap::new(),
            insts: HashMap::new(),
        };
        let (mut k, mut outs) = (0, Vec::new());
        for p in ir.ports_of(module) {
            let info = ir.port_info(p);
            let driver = Lit::from_raw(info.driver);
            if info.dir == BitPortDir::In {
                o.memo.insert(driver.node().raw(), ins[k]);
                k += 1;
            } else {
                outs.push(driver);
            }
        }
        let outs: Vec<u64> = outs.into_iter().map(|l| self.val(&mut o, l)).collect();
        for i in ir.insts_of(module) {
            self.inst(&mut o, i);
        }
        for n in ir.nodes_of(o.module) {
            if !ir.is_alive(n) {
                continue;
            }
            if let Some(s) = ir.seq_of(n) {
                let info = ir.seq_info(s);
                let k = key(&o.path, ir.str(ir.seq_name(s)));
                let st = self.state.get(&k).copied().unwrap_or(0);
                let d = self.val(&mut o, info.data);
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

/// Whether the two designs give the same outputs over the same patterns, cycle by cycle, with
/// the reset low in about one pattern of eight.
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
    for _ in 0..40 {
        let ins = [rnd(), rnd() | rnd() | rnd(), rnd(), rnd()];
        same &= sa.cycle(ta, &ins) == sb.cycle(tb, &ins);
    }
    same
}

#[test]
fn per_module_the_registers_stay_because_one_instance_drives_them() {
    let (ir, top) = design();
    let (s, held, removed) = sweep(ir, vec![top]);
    assert_eq!((held, removed), (0, 0));
    let leaf = s.ir.modules()[0];
    assert_eq!(names(&s.ir, leaf), ["p", "q"]);
}

#[test]
fn after_the_inline_only_the_instance_that_holds_loses_its_registers() {
    let (ir, top) = design();
    let (flat, _) = inline_flat(&ir, top, &[]).unwrap();
    let t = flat_top(&flat);
    assert_eq!(names(&flat, t), ["u1/p", "u1/q", "u2/p", "u2/q"]);
    let (s, held, removed) = sweep(flat, vec![t]);
    // `u1/p` holds only once `u1/q` is known to hold: both go, in one run.
    assert_eq!((held, removed), (2, 2));
    assert_eq!(names(&s.ir, t), ["u2/p", "u2/q"]);
    // The flat body that kept two registers is the hierarchy.
    assert!(same_behaviour((&ir, top), (&s.ir, t)));
}

#[test]
fn the_flat_sweep_is_the_same_at_any_thread_count() {
    let got = sc_kernel::determinism_check(|| {
        let (ir, top) = design();
        let (flat, _) = inline_flat(&ir, top, &[]).unwrap();
        let t = flat_top(&flat);
        let (s, held, removed) = sweep(flat, vec![t]);
        (names(&s.ir, t), held, removed)
    });
    assert_eq!(got.1, 2);
}

#[test]
fn the_comparison_sees_a_flat_body_that_is_not_the_hierarchy() {
    // A control: `u1.d` tied to 1 instead of 0 is another design, and the patterns tell.
    let (ir, top) = design();
    let (other, other_top) = design_with(Lit::TRUE);
    assert!(!same_behaviour((&ir, top), (&other, other_top)));
}
