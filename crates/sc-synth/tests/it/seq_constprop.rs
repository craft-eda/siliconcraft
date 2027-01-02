//! `SeqConstprop` (#305, J1): the reset and clock facts, the table notes and the register notes.

#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    clippy::similar_names,
    clippy::too_many_lines,
    reason = "tests; literals read best as a, b, m"
)]

use craft_api::diag::Diagnostic;
use craft_bit::{BModuleId, BitIr, DffSpec, Lit, SetReset};
use craft_db::DpRegionTable;
use craft_kernel::Env;
use craft_pass::{Check, run_pass};
use sc_synth::codes::{SYN0903, SYN0904, SYN0909, SYN0910, SYN0911, SYN0916};
use sc_synth::{BitRefinement, BitSubject, HoldInputs, SeqConstprop};

fn env() -> Env {
    let mut env = Env::default();
    for d in sc_synth::dev_knob_defs() {
        env.knobs.insert(d.name, d.default);
    }
    env.step = "hold".into();
    env.seed = 1;
    env
}

fn inputs(resets: &[(&str, bool)], clock: Option<&str>) -> HoldInputs {
    let mut resets: Vec<(String, bool)> = resets.iter().map(|&(n, h)| (n.to_owned(), h)).collect();
    resets.sort();
    HoldInputs {
        resets,
        clock: clock.map(str::to_owned),
        ..HoldInputs::default()
    }
}

fn run(
    ir: BitIr,
    tops: Vec<BModuleId>,
    kept: Vec<BModuleId>,
    inputs: HoldInputs,
) -> (BitSubject, SeqConstprop) {
    let mut s = BitSubject {
        ir,
        regions: DpRegionTable::default(),
        libs: None,
        tops,
        kept,
    };
    let mut pass = SeqConstprop::new(inputs);
    run_pass(&mut env(), &mut pass, &mut s, &Plain).unwrap();
    (s, pass)
}

fn dff(clk: Lit, d: Lit, async_ctrl: Option<Lit>, sync_ctrl: Option<Lit>) -> DffSpec {
    DffSpec {
        clk,
        d,
        en: None,
        async_ctrl: async_ctrl.map(|l| (l, SetReset::Reset)),
        sync_ctrl: sync_ctrl.map(|l| (l, SetReset::Reset)),
    }
}

/// A child with inputs `r` and `clk` and one flop `q` with the async control `ctl(r)`.
fn child(ir: &mut BitIr, name: &str, ctl: impl Fn(Lit) -> Lit) -> (BModuleId, Lit, Lit) {
    let c = ir.add_module(name);
    let r = ir.add_input(c, "r", 0).unwrap();
    let clk = ir.add_input(c, "clk", 0).unwrap();
    let (_, q) = ir
        .dff(c, dff(clk, Lit::TRUE, Some(ctl(r)), None), "q", None)
        .unwrap();
    ir.add_output(c, "o", 0, q).unwrap();
    (c, r, clk)
}

/// A top with the inputs `clk`, `rst_n` and `x` and its output `o` driven by the instances.
fn top(ir: &mut BitIr) -> (BModuleId, Lit, Lit, Lit) {
    let t = ir.add_module("top");
    let clk = ir.add_input(t, "clk", 0).unwrap();
    let rst = ir.add_input(t, "rst_n", 0).unwrap();
    let x = ir.add_input(t, "x", 0).unwrap();
    (t, clk, rst, x)
}

fn instance(ir: &mut BitIr, t: BModuleId, c: BModuleId, name: &str, r: Lit, clk: Lit) -> Lit {
    ir.inst(t, c, name, &[r, clk]).unwrap().1[0]
}

fn codes(notes: &[Diagnostic]) -> Vec<String> {
    notes.iter().map(|d| d.code().as_str().to_owned()).collect()
}

#[test]
fn facts_go_through_pins_and_complements() {
    let mut ir = BitIr::new();
    let (c, r, clk_c) = child(&mut ir, "c", |r| r);
    let (t, clk, rst, _) = top(&mut ir);
    // The child sees !rst_n: 1 exactly when the active-low reset is active.
    let o = instance(&mut ir, t, c, "u", rst.not(), clk);
    ir.add_output(t, "o", 0, o).unwrap();
    let (s, pass) = run(ir, vec![], vec![], inputs(&[("rst_n", false)], Some("clk")));
    let f = pass.facts.of_lit(&s.ir, c, r);
    let rf = f.reset.unwrap();
    assert!(!rf.inverted && rf.reset == 0 && rf.bit == 0);
    // The complement of the child input is 1 when the reset is inactive.
    assert!(pass.facts.of_lit(&s.ir, c, r.not()).reset.unwrap().inverted);
    let cf = pass.facts.of_lit(&s.ir, c, clk_c).clock.unwrap();
    assert!(!cf.inverted && cf.bit == 0);
    // The top port itself: low reset, so its node is 1 when the reset is inactive.
    assert!(pass.facts.of_lit(&s.ir, t, rst).reset.unwrap().inverted);
    assert!(pass.facts.of_lit(&s.ir, t, clk).clock.is_some());
    // A port that is not listed has no fact, nor has a constant.
    assert!(pass.facts.of_lit(&s.ir, t, Lit::TRUE).is_none());
    // The register is reset by a listed port at its active level: no note.
    assert!(pass.notes().is_empty(), "{:?}", pass.notes());
    assert_eq!(pass.modules.iter().map(|m| m.1.listed).sum::<u32>(), 1);
}

#[test]
fn the_active_level_decides() {
    let mut ir = BitIr::new();
    let (c, _, _) = child(&mut ir, "c", |r| r);
    let (t, clk, rst, _) = top(&mut ir);
    // The child sees rst_n itself: 1 when the active-low reset is inactive.
    let o = instance(&mut ir, t, c, "u", rst, clk);
    ir.add_output(t, "o", 0, o).unwrap();
    let (_, pass) = run(ir, vec![], vec![], inputs(&[("rst_n", false)], None));
    let notes = pass.notes();
    assert_eq!(codes(&notes), ["SYN0904"]);
    assert_eq!(
        notes[0].message,
        "module c: 1 register bits whose reset is not a listed reset port at its active level"
    );
    assert_eq!(*notes[0].code(), SYN0904);
}

#[test]
fn two_instances_with_different_polarity_give_no_fact() {
    let mut ir = BitIr::new();
    let (c, r, _) = child(&mut ir, "c", |r| r);
    let (t, clk, rst, _) = top(&mut ir);
    let a = instance(&mut ir, t, c, "u0", rst.not(), clk);
    let b = instance(&mut ir, t, c, "u1", rst, clk);
    let g = ir.xor(t, a, b, None).unwrap();
    ir.add_output(t, "o", 0, g).unwrap();
    let (s, pass) = run(ir, vec![], vec![], inputs(&[("rst_n", false)], None));
    assert!(pass.facts.of_lit(&s.ir, c, r).reset.is_none());
    assert_eq!(codes(&pass.notes()), ["SYN0904"]);
}

#[test]
fn two_instances_with_the_same_fact_keep_it() {
    let mut ir = BitIr::new();
    let (c, r, _) = child(&mut ir, "c", |r| r);
    let (t, clk, rst, _) = top(&mut ir);
    let a = instance(&mut ir, t, c, "u0", rst.not(), clk);
    let b = instance(&mut ir, t, c, "u1", rst.not(), clk);
    let g = ir.xor(t, a, b, None).unwrap();
    ir.add_output(t, "o", 0, g).unwrap();
    let (s, pass) = run(ir, vec![], vec![], inputs(&[("rst_n", false)], None));
    assert!(pass.facts.of_lit(&s.ir, c, r).reset.is_some());
    assert_eq!(codes(&pass.notes()), [] as [&str; 0]);
}

#[test]
fn an_instance_driven_by_logic_or_another_port_gives_no_fact() {
    let mut ir = BitIr::new();
    let (c, r, _) = child(&mut ir, "c", |r| r);
    let (t, clk, rst, x) = top(&mut ir);
    let a = instance(&mut ir, t, c, "u0", rst.not(), clk);
    let g = ir.and(t, rst, x, None).unwrap();
    let b = instance(&mut ir, t, c, "u1", g, clk);
    let h = ir.xor(t, a, b, None).unwrap();
    ir.add_output(t, "o", 0, h).unwrap();
    let (s, pass) = run(ir, vec![], vec![], inputs(&[("rst_n", false)], None));
    assert!(pass.facts.of_lit(&s.ir, c, r).reset.is_none());
}

#[test]
fn a_kept_module_is_a_root() {
    let mut ir = BitIr::new();
    // leaf(r, clk) is instantiated by the kept module k, k by the top.
    let (leaf, lr, _) = child(&mut ir, "leaf", |r| r);
    let k = ir.add_module("k");
    let kr = ir.add_input(k, "r", 0).unwrap();
    let kclk = ir.add_input(k, "clk", 0).unwrap();
    let (_, kq) = ir
        .dff(k, dff(kclk, Lit::TRUE, Some(kr), None), "kq", None)
        .unwrap();
    let lo = instance(&mut ir, k, leaf, "l", kr, kclk);
    let g = ir.xor(k, lo, kq, None).unwrap();
    ir.add_output(k, "o", 0, g).unwrap();
    let (t, clk, rst, _) = top(&mut ir);
    let o = instance(&mut ir, t, k, "u", rst.not(), clk);
    ir.add_output(t, "o", 0, o).unwrap();
    let want = inputs(&[("rst_n", false)], Some("clk"));
    // Not kept: the fact reaches both.
    let (s, pass) = run(ir.clone(), vec![], vec![], want.clone());
    assert!(pass.facts.of_lit(&s.ir, k, kr).reset.is_some());
    assert!(pass.facts.of_lit(&s.ir, leaf, lr).reset.is_some());
    assert_eq!(codes(&pass.notes()), [] as [&str; 0]);
    // Kept: no fact on its inputs or below, and the registers say why.
    let (s, pass) = run(ir, vec![], vec![k], want);
    assert!(pass.facts.is_kept(k));
    assert!(pass.facts.of_lit(&s.ir, k, kr).reset.is_none());
    assert!(pass.facts.of_lit(&s.ir, k, kclk).clock.is_none());
    assert!(pass.facts.of_lit(&s.ir, leaf, lr).reset.is_none());
    let notes = pass.notes();
    assert_eq!(codes(&notes), ["SYN0910", "SYN0910"]);
    assert_eq!(
        notes[0].message,
        "module leaf: 1 register bits whose reset enters through a kept boundary"
    );
    assert_eq!(notes[1].message.split(':').next().unwrap(), "module k");
    assert_eq!(*notes[0].code(), SYN0910);
}

#[test]
fn a_top_that_is_also_instantiated_is_not_a_root() {
    let mut ir = BitIr::new();
    // `inner` is a top of the elaboration and is instantiated by `outer`, which feeds its
    // port `rst_n` with a signal that is not a listed reset.
    let inner = ir.add_module("inner");
    let irst = ir.add_input(inner, "rst_n", 0).unwrap();
    let iclk = ir.add_input(inner, "clk", 0).unwrap();
    let (_, q) = ir
        .dff(
            inner,
            dff(iclk, Lit::TRUE, Some(irst.not()), None),
            "q",
            None,
        )
        .unwrap();
    ir.add_output(inner, "o", 0, q).unwrap();
    let outer = ir.add_module("outer");
    let x = ir.add_input(outer, "x", 0).unwrap();
    let oclk = ir.add_input(outer, "clk", 0).unwrap();
    let o = ir.inst(outer, inner, "u", &[x, oclk]).unwrap().1[0];
    ir.add_output(outer, "o", 0, o).unwrap();
    let (s, pass) = run(
        ir,
        vec![inner],
        vec![],
        inputs(&[("rst_n", false)], Some("clk")),
    );
    assert!(pass.facts.of_lit(&s.ir, inner, irst).is_none());
    // The clock does reach it, from the root `outer`.
    assert!(pass.facts.of_lit(&s.ir, inner, iclk).clock.is_some());
    let notes = pass.notes();
    assert_eq!(codes(&notes), ["SYN0911", "SYN0904"]);
    assert_eq!(
        notes[0].message,
        "`equiv.resets` names `rst_n`, which the top (outer) has no input port of: no claim comes from it"
    );
    assert_eq!(
        notes[1].message,
        "module inner: 1 register bits whose reset is not a listed reset port at its active level"
    );
}

#[test]
fn the_tables_are_checked_against_the_top() {
    let mut ir = BitIr::new();
    let (t, _, _, x) = top(&mut ir);
    ir.add_output(t, "o", 0, x).unwrap();
    let (_, pass) = run(
        ir.clone(),
        vec![],
        vec![],
        inputs(
            &[("rst_n", false), ("arst", true), ("zrst", true)],
            Some("clock"),
        ),
    );
    let notes = pass.notes();
    assert_eq!(codes(&notes), ["SYN0911", "SYN0911", "SYN0916"]);
    assert_eq!(*notes[0].code(), SYN0911);
    assert!(notes[0].message.contains("`arst`"), "{}", notes[0].message);
    assert!(notes[1].message.contains("`zrst`"));
    assert_eq!(*notes[2].code(), SYN0916);
    assert_eq!(
        notes[2].message,
        "`equiv.clock` names `clock`, which the top (top) has no input port of: no synchronous reset is claimed"
    );
    // An empty table: one note and no claim, no facts.
    let (_, pass) = run(ir, vec![], vec![], inputs(&[], Some("clk")));
    let notes = pass.notes();
    assert_eq!(codes(&notes), ["SYN0903"]);
    assert_eq!(*notes[0].code(), SYN0903);
    assert_eq!(
        notes[0].message,
        "`equiv.resets` is empty: no register is claimed to hold its reset value"
    );
}

#[test]
fn a_reset_from_a_synchroniser_is_counted_apart() {
    let mut ir = BitIr::new();
    let (t, clk, rst, x) = top(&mut ir);
    // s = flop(1) with the async reset rst_n; the second synchroniser stage; the register that
    // the synchronised reset resets.
    let (_, s1) = ir
        .dff(t, dff(clk, Lit::TRUE, Some(rst.not()), None), "s1", None)
        .unwrap();
    let (_, s2) = ir.dff(t, dff(clk, s1, None, None), "s2", None).unwrap();
    let (_, q) = ir
        .dff(t, dff(clk, x, Some(s2.not()), None), "q", None)
        .unwrap();
    let (_, u) = ir.dff(t, dff(clk, x, Some(x), None), "u", None).unwrap();
    let g = ir.xor(t, q, u, None).unwrap();
    ir.add_output(t, "o", 0, g).unwrap();
    let (_, pass) = run(ir, vec![], vec![], inputs(&[("rst_n", false)], Some("clk")));
    let notes = pass.notes();
    // s1 is listed; s2 has no reset; q is from the synchroniser; u is from the plain port x.
    assert_eq!(codes(&notes), ["SYN0904", "SYN0909"]);
    assert_eq!(*notes[1].code(), SYN0909);
    assert_eq!(
        notes[1].message,
        "module top: 1 register bits whose reset comes from a synchroniser flop"
    );
    assert_eq!(
        notes[0].message,
        "module top: 1 register bits whose reset is not a listed reset port at its active level"
    );
}

#[test]
fn a_sync_reset_counts_and_no_or_constant_reset_does_not() {
    let mut ir = BitIr::new();
    let (t, clk, rst, x) = top(&mut ir);
    // Sync control on the listed port: listed. Async that is not listed but sync that is: listed.
    let (_, a) = ir
        .dff(t, dff(clk, x, None, Some(rst.not())), "a", None)
        .unwrap();
    let (_, b) = ir
        .dff(t, dff(clk, x, Some(x), Some(rst.not())), "b", None)
        .unwrap();
    // No reset, and constant resets: no note.
    let (_, c) = ir.dff(t, dff(clk, x, None, None), "c", None).unwrap();
    let (_, d) = ir
        .dff(t, dff(clk, x, Some(Lit::FALSE), None), "d", None)
        .unwrap();
    let gs = [a, b, c, d];
    let mut acc = gs[0];
    for g in &gs[1..] {
        acc = ir.xor(t, acc, *g, None).unwrap();
    }
    ir.add_output(t, "o", 0, acc).unwrap();
    let (_, pass) = run(ir, vec![], vec![], inputs(&[("rst_n", false)], Some("clk")));
    assert!(pass.notes().is_empty(), "{:?}", pass.notes());
    assert_eq!(pass.modules[0].1.listed, 2);
}

#[test]
fn the_pass_changes_nothing_and_the_notes_do_not_depend_on_the_threads() {
    let mut ir = BitIr::new();
    let (t, clk, rst, _) = top(&mut ir);
    let mut acc = Lit::FALSE;
    for k in 0..24u32 {
        let (c, _, _) = child(&mut ir, &format!("c{k}"), |r| {
            if k % 3 == 0 { r.not() } else { r }
        });
        let o = instance(&mut ir, t, c, &format!("u{k}"), rst.not(), clk);
        acc = ir.xor(t, acc, o, None).unwrap();
    }
    ir.add_output(t, "o", 0, acc).unwrap();
    let before = ir.clone();
    let want = inputs(&[("rst_n", false)], Some("clk"));
    let out = craft_kernel::determinism_check(|| {
        let (s, pass) = run(ir.clone(), vec![], vec![], want.clone());
        assert!(s.ir.content_eq(&before));
        pass.notes()
            .iter()
            .map(|d| format!("{} {}", d.code().as_str(), d.message))
            .collect::<Vec<_>>()
    });
    assert_eq!(out.len(), 8);
    assert!(out[0].starts_with("SYN0904 module c0:"), "{out:?}");
}

// ---- J2: the in-module fixpoint ----

use sc_synth::codes::{SYN0905, SYN0906, SYN0907, SYN0908};
use sc_synth::seq_constprop::Val;
use sc_synth::seq_constprop::fixpoint::module_hold;

fn want() -> HoldInputs {
    inputs(&[("rst_n", false)], Some("clk"))
}

/// The claim of the register `q` in module `m`: its reset value, if claimed.
fn claim(pass: &SeqConstprop, s: &BitSubject, m: BModuleId, q: Lit) -> Option<bool> {
    let i = s.ir.modules().iter().position(|&x| x == m).unwrap();
    pass.claims[i]
        .claims
        .iter()
        .find(|c| c.0 == q.node())
        .map(|c| c.1)
}

/// A flop in `t` with `d` and the async reset `rst_n` (low), reset to 0; `d` may name the
/// register itself through a closure that gets its output.
fn async_flop(
    ir: &mut BitIr,
    t: BModuleId,
    clk: Lit,
    rst: Lit,
    name: &str,
    en: Option<Lit>,
    d: impl FnOnce(&mut BitIr, Lit) -> Lit,
) -> Lit {
    let mut spec = dff(clk, Lit::FALSE, Some(rst.not()), None);
    spec.en = en;
    let (seq, q) = ir.dff(t, spec, name, None).unwrap();
    let dl = d(ir, q);
    ir.set_seq_data(seq, dl).unwrap();
    q
}

/// A top that keeps every `qs` alive through an output.
fn observe(ir: &mut BitIr, t: BModuleId, qs: &[Lit]) {
    let mut acc = qs[0];
    for q in &qs[1..] {
        acc = ir.xor(t, acc, *q, None).unwrap();
    }
    ir.add_output(t, "o", 0, acc).unwrap();
}

#[test]
fn async_hold_only_and_and_with_input_and_enable_zero_and_constant_are_claimed() {
    let mut ir = BitIr::new();
    let (t, clk, rst, x) = top(&mut ir);
    let hold = async_flop(&mut ir, t, clk, rst, "hold", None, |_, q| q);
    let anded = async_flop(&mut ir, t, clk, rst, "anded", None, |ir, q| {
        ir.and(t, q, x, None).unwrap()
    });
    let en0 = async_flop(&mut ir, t, clk, rst, "en0", Some(Lit::FALSE), |_, q| {
        q.not()
    });
    let konst = async_flop(&mut ir, t, clk, rst, "konst", None, |_, _| Lit::FALSE);
    observe(&mut ir, t, &[hold, anded, en0, konst]);
    let (s, pass) = run(ir, vec![], vec![], want());
    for q in [hold, anded, en0, konst] {
        assert_eq!(claim(&pass, &s, t, q), Some(false), "{q:?}");
    }
    assert_eq!(pass.claims[0].candidates, 4);
    assert!(pass.notes().is_empty(), "{:?}", pass.notes());
}

#[test]
fn a_set_flop_is_claimed_at_one() {
    let mut ir = BitIr::new();
    let (t, clk, rst, _) = top(&mut ir);
    let mut spec = dff(clk, Lit::TRUE, None, None);
    spec.async_ctrl = Some((rst.not(), SetReset::Set));
    let (_, q) = ir.dff(t, spec, "q", None).unwrap();
    observe(&mut ir, t, &[q]);
    let (s, pass) = run(ir, vec![], vec![], want());
    assert_eq!(claim(&pass, &s, t, q), Some(true));
}

#[test]
fn a_register_that_can_leave_its_reset_value_is_not_claimed() {
    let mut ir = BitIr::new();
    let (t, clk, rst, x) = top(&mut ir);
    let inv = async_flop(&mut ir, t, clk, rst, "inv", None, |_, q| q.not());
    let one = async_flop(&mut ir, t, clk, rst, "one", None, |_, _| Lit::TRUE);
    let free = async_flop(&mut ir, t, clk, rst, "free", None, |_, _| x);
    // The enable is not constant: the data may differ from the held value.
    let en = async_flop(&mut ir, t, clk, rst, "en", Some(x), |_, _| Lit::TRUE);
    // No reset at all.
    let (seq, none) = ir
        .dff(t, dff(clk, Lit::FALSE, None, None), "none", None)
        .unwrap();
    ir.set_seq_data(seq, none).unwrap();
    observe(&mut ir, t, &[inv, one, free, en, none]);
    let (s, pass) = run(ir, vec![], vec![], want());
    for q in [inv, one, free, en, none] {
        assert_eq!(claim(&pass, &s, t, q), None, "{q:?}");
    }
    // The register without a reset is not counted: four candidates.
    assert_eq!(pass.claims[0].candidates, 4);
}

#[test]
fn a_loss_reaches_the_registers_that_read_it() {
    let mut ir = BitIr::new();
    let (t, clk, rst, _) = top(&mut ir);
    // b holds its reset only while a does: b = a, and a flips.
    let (sa, a) = ir
        .dff(t, dff(clk, Lit::FALSE, Some(rst.not()), None), "a", None)
        .unwrap();
    ir.set_seq_data(sa, a.not()).unwrap();
    let b = async_flop(&mut ir, t, clk, rst, "b", None, |_, _| a);
    observe(&mut ir, t, &[a, b]);
    let (s, pass) = run(ir, vec![], vec![], want());
    assert_eq!(claim(&pass, &s, t, a), None);
    assert_eq!(claim(&pass, &s, t, b), None);
}

#[test]
fn a_sync_reset_on_the_top_clock_with_a_safe_cone_is_claimed() {
    let mut ir = BitIr::new();
    let (t, clk, rst, _) = top(&mut ir);
    let (seq, s_q) = ir
        .dff(t, dff(clk, Lit::FALSE, None, Some(rst.not())), "s", None)
        .unwrap();
    ir.set_seq_data(seq, s_q).unwrap();
    // Its value reaches a register that the same reset overrides, and an output.
    let (_, r) = ir
        .dff(t, dff(clk, s_q, None, Some(rst.not())), "r", None)
        .unwrap();
    observe(&mut ir, t, &[s_q, r]);
    let (s, pass) = run(ir, vec![], vec![], want());
    assert_eq!(claim(&pass, &s, t, s_q), Some(false));
    assert!(pass.notes().is_empty(), "{:?}", pass.notes());
}

#[test]
fn a_sync_reset_feeding_an_unreset_register_is_not_claimed() {
    let mut ir = BitIr::new();
    let (t, clk, rst, _) = top(&mut ir);
    let (seq, s_q) = ir
        .dff(t, dff(clk, Lit::FALSE, None, Some(rst.not())), "s", None)
        .unwrap();
    ir.set_seq_data(seq, s_q).unwrap();
    let (_, u) = ir.dff(t, dff(clk, s_q, None, None), "u", None).unwrap();
    observe(&mut ir, t, &[u]);
    let (s, pass) = run(ir, vec![], vec![], want());
    assert_eq!(claim(&pass, &s, t, s_q), None);
    let notes = pass.notes();
    assert_eq!(codes(&notes), ["SYN0906"]);
    assert_eq!(*notes[0].code(), SYN0906);
    assert_eq!(
        notes[0].message,
        "module top: 1 register bits with a synchronous reset whose step-0 cone reaches state or a cell input that step 0 does not override"
    );
}

#[test]
fn the_step_0_cone_follows_gates_and_stops_at_cells_and_instances_and_controls() {
    // Each sink makes the register unsafe when the register's value reaches it through a gate.
    for sink in ["async", "clock", "instance", "latch"] {
        let mut ir = BitIr::new();
        let (t, clk, rst, x) = top(&mut ir);
        let (seq, q) = ir
            .dff(t, dff(clk, Lit::FALSE, None, Some(rst.not())), "q", None)
            .unwrap();
        ir.set_seq_data(seq, q).unwrap();
        let g = ir.and(t, q, x, None).unwrap();
        let out = match sink {
            "async" => ir.dff(t, dff(clk, x, Some(g), None), "u", None).unwrap().1,
            "clock" => ir.dff(t, dff(g, x, None, None), "u", None).unwrap().1,
            "instance" => {
                let (c, _, _) = child(&mut ir, "c", |r| r);
                ir.inst(t, c, "i", &[g, clk]).unwrap().1[0]
            }
            _ => ir.latch(t, g, x, "u", None).unwrap().1,
        };
        observe(&mut ir, t, &[out]);
        let (s, pass) = run(ir, vec![], vec![], want());
        assert_eq!(claim(&pass, &s, t, q), None, "{sink}");
        assert!(
            codes(&pass.notes()).contains(&"SYN0906".to_owned()),
            "{sink}"
        );
    }
}

#[test]
fn a_sync_reset_on_a_gated_clock_or_without_the_clock_port_is_counted() {
    let mut ir = BitIr::new();
    let (t, clk, rst, x) = top(&mut ir);
    let (_, gclk) = ir.clock_gate(t, clk, x, Lit::FALSE, "cg", None).unwrap();
    let (seq, q) = ir
        .dff(t, dff(gclk, Lit::FALSE, None, Some(rst.not())), "q", None)
        .unwrap();
    ir.set_seq_data(seq, q).unwrap();
    observe(&mut ir, t, &[q]);
    let (s, pass) = run(ir.clone(), vec![], vec![], want());
    assert_eq!(claim(&pass, &s, t, q), None);
    let notes = pass.notes();
    assert_eq!(codes(&notes), ["SYN0905"]);
    assert_eq!(*notes[0].code(), SYN0905);
    assert_eq!(
        notes[0].message,
        "module top: 1 register bits with a synchronous reset whose clock is not the top clock port through pins"
    );
    // No `equiv.clock` at all: the same.
    let (_, pass) = run(ir, vec![], vec![], inputs(&[("rst_n", false)], None));
    assert_eq!(codes(&pass.notes()), ["SYN0905"]);
    // An async reset needs no clock fact.
}

#[test]
fn latches_and_clock_gates_that_hold_one_value_are_counted_not_claimed() {
    let mut ir = BitIr::new();
    let (t, clk, _, x) = top(&mut ir);
    let (_, l) = ir.latch(t, x, Lit::FALSE, "l", None).unwrap();
    let (_, l2) = ir.latch(t, x, x, "l2", None).unwrap();
    let (_, g) = ir
        .clock_gate(t, clk, Lit::FALSE, Lit::FALSE, "g", None)
        .unwrap();
    let (_, g2) = ir.clock_gate(t, clk, x, Lit::FALSE, "g2", None).unwrap();
    observe(&mut ir, t, &[l, l2, g, g2]);
    let (_, pass) = run(ir, vec![], vec![], want());
    let notes = pass.notes();
    assert_eq!(codes(&notes), ["SYN0907", "SYN0908"]);
    assert_eq!(*notes[0].code(), SYN0907);
    assert_eq!(*notes[1].code(), SYN0908);
    assert_eq!(
        notes[0].message,
        "module top: 1 latches that hold one value (latches are not claimed)"
    );
    assert_eq!(
        notes[1].message,
        "module top: 1 clock gates that hold one value (clock gates are not claimed)"
    );
    assert_eq!(pass.claims[0].claims, []);
}

#[test]
fn a_node_changes_at_most_twice() {
    let mut ir = BitIr::new();
    let (t, clk, rst, _) = top(&mut ir);
    // q1 holds. g1 = !q1 is 1. q2 reads q3, which flips, so q2 starts at 0 and falls to x.
    let q1 = async_flop(&mut ir, t, clk, rst, "q1", None, |_, q| q);
    let (s2, q2) = ir
        .dff(t, dff(clk, Lit::FALSE, Some(rst.not()), None), "q2", None)
        .unwrap();
    let g = ir.and(t, q2, q1.not(), None).unwrap();
    let q3 = async_flop(&mut ir, t, clk, rst, "q3", None, |_, q| q.not());
    ir.set_seq_data(s2, q3).unwrap();
    observe(&mut ir, t, &[q1, q2, q3, g]);
    let (s, pass) = run(ir, vec![], vec![], want());
    assert_eq!(claim(&pass, &s, t, q1), Some(false));
    assert_eq!(claim(&pass, &s, t, q2), None);
    assert_eq!(claim(&pass, &s, t, q3), None);
    let facts = pass.facts.clone();
    let h = module_hold(&s.ir, &facts, t, true);
    // g was 0 while q2 was 0, then x: unset, 0, x is two changes, never three.
    assert_eq!(h.stats.max_changes, 2);
    assert!(
        h.stats.changes <= 2 * u64::from(h.stats.nodes),
        "{:?}",
        h.stats
    );
}

#[test]
fn the_lattice_reads_unset_as_unknown_not_as_zero() {
    use Val::{One, Unset, X, Zero};
    assert_eq!(Unset.and(Zero), Zero);
    assert_eq!(Zero.and(Unset), Zero);
    assert_eq!(Unset.and(One), Unset);
    assert_eq!(Unset.and(X), Unset);
    assert_eq!(X.and(One), X);
    assert_eq!(Unset.xor(Zero), Unset);
    assert_eq!(Unset.xor(X), Unset);
    assert_eq!(X.xor(One), X);
    assert_eq!(One.xor(One), Zero);
    assert_eq!(Unset.meet(One), One);
    assert_eq!(One.meet(Unset), One);
    assert_eq!(One.meet(Zero), X);
    assert_eq!(Zero.meet(Zero), Zero);
    assert_eq!(X.meet(Zero), X);
    // The merge of the arms: defined only where they agree.
    assert_eq!(Val::mux(X, Zero, Zero), Zero);
    assert_eq!(Val::mux(Unset, Zero, Zero), Zero);
    assert_eq!(Val::mux(X, Zero, One), X);
    assert_eq!(Val::mux(Unset, One, Zero), Unset);
    assert_eq!(Val::mux(X, Unset, Zero), Unset);
    assert_eq!(Val::mux(One, Zero, One), Zero);
    assert_eq!(Val::mux(Zero, Zero, One), One);
    assert_eq!(Val::mux(X, X, X), X);
}

#[test]
fn the_claims_do_not_depend_on_the_threads() {
    let mut ir = BitIr::new();
    let (t, clk, rst, x) = top(&mut ir);
    let mut acc = Lit::FALSE;
    for k in 0..24u32 {
        let c = ir.add_module(&format!("m{k}"));
        let r = ir.add_input(c, "r", 0).unwrap();
        let ck = ir.add_input(c, "clk", 0).unwrap();
        let y = ir.add_input(c, "y", 0).unwrap();
        let mut qs = Vec::new();
        for j in 0..=(k % 4) {
            let (seq, q) = ir
                .dff(
                    c,
                    dff(ck, Lit::FALSE, Some(r), None),
                    &format!("q{j}"),
                    None,
                )
                .unwrap();
            let d = if (j + k) % 2 == 0 { q } else { q.not() };
            let d = ir.and(c, d, y, None).unwrap();
            ir.set_seq_data(seq, d).unwrap();
            qs.push(q);
        }
        let mut o = qs[0];
        for q in &qs[1..] {
            o = ir.xor(c, o, *q, None).unwrap();
        }
        ir.add_output(c, "o", 0, o).unwrap();
        let v = ir
            .inst(t, c, &format!("u{k}"), &[rst.not(), clk, x])
            .unwrap()
            .1[0];
        acc = ir.xor(t, acc, v, None).unwrap();
    }
    ir.add_output(t, "o", 0, acc).unwrap();
    let w = want();
    let out = craft_kernel::determinism_check(|| {
        let (_, pass) = run(ir.clone(), vec![], vec![], w.clone());
        pass.claims
    });
    assert_eq!(out.len(), 25);
    // d = q & y holds; d = !q & y flips.
    let total: usize = out.iter().map(|h| h.claims.len()).sum();
    let want: usize = (0..24u32)
        .map(|k| (0..=k % 4).filter(|j| (j + k) % 2 == 0).count())
        .sum();
    assert_eq!(total, want);
    assert!(total > 0);
}

// ---- J3: the rounds across modules ----

use sc_synth::codes::{SYN0902, SYN0915};
use sc_synth::seq_constprop::PortHyp;

/// `run` with a hook on the pass.
fn run_with(
    ir: BitIr,
    kept: Vec<BModuleId>,
    setup: impl FnOnce(&mut SeqConstprop),
) -> (BitSubject, SeqConstprop) {
    let mut s = BitSubject {
        ir,
        regions: DpRegionTable::default(),
        libs: None,
        tops: vec![],
        kept,
    };
    let mut pass = SeqConstprop::new(want());
    setup(&mut pass);
    run_pass(&mut env(), &mut pass, &mut s, &Plain).unwrap();
    (s, pass)
}

fn hyp(module: BModuleId, output: bool, pin: u32, value: bool) -> PortHyp {
    PortHyp {
        module,
        output,
        pin,
        value,
    }
}

/// A child with inputs `r`, `clk`, `en`: a register `q` with the async reset `r`, the enable
/// `en` and the data `!q`, so it holds only while `en` is 0. Its output `o` is `q`.
fn en_child(ir: &mut BitIr, name: &str) -> (BModuleId, Lit) {
    let c = ir.add_module(name);
    let r = ir.add_input(c, "r", 0).unwrap();
    let clk = ir.add_input(c, "clk", 0).unwrap();
    let en = ir.add_input(c, "en", 0).unwrap();
    let mut spec = dff(clk, Lit::FALSE, Some(r), None);
    spec.en = Some(en);
    let (seq, q) = ir.dff(c, spec, "q", None).unwrap();
    ir.set_seq_data(seq, q.not()).unwrap();
    ir.add_output(c, "o", 0, q).unwrap();
    (c, q)
}

#[test]
fn a_register_in_a_child_holds_because_the_parent_drives_its_enable_0() {
    let mut ir = BitIr::new();
    let (c, q) = en_child(&mut ir, "c");
    let (t, clk, rst, _) = top(&mut ir);
    let o = ir.inst(t, c, "u", &[rst.not(), clk, Lit::FALSE]).unwrap().1[0];
    ir.add_output(t, "o", 0, o).unwrap();
    let (s, pass) = run_with(ir, vec![], |_| {});
    assert_eq!(claim(&pass, &s, c, q), Some(false));
    // The enable pin is 0, and so is the output (pin 0), which the parent reads.
    assert!(
        pass.hyps.contains(&hyp(c, false, 2, false)),
        "{:?}",
        pass.hyps
    );
    assert!(
        pass.hyps.contains(&hyp(c, true, 0, false)),
        "{:?}",
        pass.hyps
    );
    // Not a constant from the top: the reset and clock pins are not hypotheses.
    assert_eq!(pass.hyps.len(), 2, "{:?}", pass.hyps);
    assert!(pass.notes().is_empty(), "{:?}", pass.notes());
}

#[test]
fn a_register_in_a_parent_holds_because_a_child_output_is_constant() {
    let mut ir = BitIr::new();
    // The child's register holds its reset value 0; its output is a constant.
    let c = ir.add_module("c");
    let r = ir.add_input(c, "r", 0).unwrap();
    let ck = ir.add_input(c, "clk", 0).unwrap();
    let (seq, cq) = ir
        .dff(c, dff(ck, Lit::FALSE, Some(r), None), "q", None)
        .unwrap();
    ir.set_seq_data(seq, cq).unwrap();
    ir.add_output(c, "o", 0, cq).unwrap();
    let (t, clk, rst, _) = top(&mut ir);
    let o = ir.inst(t, c, "u", &[rst.not(), clk]).unwrap().1[0];
    // The parent register flips unless the child output enables it.
    let p = async_flop(&mut ir, t, clk, rst, "p", Some(o), |_, q| q.not());
    observe(&mut ir, t, &[p]);
    let (s, pass) = run_with(ir, vec![], |_| {});
    assert_eq!(claim(&pass, &s, c, cq), Some(false));
    assert_eq!(claim(&pass, &s, t, p), Some(false));
    assert!(
        pass.hyps.contains(&hyp(c, true, 0, false)),
        "{:?}",
        pass.hyps
    );
}

#[test]
fn a_loop_across_a_boundary_is_claimed() {
    let mut ir = BitIr::new();
    // A child that passes its input to its output; the parent register reads it back.
    let c = ir.add_module("c");
    let a = ir.add_input(c, "a", 0).unwrap();
    ir.add_output(c, "o", 0, a).unwrap();
    let (t, clk, rst, _) = top(&mut ir);
    let p = async_flop(&mut ir, t, clk, rst, "p", None, |ir, q| {
        ir.inst(t, c, "u", &[q]).unwrap().1[0]
    });
    observe(&mut ir, t, &[p]);
    let (s, pass) = run_with(ir, vec![], |_| {});
    assert_eq!(claim(&pass, &s, t, p), Some(false));
    assert_eq!(pass.hyps, [hyp(c, false, 0, false), hyp(c, true, 0, false)]);
    // Round 1 runs the parent, 2 the child, 3 the parent again, 4 finds nothing.
    assert!(pass.rounds.rounds >= 3, "{:?}", pass.rounds);
    assert_eq!(pass.rounds.dirty[0], 2);
}

#[test]
fn a_shared_module_with_one_constant_and_one_free_enable_is_not_claimed() {
    // Either instance first: the meet does not depend on the order.
    for free_first in [false, true] {
        let mut ir = BitIr::new();
        let (c, q) = en_child(&mut ir, "c");
        let (t, clk, rst, x) = top(&mut ir);
        let (e0, e1) = if free_first {
            (x, Lit::FALSE)
        } else {
            (Lit::FALSE, x)
        };
        let o0 = ir.inst(t, c, "u0", &[rst.not(), clk, e0]).unwrap().1[0];
        let o1 = ir.inst(t, c, "u1", &[rst.not(), clk, e1]).unwrap().1[0];
        observe(&mut ir, t, &[o0, o1]);
        let (s, pass) = run_with(ir, vec![], |_| {});
        assert_eq!(claim(&pass, &s, c, q), None, "{free_first}");
        assert!(pass.hyps.is_empty(), "{:?}", pass.hyps);
        let notes = pass.notes();
        assert_eq!(codes(&notes), ["SYN0902"]);
        assert_eq!(*notes[0].code(), SYN0902);
        assert_eq!(
            notes[0].message,
            "module c: 1 register bits that hold in some instances of this shared module but not in all"
        );
    }
}

#[test]
fn a_shared_module_with_the_same_constant_in_every_instance_is_claimed() {
    let mut ir = BitIr::new();
    let (c, q) = en_child(&mut ir, "c");
    let (t, clk, rst, _) = top(&mut ir);
    let o0 = ir
        .inst(t, c, "u0", &[rst.not(), clk, Lit::FALSE])
        .unwrap()
        .1[0];
    let o1 = ir
        .inst(t, c, "u1", &[rst.not(), clk, Lit::FALSE])
        .unwrap()
        .1[0];
    observe(&mut ir, t, &[o0, o1]);
    let (s, pass) = run_with(ir, vec![], |_| {});
    assert_eq!(claim(&pass, &s, c, q), Some(false));
    assert!(pass.notes().is_empty(), "{:?}", pass.notes());
}

/// A child with the inputs `r`, `clk`: a register `s` with the sync reset `r` that holds,
/// output `o` is `s`.
fn sync_child(ir: &mut BitIr, name: &str) -> (BModuleId, Lit) {
    let c = ir.add_module(name);
    let r = ir.add_input(c, "r", 0).unwrap();
    let ck = ir.add_input(c, "clk", 0).unwrap();
    let (seq, s) = ir
        .dff(c, dff(ck, Lit::FALSE, None, Some(r)), "s", None)
        .unwrap();
    ir.set_seq_data(seq, s).unwrap();
    ir.add_output(c, "o", 0, s).unwrap();
    (c, s)
}

#[test]
fn a_sync_reset_whose_step_0_cone_reaches_an_unreset_register_in_the_parent_is_not_claimed() {
    for reset_parent in [false, true] {
        let mut ir = BitIr::new();
        let (c, s_q) = sync_child(&mut ir, "c");
        let (t, clk, rst, _) = top(&mut ir);
        let o = ir.inst(t, c, "u", &[rst.not(), clk]).unwrap().1[0];
        let u = if reset_parent {
            // The parent register is overridden by the listed reset in step 0: safe.
            async_flop(&mut ir, t, clk, rst, "u", None, |_, _| o)
        } else {
            ir.dff(t, dff(clk, o, None, None), "u", None).unwrap().1
        };
        observe(&mut ir, t, &[u]);
        let (s, pass) = run_with(ir, vec![], |_| {});
        if reset_parent {
            assert_eq!(claim(&pass, &s, c, s_q), Some(false));
            assert!(pass.notes().is_empty(), "{:?}", pass.notes());
        } else {
            assert_eq!(claim(&pass, &s, c, s_q), None);
            let notes = pass.notes();
            assert_eq!(codes(&notes), ["SYN0906"]);
            assert_eq!(*notes[0].code(), SYN0906);
            assert!(notes[0].message.starts_with("module c: 1 register bits"));
        }
    }
}

#[test]
fn a_sync_reset_whose_step_0_cone_reaches_a_sink_in_a_child_is_not_claimed() {
    // The child takes `a` into the data of a register that its input `r` resets (safe), or
    // into the async control of one (not safe), or the child is kept (its pin is not safe).
    for variant in ["safe", "async", "kept"] {
        let mut ir = BitIr::new();
        let c = ir.add_module("c");
        let a = ir.add_input(c, "a", 0).unwrap();
        let r = ir.add_input(c, "r", 0).unwrap();
        let ck = ir.add_input(c, "clk", 0).unwrap();
        let w = if variant == "async" {
            ir.dff(c, dff(ck, Lit::TRUE, Some(a), None), "w", None)
                .unwrap()
                .1
        } else {
            ir.dff(c, dff(ck, a, Some(r), None), "w", None).unwrap().1
        };
        ir.add_output(c, "o", 0, w).unwrap();
        let (t, clk, rst, _) = top(&mut ir);
        let (seq, s_q) = ir
            .dff(t, dff(clk, Lit::FALSE, None, Some(rst.not())), "s", None)
            .unwrap();
        ir.set_seq_data(seq, s_q).unwrap();
        let o = ir.inst(t, c, "u", &[s_q, rst.not(), clk]).unwrap().1[0];
        observe(&mut ir, t, &[o]);
        let kept = if variant == "kept" { vec![c] } else { vec![] };
        let (s, pass) = run_with(ir, kept, |_| {});
        if variant == "safe" {
            assert_eq!(claim(&pass, &s, t, s_q), Some(false), "{variant}");
        } else {
            assert_eq!(claim(&pass, &s, t, s_q), None, "{variant}");
            assert!(
                codes(&pass.notes()).contains(&"SYN0906".to_owned()),
                "{variant}: {:?}",
                pass.notes()
            );
        }
    }
}

#[test]
fn a_kept_module_shows_x_at_its_ports() {
    // The loop of `a_loop_across_a_boundary_is_claimed`, with the child kept: nothing crosses.
    let mut ir = BitIr::new();
    let c = ir.add_module("c");
    let a = ir.add_input(c, "a", 0).unwrap();
    ir.add_output(c, "o", 0, a).unwrap();
    let (t, clk, rst, _) = top(&mut ir);
    let p = async_flop(&mut ir, t, clk, rst, "p", None, |ir, q| {
        ir.inst(t, c, "u", &[q]).unwrap().1[0]
    });
    observe(&mut ir, t, &[p]);
    let (s, pass) = run_with(ir, vec![c], |_| {});
    assert_eq!(claim(&pass, &s, t, p), None);
    assert!(pass.hyps.is_empty(), "{:?}", pass.hyps);
}

#[test]
fn the_round_bound_is_a_fault_and_leaves_the_bit_ir_alone() {
    let build = || {
        let mut ir = BitIr::new();
        let c = ir.add_module("c");
        let a = ir.add_input(c, "a", 0).unwrap();
        ir.add_output(c, "o", 0, a).unwrap();
        let (t, clk, rst, _) = top(&mut ir);
        let p = async_flop(&mut ir, t, clk, rst, "p", None, |ir, q| {
            ir.inst(t, c, "u", &[q]).unwrap().1[0]
        });
        observe(&mut ir, t, &[p]);
        ir
    };
    let ir = build();
    let mut s = BitSubject {
        ir: ir.clone(),
        regions: DpRegionTable::default(),
        libs: None,
        tops: vec![],
        kept: vec![],
    };
    let mut pass = SeqConstprop::new(want());
    pass.round_limit = Some(2);
    let err = run_pass(&mut env(), &mut pass, &mut s, &Plain).unwrap_err();
    assert_eq!(*err.code(), SYN0915);
    assert!(err.message.contains("bound of 2 rounds"), "{}", err.message);
    assert_eq!(
        s.ir.nodes_of(s.ir.modules()[0]),
        ir.nodes_of(ir.modules()[0])
    );
    // The derived bound is enough: this design needs fewer rounds than 2 * port bits + 1.
    let (_, pass) = run_with(build(), vec![], |_| {});
    assert!(
        u64::from(pass.rounds.rounds) <= pass.rounds.bound,
        "{:?}",
        pass.rounds
    );
    assert_eq!(pass.rounds.bound, 2 * pass.rounds.port_bits + 1);
}

#[test]
fn a_port_value_changes_at_most_twice() {
    let mut ir = BitIr::new();
    // The child inverts its input. The parent register reads it back: the input of the child is
    // unset, then 0, then x, and the parent register leaves its claim.
    let c = ir.add_module("c");
    let a = ir.add_input(c, "a", 0).unwrap();
    ir.add_output(c, "o", 0, a.not()).unwrap();
    let (t, clk, rst, _) = top(&mut ir);
    let p = async_flop(&mut ir, t, clk, rst, "p", None, |ir, q| {
        ir.inst(t, c, "u", &[q]).unwrap().1[0]
    });
    observe(&mut ir, t, &[p]);
    let (s, pass) = run_with(ir, vec![], |p| p.measure = true);
    assert_eq!(claim(&pass, &s, t, p), None);
    assert!(pass.hyps.is_empty(), "{:?}", pass.hyps);
    assert_eq!(pass.rounds.max_changes, 2, "{:?}", pass.rounds);
    assert!(pass.rounds.rounds >= 4, "{:?}", pass.rounds);
}

/// Top, two middle instances, each with two instances of the shared enable child.
fn hier() -> (BitIr, BModuleId) {
    let mut ir = BitIr::new();
    let (leaf, _) = en_child(&mut ir, "leaf");
    let mid = ir.add_module("mid");
    let r = ir.add_input(mid, "r", 0).unwrap();
    let ck = ir.add_input(mid, "clk", 0).unwrap();
    let x = ir.add_input(mid, "x", 0).unwrap();
    let a = ir.inst(mid, leaf, "a", &[r, ck, Lit::FALSE]).unwrap().1[0];
    let b = ir.inst(mid, leaf, "b", &[r, ck, x]).unwrap().1[0];
    let o = ir.xor(mid, a, b, None).unwrap();
    ir.add_output(mid, "o", 0, o).unwrap();
    let (t, clk, rst, x) = top(&mut ir);
    let m0 = ir
        .inst(t, mid, "m0", &[rst.not(), clk, Lit::FALSE])
        .unwrap()
        .1[0];
    let m1 = ir.inst(t, mid, "m1", &[rst.not(), clk, x]).unwrap().1[0];
    observe(&mut ir, t, &[m0, m1]);
    (ir, leaf)
}

#[test]
fn the_rounds_do_not_depend_on_the_threads() {
    let (ir, leaf) = hier();
    let out = craft_kernel::determinism_check(|| {
        let (_, pass) = run_with(ir.clone(), vec![], |p| p.measure = true);
        let notes: Vec<String> = pass.notes().iter().map(|d| d.message.clone()).collect();
        (
            pass.claims.clone(),
            pass.hyps
                .iter()
                .map(|h| (h.module.index(), h.output, h.pin, h.value))
                .collect::<Vec<_>>(),
            pass.rounds.clone(),
            notes,
        )
    });
    assert!(
        out.3.iter().any(|n| n.starts_with("module leaf: ")),
        "{:?}",
        out.3
    );
    assert!(out.2.rounds >= 3);
    let _ = leaf;
}

// ---- J4: the prover, the rewrite and the refinement ----

use craft_bit::{BitPortDir, NodeId};
use craft_sat::Budget;
use sc_check::CheckOpts;
use sc_synth::Dce;
use sc_synth::codes::{SYN0122, SYN0912, SYN0914};
use sc_synth::seq_constprop::{HoldRefinement, Hyp};

fn check_opts(conflicts: u64, local: bool) -> CheckOpts {
    CheckOpts {
        sim_words: 2,
        budget: Budget::conflicts(conflicts),
        escalation: 0,
        members: 1,
        local,
        seed: 3,
    }
}

fn subject(ir: BitIr) -> BitSubject {
    BitSubject {
        ir,
        regions: DpRegionTable::default(),
        libs: None,
        tops: vec![],
        kept: vec![],
    }
}

type Hook<'a> = &'a dyn Fn(&mut SeqConstprop);

/// Runs the proving pass with its refinement on `ir`; the subject is restored on an error.
fn prove_run(
    ir: BitIr,
    opts: CheckOpts,
    hook: Hook<'_>,
) -> (BitSubject, SeqConstprop, Result<(), Diagnostic>) {
    let mut s = subject(ir);
    let (mut pass, refinement) = SeqConstprop::proving(want(), opts);
    hook(&mut pass);
    let r = run_pass(&mut env(), &mut pass, &mut s, &refinement).map(|_| ());
    (s, pass, r)
}

fn no_hook(_: &mut SeqConstprop) {}

fn out_driver(ir: &BitIr, m: BModuleId, name: &str) -> Lit {
    ir.ports_of(m)
        .into_iter()
        .map(|p| ir.port_info(p))
        .find(|p| p.dir == BitPortDir::Out && ir.str(p.name) == name)
        .map(|p| Lit::from_raw(p.driver))
        .unwrap()
}

fn messages(pass: &SeqConstprop, code: &str) -> Vec<String> {
    pass.notes()
        .iter()
        .filter(|d| d.code().as_str() == code)
        .map(|d| d.message.clone())
        .collect()
}

#[test]
fn a_loop_through_instance_ports_is_bit0103_with_the_self_checks_off() {
    // The prover needs a Bit IR without a loop: the filter of the verifier runs whatever
    // `run.self_check` says, so the pass reports the loop and does not substitute.
    let mut ir = BitIr::new();
    let w = ir.add_module("w");
    let i = ir.add_input(w, "i", 0).unwrap();
    ir.add_output(w, "o", 0, i).unwrap();
    let (t, clk, rst, _) = top(&mut ir);
    let hold = async_flop(&mut ir, t, clk, rst, "hold", None, |_, q| q);
    let (inst, outs) = ir.inst(t, w, "u", &[Lit::FALSE]).unwrap();
    ir.set_inst_input(inst, 0, outs[0]).unwrap();
    let both = ir.xor(t, hold, outs[0], None).unwrap();
    ir.add_output(t, "o", 0, both).unwrap();
    let mut e = env();
    e.knobs.insert(
        "run.self_check".into(),
        craft_api::knob::KnobValue::Bool(false),
    );
    let mut s = subject(ir);
    let before = s.clone();
    let (mut pass, refinement) = SeqConstprop::proving(want(), check_opts(10_000, true));
    let d = run_pass(&mut e, &mut pass, &mut s, &refinement).unwrap_err();
    assert_eq!(d.code().as_str(), "BIT0103", "{d:?}");
    assert!(s.ir.content_eq(&before.ir));
}

#[test]
fn a_claimed_register_is_replaced_and_its_dead_cone_removed() {
    let mut ir = BitIr::new();
    let (t, clk, rst, x) = top(&mut ir);
    let hold = async_flop(&mut ir, t, clk, rst, "hold", None, |_, q| q);
    let g = ir.and(t, hold, x, None).unwrap();
    ir.add_output(t, "o", 0, g).unwrap();
    let (mut s, pass, r) = prove_run(ir, check_opts(10_000, true), &no_hook);
    r.unwrap();
    // The register output is the constant in its reader, the gate folds, the output is 0.
    assert_eq!(out_driver(&s.ir, t, "o"), Lit::FALSE);
    let m = messages(&pass, "SYN0901");
    assert_eq!(m.len(), 1, "{m:?}");
    assert!(
        m[0].contains(
            "module top: 1 register bits replaced by their reset constant, 1 gates folded"
        ),
        "{m:?}"
    );
    // The register and the gate are dead after Dce.
    assert!(s.ir.is_alive(hold.node()) && s.ir.is_alive(g.node()));
    run_pass(&mut env(), &mut Dce::default(), &mut s, &BitRefinement).unwrap();
    assert!(!s.ir.is_alive(hold.node()) && !s.ir.is_alive(g.node()));
}

#[test]
fn a_claim_in_a_callee_folds_the_caller() {
    let mut ir = BitIr::new();
    let c = ir.add_module("c");
    let r = ir.add_input(c, "r", 0).unwrap();
    let ck = ir.add_input(c, "clk", 0).unwrap();
    let (sq, q) = ir
        .dff(c, dff(ck, Lit::FALSE, Some(r), None), "q", None)
        .unwrap();
    ir.set_seq_data(sq, q).unwrap();
    ir.add_output(c, "o", 0, q).unwrap();
    let (t, clk, rst, x) = top(&mut ir);
    let o = instance(&mut ir, t, c, "u", rst.not(), clk);
    let g = ir.and(t, o, x, None).unwrap();
    ir.add_output(t, "y", 0, g).unwrap();
    let (s, pass, r) = prove_run(ir, check_opts(10_000, true), &no_hook);
    r.unwrap();
    assert_eq!(out_driver(&s.ir, c, "o"), Lit::FALSE);
    assert_eq!(out_driver(&s.ir, t, "y"), Lit::FALSE);
    let m = messages(&pass, "SYN0901");
    assert_eq!(m.len(), 2, "{m:?}");
    assert!(
        m[0].starts_with("module c: 1 register bits replaced"),
        "{m:?}"
    );
    assert!(
        m[1].starts_with("module top: 0 register bits replaced"),
        "{m:?}"
    );
}

/// A top with a register `free` that follows `x` and a register `hold`.
fn wrong_claim_design() -> (BitIr, BModuleId, Lit, Lit, Lit) {
    let mut ir = BitIr::new();
    let (t, clk, rst, x) = top(&mut ir);
    let hold = async_flop(&mut ir, t, clk, rst, "hold", None, |_, q| q);
    let free = async_flop(&mut ir, t, clk, rst, "free", None, |_, _| x);
    let (seq, none) = ir
        .dff(t, dff(clk, Lit::FALSE, None, None), "none", None)
        .unwrap();
    ir.set_seq_data(seq, none).unwrap();
    observe(&mut ir, t, &[hold, free, none]);
    (ir, t, hold, free, none)
}

#[test]
fn a_refuted_claim_is_syn0912_and_the_bit_ir_is_unchanged() {
    let (ir, t, _, free, _) = wrong_claim_design();
    let before = ir.clone();
    let node = free.node();
    let hook = move |p: &mut SeqConstprop| p.extra_claims.push((t, node, false));
    let (s, _, r) = prove_run(ir, check_opts(10_000, true), &hook);
    let e = r.unwrap_err();
    assert_eq!(*e.code(), SYN0912, "{e:?}");
    assert!(e.message.contains("module top"), "{}", e.message);
    assert!(e.message.contains("register free"), "{}", e.message);
    assert!(e.message.contains("is not 0"), "{}", e.message);
    assert!(s.ir.content_eq(&before));
}

#[test]
fn a_register_without_reset_is_never_accepted() {
    let (ir, t, _, _, none) = wrong_claim_design();
    let before = ir.clone();
    let node = none.node();
    let hook = move |p: &mut SeqConstprop| p.extra_claims.push((t, node, false));
    let (s, _, r) = prove_run(ir, check_opts(10_000, true), &hook);
    let e = r.unwrap_err();
    assert_eq!(*e.code(), SYN0912, "{e:?}");
    assert!(
        e.message
            .contains("register none has no reset that is a listed port"),
        "{}",
        e.message
    );
    assert!(s.ir.content_eq(&before));
    // A claim with the wrong reset value fails the base as well.
    let (ir, t, hold, _, _) = wrong_claim_design();
    let node = hold.node();
    let hook = move |p: &mut SeqConstprop| p.extra_claims.push((t, node, true));
    let (_, _, r) = prove_run(ir, check_opts(10_000, true), &hook);
    assert!(r.unwrap_err().message.contains("resets to 0, not to 1"));
}

/// A register `hard` whose next state is 0 by a proof that needs a decision: `(x ^ y) & (x & y)`.
fn hard_design() -> (BitIr, BModuleId, Lit, Lit) {
    let mut ir = BitIr::new();
    let (t, clk, rst, x) = top(&mut ir);
    let y = ir.add_input(t, "y", 0).unwrap();
    let hold = async_flop(&mut ir, t, clk, rst, "hold", None, |_, q| q);
    let hard = async_flop(&mut ir, t, clk, rst, "hard", None, |ir, _| {
        let a = ir.xor(t, x, y, None).unwrap();
        let b = ir.and(t, x, y, None).unwrap();
        ir.and(t, a, b, None).unwrap()
    });
    observe(&mut ir, t, &[hold, hard]);
    (ir, t, hold, hard)
}

/// `hold` and `anded` (which reads `hard` and itself) and `hard`, whose proof needs a decision.
#[test]
fn a_drop_keeps_the_verdict_of_the_items_that_did_not_read_the_dropped_claim() {
    let mut ir = BitIr::new();
    let (t, clk, rst, x) = top(&mut ir);
    let y = ir.add_input(t, "y", 0).unwrap();
    let hold = async_flop(&mut ir, t, clk, rst, "hold", None, |_, q| q);
    let hard = async_flop(&mut ir, t, clk, rst, "hard", None, |ir, _| {
        let a = ir.xor(t, x, y, None).unwrap();
        let b = ir.and(t, x, y, None).unwrap();
        ir.and(t, a, b, None).unwrap()
    });
    let anded = async_flop(&mut ir, t, clk, rst, "anded", None, |ir, q| {
        ir.and(t, q, hard, None).unwrap()
    });
    observe(&mut ir, t, &[hold, hard, anded]);
    let node = hard.node();
    let hook = move |p: &mut SeqConstprop| p.extra_claims.push((t, node, false));
    let (_, pass, r) = prove_run(ir, check_opts(0, false), &hook);
    r.unwrap();
    assert_eq!(messages(&pass, "SYN0913").len(), 1);
    // Round 1: the three claims. Round 2: `hard` is gone. `anded` read it, so it is asked again,
    // and it still holds: the AND with its own value 0 is 0. `hold` did not read `hard`, so it
    // keeps its verdict and no query is run: 4 queries, not 5.
    assert_eq!(pass.proof_rounds, 2);
    assert_eq!(pass.proof_queries, 4);
}

#[test]
fn an_undecided_claim_is_dropped_with_syn0913_and_the_rest_proceeds() {
    let (ir, t, hold, hard) = hard_design();
    let node = hard.node();
    let hook = move |p: &mut SeqConstprop| p.extra_claims.push((t, node, false));
    // No conflict is allowed and nothing reduces the miter first: the decision is open.
    let (s, pass, r) = prove_run(ir.clone(), check_opts(0, false), &hook);
    r.unwrap();
    let m = messages(&pass, "SYN0913");
    assert_eq!(m.len(), 1, "{m:?}");
    assert!(
        m[0].starts_with("module top: 1 claims or hypotheses not decided within 0 conflicts were dropped, and 0 more"),
        "{m:?}"
    );
    // `hold` is replaced by 0 in the xor, which folds to the other operand: the output reads
    // `hard` itself, the register that was dropped.
    assert_eq!(out_driver(&s.ir, t, "o").node(), hard.node());
    assert!(s.ir.is_alive(hold.node()));
    // With a budget the same claim is proved and replaced.
    let (s, pass, r) = prove_run(ir, check_opts(10_000, false), &hook);
    r.unwrap();
    assert_eq!(messages(&pass, "SYN0913"), Vec::<String>::new());
    assert_eq!(out_driver(&s.ir, t, "o"), Lit::FALSE);
}

#[test]
fn a_hypothesis_that_holds_is_used_and_one_that_does_not_is_syn0912() {
    // c(r, clk, y): q holds its reset; o = q ^ y; the parent ties y to 0 at every instance.
    let build = |tie: Option<Lit>| {
        let mut ir = BitIr::new();
        let c = ir.add_module("c");
        let r = ir.add_input(c, "r", 0).unwrap();
        let ck = ir.add_input(c, "clk", 0).unwrap();
        let y = ir.add_input(c, "y", 0).unwrap();
        let (sq, q) = ir
            .dff(c, dff(ck, Lit::FALSE, Some(r), None), "q", None)
            .unwrap();
        // q follows y: it holds its reset value only if y is 0.
        ir.set_seq_data(sq, y).unwrap();
        ir.add_output(c, "o", 0, q).unwrap();
        let (t, clk, rst, x) = top(&mut ir);
        let pin = tie.unwrap_or(x);
        let o = ir.inst(t, c, "u", &[rst.not(), clk, pin]).unwrap().1[0];
        ir.add_output(t, "y", 0, o).unwrap();
        (ir, c, q)
    };
    let hyp = |c| Hyp {
        module: c,
        output: false,
        index: 2,
        value: false,
    };
    // Tied to 0: the hypothesis is proved in the parent, the claim under it.
    let (ir, c, q) = build(Some(Lit::FALSE));
    let node = q.node();
    let hook = move |p: &mut SeqConstprop| {
        p.extra_hyps.push(hyp(c));
        p.extra_claims.push((c, node, false));
    };
    let (s, _, r) = prove_run(ir, check_opts(10_000, true), &hook);
    r.unwrap();
    assert_eq!(out_driver(&s.ir, c, "o"), Lit::FALSE);
    // Driven by an input: refuted in the parent.
    let (ir, c, _) = build(None);
    let before = ir.clone();
    let hook = move |p: &mut SeqConstprop| p.extra_hyps.push(hyp(c));
    let (s, _, r) = prove_run(ir, check_opts(10_000, true), &hook);
    let e = r.unwrap_err();
    assert_eq!(*e.code(), SYN0912, "{e:?}");
    assert!(
        e.message.contains("input bit 2 of c at instance u of top"),
        "{}",
        e.message
    );
    assert!(s.ir.content_eq(&before));
    // A hypothesis on a top is refused before any query.
    let (ir, _, _) = build(Some(Lit::FALSE));
    let t = ir.modules()[1];
    let hook = move |p: &mut SeqConstprop| p.extra_hyps.push(hyp(t));
    let (_, _, r) = prove_run(ir, check_opts(10_000, true), &hook);
    assert!(r.unwrap_err().message.contains("is a top"));
}

#[test]
fn a_constant_async_control_and_a_constant_clock_survive_the_mapper_and_writer() {
    use crate::common::fixture::{libs, match_lib, new_db};
    use craft_kernel::Job;
    use sc_synth::{MapOpts, check_netlist, map_design};
    let mut ir = BitIr::new();
    let (t, clk, rst, x) = top(&mut ir);
    let hold = async_flop(&mut ir, t, clk, rst, "hold", None, |_, q| q);
    // `u` has the claimed register as its asynchronous reset, `k` as its clock.
    let (_, u) = ir.dff(t, dff(clk, x, Some(hold), None), "u", None).unwrap();
    let (_, k) = ir.dff(t, dff(hold, x, None, None), "k", None).unwrap();
    observe(&mut ir, t, &[u, k]);
    let (s, _, r) = prove_run(ir, check_opts(10_000, true), &no_hook);
    r.unwrap();
    // The controls are constants now, and the result is a valid Bit IR (the runner verified it).
    let info = |q: Lit| s.ir.seq_info(s.ir.seq_of(q.node()).unwrap());
    assert_eq!(info(u).async_ctrl.unwrap().0, Lit::FALSE);
    assert_eq!(info(k).clk.unwrap(), Lit::FALSE);
    let mut db = new_db();
    let mut txn = db.begin();
    map_design(&s.ir, match_lib(), libs(), &MapOpts::default(), &mut txn)
        .unwrap_or_else(|d| panic!("{d:#?}"));
    let _ = txn.commit("map");
    let snap = db.snapshot();
    check_netlist(
        &s.ir,
        &snap.design,
        &check_opts(100_000, false),
        &Job::default(),
    )
    .unwrap_or_else(|d| panic!("{d:#?}"));
}

/// A top with a register `hold` that reads `q` (or `x` when `follows_x`) and an output `o`.
fn hold_and(follows_x: bool) -> (BitIr, BModuleId) {
    let mut ir = BitIr::new();
    let (t, clk, rst, x) = top(&mut ir);
    let hold = async_flop(&mut ir, t, clk, rst, "hold", None, |_, q| {
        if follows_x { x } else { q }
    });
    let g = ir.and(t, hold, x, None).unwrap();
    ir.add_output(t, "o", 0, g).unwrap();
    (ir, t)
}

#[test]
fn the_refinement_catches_a_wrong_propagation_and_a_claim_that_is_not_proved_again() {
    let (ir, t) = hold_and(false);
    let before = subject(ir);
    let mut after = before.clone();
    let (mut pass, refinement): (SeqConstprop, HoldRefinement) =
        SeqConstprop::proving(want(), check_opts(10_000, true));
    let proof = craft_pass::Pass::run(&mut pass, &mut after, &mut env()).unwrap();
    refinement
        .check(&before, &after, &proof, &env(), 0)
        .unwrap();
    // A claim that the input refutes is not proved again.
    let (other, _) = hold_and(true);
    let e = refinement
        .check(&subject(other), &after, &proof, &env(), 0)
        .unwrap_err();
    assert_eq!(*e.code(), SYN0914, "{e:?}");
    assert!(e.message.contains("not proved again"), "{}", e.message);
    assert!(e.message.contains("register hold"), "{}", e.message);
    // A wrong folding: the output reads 1 instead of 0.
    let o = after
        .ir
        .ports_of(t)
        .into_iter()
        .find(|&p| after.ir.port_info(p).dir == BitPortDir::Out)
        .unwrap();
    after.ir.set_port_driver(t, o, Lit::TRUE).unwrap();
    let e = refinement
        .check(&before, &after, &proof, &env(), 0)
        .unwrap_err();
    assert_eq!(*e.code(), SYN0914, "{e:?}");
    assert!(
        e.message
            .contains("not the input with the proven registers replaced"),
        "{}",
        e.message
    );
    // The check of the propagation has its own code.
    assert_ne!(*e.code(), SYN0122);
}

#[test]
fn the_result_does_not_depend_on_the_threads() {
    let mut ir = BitIr::new();
    let (t, clk, rst, x) = top(&mut ir);
    let mut acc = Lit::FALSE;
    for k in 0..16u32 {
        let c = ir.add_module(&format!("m{k}"));
        let r = ir.add_input(c, "r", 0).unwrap();
        let ck = ir.add_input(c, "clk", 0).unwrap();
        let y = ir.add_input(c, "y", 0).unwrap();
        let mut o = y;
        for j in 0..=(k % 3) {
            let (seq, q) = ir
                .dff(
                    c,
                    dff(ck, Lit::FALSE, Some(r), None),
                    &format!("q{j}"),
                    None,
                )
                .unwrap();
            let d = if j == 1 {
                ir.and(c, q, y, None).unwrap()
            } else {
                q
            };
            ir.set_seq_data(seq, d).unwrap();
            o = ir.and(c, o, q.not(), None).unwrap();
        }
        ir.add_output(c, "o", 0, o).unwrap();
        let v = ir
            .inst(t, c, &format!("u{k}"), &[rst.not(), clk, x])
            .unwrap()
            .1[0];
        acc = ir.xor(t, acc, v, None).unwrap();
    }
    ir.add_output(t, "o", 0, acc).unwrap();
    let out = craft_kernel::determinism_check(|| {
        let (s, pass, r) = prove_run(ir.clone(), check_opts(10_000, true), &no_hook);
        r.unwrap();
        let mut rows: Vec<String> = pass
            .notes()
            .iter()
            .map(|d| format!("{} {}", d.code().as_str(), d.message))
            .collect();
        for i in 0..s.ir.node_count() {
            let n = NodeId::new(i);
            rows.push(format!(
                "{} {:?} {:?}",
                s.ir.is_alive(n),
                s.ir.node_kind(n),
                s.ir.fanins(n)
            ));
        }
        rows
    });
    assert!(out.iter().any(|r| r.starts_with("SYN0901")), "{out:?}");
}

#[test]
fn the_pass_without_a_budget_changes_nothing() {
    let (ir, _, _, _, _) = wrong_claim_design();
    let before = ir.clone();
    let (s, _) = run(ir, vec![], vec![], want());
    assert!(s.ir.content_eq(&before));
}

#[test]
fn the_prover_copies_a_cone_whose_gate_reads_a_later_node() {
    use sc_synth::seq_constprop::prove::{ProofSet, Prover};
    let mut ir = BitIr::new();
    let (t, clk, rst, x) = top(&mut ir);
    let y = ir.add_input(t, "y", 0).unwrap();
    let z = ir.add_input(t, "z", 0).unwrap();
    // g = x & z, later pointed at w = x & y, which has a higher node ID than g.
    let g = ir.and(t, x, z, None).unwrap();
    let w = ir.and(t, x, y, None).unwrap();
    ir.set_fanin(g.node(), 1, w).unwrap();
    let q = async_flop(&mut ir, t, clk, rst, "q", None, |_, _| g);
    observe(&mut ir, t, &[q]);
    let opts = check_opts(10_000, true);
    let prover = Prover::new(&ir, &want(), (&[], &[]), &opts);
    let set = ProofSet::new(&[(t, q.node(), false)], &[]);
    let e = prover
        .prove(
            set,
            &craft_kernel::Job::default(),
            &mut |s, _| Ok(s.clone()),
        )
        .unwrap_err();
    assert_eq!(*e.code(), SYN0912, "{e:?}");
    assert!(e.message.contains("register q"), "{}", e.message);
}

/// The child has three input bits and one output bit. The input bits are read first, so their
/// count must not stand for the outputs.
#[test]
fn a_hypothesis_on_a_bit_past_the_ports_of_its_direction_is_refused() {
    use sc_synth::seq_constprop::prove::{ProofSet, Prover};
    let mut ir = BitIr::new();
    let (t, _, _, x) = top(&mut ir);
    let c = ir.add_module("child");
    let bits: Vec<Lit> = ["a", "b", "c"]
        .iter()
        .map(|n| ir.add_input(c, n, 0).unwrap())
        .collect();
    let ab = ir.and(c, bits[0], bits[1], None).unwrap();
    let abc = ir.and(c, ab, bits[2], None).unwrap();
    ir.add_output(c, "o", 0, abc).unwrap();
    let o = ir.inst(t, c, "u", &[Lit::FALSE, Lit::FALSE, x]).unwrap().1[0];
    ir.add_output(t, "o", 0, o).unwrap();
    let opts = check_opts(10_000, true);
    let prover = Prover::new(&ir, &want(), (&[], &[]), &opts);
    let hyp = |output, index| Hyp {
        module: c,
        output,
        index,
        value: false,
    };
    let prove = |hyps: &[Hyp]| {
        prover.prove(
            ProofSet::new(&[], hyps),
            &craft_kernel::Job::default(),
            &mut |s, _| Ok(s.clone()),
        )
    };
    prove(&[hyp(false, 0), hyp(false, 1), hyp(true, 0)]).unwrap();
    for (bad, what) in [
        (hyp(true, 1), "output bit 1 of module child"),
        (hyp(false, 3), "input bit 3 of module child"),
    ] {
        let e = prove(&[hyp(false, 0), hyp(false, 1), bad]).unwrap_err();
        assert_eq!(*e.code(), SYN0912, "{e:?}");
        assert!(e.message.contains(what), "{}", e.message);
        assert!(e.message.contains("no such port bit"), "{}", e.message);
    }
}

#[test]
fn a_claim_or_hypothesis_on_a_module_that_does_not_exist_is_refused() {
    use sc_synth::seq_constprop::prove::{ProofSet, Prover};
    let (ir, _, hold, _) = hard_design();
    let opts = check_opts(10_000, true);
    let prover = Prover::new(&ir, &want(), (&[], &[]), &opts);
    let ghost = BModuleId::new(999);
    let job = craft_kernel::Job::default();
    let set = ProofSet::new(&[(ghost, hold.node(), false)], &[]);
    let e = prover
        .prove(set, &job, &mut |s, _| Ok(s.clone()))
        .unwrap_err();
    assert_eq!(*e.code(), SYN0912);
    assert!(e.message.contains("not a live module"), "{}", e.message);
    let h = Hyp {
        module: ghost,
        output: true,
        index: 0,
        value: false,
    };
    let e = prover
        .prove(ProofSet::new(&[], &[h]), &job, &mut |s, _| Ok(s.clone()))
        .unwrap_err();
    assert!(e.message.contains("not a live module"), "{}", e.message);
}

#[test]
fn the_verifier_refuses_a_loop_across_instance_ports() {
    // The prover relies on this: a wire module whose output feeds its own input in the parent.
    let mut ir = BitIr::new();
    let w = ir.add_module("w");
    let i = ir.add_input(w, "i", 0).unwrap();
    ir.add_output(w, "o", 0, i).unwrap();
    let t = ir.add_module("top");
    let (inst, outs) = ir.inst(t, w, "u", &[Lit::FALSE]).unwrap();
    ir.set_inst_input(inst, 0, outs[0]).unwrap();
    ir.add_output(t, "o", 0, outs[0]).unwrap();
    let report = craft_bit::verify(&ir, &DpRegionTable::default());
    assert!(
        report.diags.iter().any(|d| d.code().as_str() == "BIT0103"),
        "{:?}",
        report.diags
    );
}

#[test]
fn a_constant_one_async_control_survives_the_mapper_and_writer() {
    use crate::common::fixture::{libs, match_lib, new_db};
    use sc_synth::{MapOpts, check_netlist, map_design};
    let mut ir = BitIr::new();
    let (t, clk, rst, x) = top(&mut ir);
    let mut spec = dff(clk, Lit::TRUE, None, None);
    spec.async_ctrl = Some((rst.not(), SetReset::Set));
    let (_, one) = ir.dff(t, spec, "one", None).unwrap();
    let (_, u) = ir.dff(t, dff(clk, x, Some(one), None), "u", None).unwrap();
    observe(&mut ir, t, &[one, u]);
    let (s, _, r) = prove_run(ir, check_opts(10_000, true), &no_hook);
    r.unwrap();
    let info = s.ir.seq_info(s.ir.seq_of(u.node()).unwrap());
    assert_eq!(info.async_ctrl.unwrap().0, Lit::TRUE);
    let mut db = new_db();
    let mut txn = db.begin();
    map_design(&s.ir, match_lib(), libs(), &MapOpts::default(), &mut txn)
        .unwrap_or_else(|d| panic!("{d:#?}"));
    let _ = txn.commit("map");
    let snap = db.snapshot();
    check_netlist(
        &s.ir,
        &snap.design,
        &check_opts(100_000, false),
        &craft_kernel::Job::default(),
    )
    .unwrap_or_else(|d| panic!("{d:#?}"));
}

/// `c(r, clk, y)`: `hold` holds its reset, `q` follows `y`; `o = q`, `o2 = hold`. The parent
/// drives `y` with `(x ^ p) & (x & p)`, which is 0 but takes a decision to see.
fn dependent_design() -> (BitIr, BModuleId, Lit, Lit) {
    let mut ir = BitIr::new();
    let c = ir.add_module("c");
    let r = ir.add_input(c, "r", 0).unwrap();
    let ck = ir.add_input(c, "clk", 0).unwrap();
    let y = ir.add_input(c, "y", 0).unwrap();
    let (sh, hold) = ir
        .dff(c, dff(ck, Lit::FALSE, Some(r), None), "hold", None)
        .unwrap();
    ir.set_seq_data(sh, hold).unwrap();
    let (_, q) = ir.dff(c, dff(ck, y, Some(r), None), "q", None).unwrap();
    ir.add_output(c, "o", 0, q).unwrap();
    ir.add_output(c, "o2", 0, hold).unwrap();
    let (t, clk, rst, x) = top(&mut ir);
    let p = ir.add_input(t, "p", 0).unwrap();
    let a = ir.xor(t, x, p, None).unwrap();
    let b = ir.and(t, x, p, None).unwrap();
    let hard = ir.and(t, a, b, None).unwrap();
    let outs = ir.inst(t, c, "u", &[rst.not(), clk, hard]).unwrap().1;
    ir.add_output(t, "o", 0, outs[0]).unwrap();
    ir.add_output(t, "o2", 0, outs[1]).unwrap();
    (ir, c, q, hold)
}

#[test]
fn a_claim_that_rests_on_a_dropped_hypothesis_is_dropped_too() {
    let (ir, c, q, _) = dependent_design();
    let hyp = Hyp {
        module: c,
        output: false,
        index: 2,
        value: false,
    };
    let node = q.node();
    let hook = move |p: &mut SeqConstprop| {
        p.extra_hyps.push(hyp);
        p.extra_claims.push((c, node, false));
    };
    // No conflict is allowed: the hypothesis is not decided in the parent. The claim `q` is
    // proved under it in the first round, and refuted without it in the second.
    let (s, pass, r) = prove_run(ir.clone(), check_opts(0, false), &hook);
    r.unwrap();
    let m = messages(&pass, "SYN0913");
    assert_eq!(m.len(), 1, "{m:?}");
    assert!(
        m[0].contains("module c: 1 claims or hypotheses not decided within 0 conflicts were dropped, and 1 more that rest on them"),
        "{m:?}"
    );
    // `hold` is replaced; `q` and the hypothesis are not.
    assert_eq!(out_driver(&s.ir, c, "o2"), Lit::FALSE);
    assert_eq!(out_driver(&s.ir, c, "o"), q);
    // With a budget the hypothesis and the claim are proved, and both outputs are 0.
    let (s, pass, r) = prove_run(ir, check_opts(10_000, false), &hook);
    r.unwrap();
    assert_eq!(messages(&pass, "SYN0913"), Vec::<String>::new());
    assert_eq!(out_driver(&s.ir, c, "o"), Lit::FALSE);
}

#[test]
fn a_drop_gives_the_same_result_at_any_thread_count() {
    let (ir, c, q, _) = dependent_design();
    let node = q.node();
    let hyp = Hyp {
        module: c,
        output: false,
        index: 2,
        value: false,
    };
    let out = craft_kernel::determinism_check(|| {
        let hook = move |p: &mut SeqConstprop| {
            p.extra_hyps.push(hyp);
            p.extra_claims.push((c, node, false));
        };
        let (s, pass, r) = prove_run(ir.clone(), check_opts(0, false), &hook);
        r.unwrap();
        let mut rows: Vec<String> = pass
            .notes()
            .iter()
            .map(|d| format!("{} {}", d.code().as_str(), d.message))
            .collect();
        for i in 0..s.ir.node_count() {
            let n = NodeId::new(i);
            rows.push(format!(
                "{} {:?} {:?}",
                s.ir.is_alive(n),
                s.ir.node_kind(n),
                s.ir.fanins(n)
            ));
        }
        rows
    });
    assert!(out.iter().any(|r| r.starts_with("SYN0913")), "{out:?}");
}

// ---- J3 and J4 together: the rounds feed the prover ----

/// Runs the proving pass, then `Dce`, and returns the subject.
fn prove_and_remove(ir: BitIr) -> (BitSubject, SeqConstprop) {
    let (mut s, pass, r) = prove_run(ir, check_opts(10_000, true), &no_hook);
    r.unwrap();
    run_pass(&mut env(), &mut Dce::default(), &mut s, &BitRefinement).unwrap();
    (s, pass)
}

#[test]
fn a_child_held_by_the_parents_enable_is_replaced_and_its_cone_removed() {
    let mut ir = BitIr::new();
    let (c, q) = en_child(&mut ir, "c");
    let (t, clk, rst, _) = top(&mut ir);
    let o = ir.inst(t, c, "u", &[rst.not(), clk, Lit::FALSE]).unwrap().1[0];
    ir.add_output(t, "o", 0, o).unwrap();
    let (s, pass) = prove_and_remove(ir);
    assert_eq!(out_driver(&s.ir, c, "o"), Lit::FALSE);
    assert_eq!(out_driver(&s.ir, t, "o"), Lit::FALSE);
    assert!(!s.ir.is_alive(q.node()));
    assert_eq!(messages(&pass, "SYN0912"), Vec::<String>::new());
    assert!(
        messages(&pass, "SYN0901")
            .iter()
            .any(|m| m.starts_with("module c: 1 register bits replaced")),
        "{:?}",
        pass.notes()
    );
}

#[test]
fn a_parent_held_by_a_child_constant_output_is_replaced_and_its_cone_removed() {
    let mut ir = BitIr::new();
    let c = ir.add_module("c");
    let r = ir.add_input(c, "r", 0).unwrap();
    let ck = ir.add_input(c, "clk", 0).unwrap();
    let (seq, cq) = ir
        .dff(c, dff(ck, Lit::FALSE, Some(r), None), "q", None)
        .unwrap();
    ir.set_seq_data(seq, cq).unwrap();
    ir.add_output(c, "o", 0, cq).unwrap();
    let (t, clk, rst, _) = top(&mut ir);
    let o = ir.inst(t, c, "u", &[rst.not(), clk]).unwrap().1[0];
    let p = async_flop(&mut ir, t, clk, rst, "p", Some(o), |_, q| q.not());
    observe(&mut ir, t, &[p]);
    let (s, _) = prove_and_remove(ir);
    assert!(!s.ir.is_alive(p.node()));
    assert!(!s.ir.is_alive(cq.node()));
    assert_eq!(out_driver(&s.ir, t, "o"), Lit::FALSE);
}

#[test]
fn a_loop_across_a_boundary_is_replaced_and_its_cone_removed() {
    let mut ir = BitIr::new();
    let c = ir.add_module("c");
    let a = ir.add_input(c, "a", 0).unwrap();
    ir.add_output(c, "o", 0, a).unwrap();
    let (t, clk, rst, _) = top(&mut ir);
    let p = async_flop(&mut ir, t, clk, rst, "p", None, |ir, q| {
        ir.inst(t, c, "u", &[q]).unwrap().1[0]
    });
    observe(&mut ir, t, &[p]);
    let (s, pass) = prove_and_remove(ir);
    assert!(!s.ir.is_alive(p.node()));
    assert_eq!(messages(&pass, "SYN0912"), Vec::<String>::new());
}

#[test]
fn a_dropped_port_bit_and_a_dropped_register_are_unknown_in_the_rounds_again() {
    use sc_synth::seq_constprop::rounds::{Options, rounds};
    let mut ir = BitIr::new();
    let (c, q) = en_child(&mut ir, "c");
    let (t, clk, rst, _) = top(&mut ir);
    let o = ir.inst(t, c, "u", &[rst.not(), clk, Lit::FALSE]).unwrap().1[0];
    ir.add_output(t, "o", 0, o).unwrap();
    let mut pass = SeqConstprop::new(want());
    let mut s = subject(ir);
    run_pass(&mut env(), &mut pass, &mut s, &Plain).unwrap();
    let facts = pass.facts.clone();
    let all = rounds(&s.ir, &facts, Options::default()).unwrap();
    let held = |r: &sc_synth::seq_constprop::rounds::Rounds| {
        r.claims
            .iter()
            .any(|m| m.module == Some(c) && m.claims.contains(&(q.node(), false)))
    };
    assert!(held(&all));
    // The enable pin (input 2) is unknown: no claim, no hypothesis on it or on the output.
    let fp = [(c, false, 2)];
    let no_en = rounds(
        &s.ir,
        &facts,
        Options {
            forced_ports: &fp,
            ..Options::default()
        },
    )
    .unwrap();
    assert!(!held(&no_en));
    assert!(no_en.hyps.is_empty(), "{:?}", no_en.hyps);
    // The register itself is unknown: no claim, but the enable pin stays a constant.
    let fr = [(c, q.node())];
    let no_q = rounds(
        &s.ir,
        &facts,
        Options {
            forced_regs: &fr,
            ..Options::default()
        },
    )
    .unwrap();
    assert!(!held(&no_q));
    assert!(no_q.hyps.contains(&hyp(c, false, 2, false)));
    assert!(!no_q.hyps.iter().any(|h| h.output));
}

#[test]
fn the_cross_module_proof_does_not_depend_on_the_threads() {
    let mut ir = BitIr::new();
    let (c, _) = en_child(&mut ir, "c");
    let (t, clk, rst, _) = top(&mut ir);
    let o = ir.inst(t, c, "u", &[rst.not(), clk, Lit::FALSE]).unwrap().1[0];
    ir.add_output(t, "o", 0, o).unwrap();
    let out = craft_kernel::determinism_check(|| {
        let (s, pass, r) = prove_run(ir.clone(), check_opts(10_000, true), &no_hook);
        r.unwrap();
        let mut rows: Vec<String> = pass.notes().iter().map(|d| d.message.clone()).collect();
        for i in 0..s.ir.node_count() {
            let n = NodeId::new(i);
            rows.push(format!("{:?} {:?}", s.ir.node_kind(n), s.ir.fanins(n)));
        }
        rows
    });
    assert!(out.iter().any(|r| r.contains("replaced")), "{out:?}");
}

/// The check of a pass that only analysed (no proof): nothing may change.
struct Plain;

impl craft_pass::Check<BitSubject> for Plain {
    type Evidence = Option<sc_synth::ProofSet>;

    fn check(
        &self,
        before: &BitSubject,
        after: &BitSubject,
        _: &Option<sc_synth::ProofSet>,
        env: &Env,
        patterns: u32,
    ) -> Result<Vec<craft_pass::Mismatch>, craft_api::diag::Diagnostic> {
        BitRefinement.check(before, after, &(), env, patterns)
    }
}
