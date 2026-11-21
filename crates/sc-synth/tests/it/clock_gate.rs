//! The clock gate pass (`synth.clock_gate`): groups by enable literal, classes, notes, the clock
//! trace, determinism. The pass is called directly, as `pass.run`.
#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "tests; literals read best as a, b, e, m"
)]

use std::sync::{Arc, OnceLock};

use sc_api::knob::Knobs;
use sc_bit::{BModuleId, BitIr, DffSpec, Lit, NodeKind, SeqId, SeqInfo, SetReset};
use sc_check::CheckOpts;
use sc_db::DpRegionTable;
use sc_kernel::Env;
use sc_sat::Budget;
use sc_synth::runner::{Subject, run_pass};
use sc_synth::{
    BitSubject, ClockGateOpts, ClockGatePass, ClockGateRefinement, DontUse, GateClass, MatchLib,
    SynthKnobs,
};

use super::common::fixture::{cell, libs, match_lib, pin_index};

pub(crate) fn reproof(conflicts: u64) -> CheckOpts {
    CheckOpts {
        sim_words: 4,
        budget: Budget::conflicts(conflicts),
        escalation: 0,
        members: 1,
        local: false,
        seed: 7,
    }
}

/// An environment with the default knobs, which `run_pass` needs.
pub(crate) fn env() -> Env {
    let mut env = Env::default();
    for d in SynthKnobs::defs() {
        env.knobs.insert(d.name, d.default);
    }
    env
}

/// The library without any clock-gate cell.
fn no_gate_lib() -> &'static MatchLib {
    static M: OnceLock<MatchLib> = OnceLock::new();
    M.get_or_init(|| {
        MatchLib::new(libs(), &DontUse::new(&["*lclkp_*".to_owned()]).unwrap()).unwrap()
    })
}

pub(crate) fn subject(ir: BitIr) -> BitSubject {
    BitSubject {
        ir,
        regions: DpRegionTable::default(),
        libs: Some(Arc::new(libs().clone())),
        tops: vec![],
        kept: vec![],
    }
}

/// The options of a pass test: the sharing by implication is off, so a test sees the groups of
/// the keys only (`clock_gate_share.rs` tests the sharing).
pub(crate) fn opts(min_width: u32) -> ClockGateOpts {
    ClockGateOpts {
        min_width,
        implication: false,
        prove: reproof(1000),
        max_candidates: 8,
        reproof: reproof(1000),
    }
}

fn run_with(
    lib: &'static MatchLib,
    ir: BitIr,
    min_width: u32,
) -> (BitSubject, ClockGatePass<'static>) {
    let mut s = subject(ir);
    let mut pass = ClockGatePass::new(lib, opts(min_width));
    // Every pass test is also a self-check test: the result goes through the refinement.
    let check = ClockGateRefinement::new(pass.record(), reproof(1000));
    run_pass(&mut env(), &mut pass, &mut s, &check).unwrap();
    assert_eq!(check.undecided(), 0);
    let verified = s.verify();
    assert!(verified.is_empty(), "{verified:#?}");
    (s, pass)
}

fn run(ir: BitIr, min_width: u32) -> (BitSubject, ClockGatePass<'static>) {
    run_with(match_lib(), ir, min_width)
}

/// A design with the module `top` and its inputs.
pub(crate) struct Fx {
    pub(crate) ir: BitIr,
    pub(crate) m: BModuleId,
    pub(crate) clk: Lit,
    pub(crate) clk2: Lit,
    pub(crate) e: Lit,
    pub(crate) f: Lit,
    pub(crate) r: Lit,
    pub(crate) x: Lit,
}

pub(crate) fn fx() -> Fx {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let mut input = |n: &str| ir.add_input(m, n, 0).unwrap();
    let (clk, clk2, e, f, r, x) = (
        input("clk"),
        input("clk2"),
        input("e"),
        input("f"),
        input("r"),
        input("x"),
    );
    Fx {
        ir,
        m,
        clk,
        clk2,
        e,
        f,
        r,
        x,
    }
}

impl Fx {
    pub(crate) fn flop(&mut self, name: &str, clk: Lit, en: Option<Lit>) -> SeqId {
        self.flop_with(name, clk, en, None)
    }

    pub(crate) fn flop_with(
        &mut self,
        name: &str,
        clk: Lit,
        en: Option<Lit>,
        sync_ctrl: Option<(Lit, SetReset)>,
    ) -> SeqId {
        let spec = DffSpec {
            clk,
            d: self.x,
            en,
            async_ctrl: None,
            sync_ctrl,
        };
        self.ir.dff(self.m, spec, name, None).unwrap().0
    }

    /// `n` flops `<base>[0]` .. `<base>[n-1]` on `clk` with enable `en`.
    pub(crate) fn bus(&mut self, base: &str, n: u32, clk: Lit, en: Option<Lit>) {
        for i in 0..n {
            self.flop(&format!("{base}[{i}]"), clk, en);
        }
    }
}

pub(crate) fn seq_by_name(ir: &BitIr, m: BModuleId, name: &str) -> SeqId {
    ir.nodes_of(m)
        .into_iter()
        .filter_map(|n| ir.seq_of(n))
        .find(|&s| ir.str(ir.seq_name(s)) == name)
        .unwrap_or_else(|| panic!("no element {name}"))
}

pub(crate) fn by_name(ir: &BitIr, m: BModuleId, name: &str) -> SeqInfo {
    let found = ir
        .nodes_of(m)
        .into_iter()
        .filter_map(|n| ir.seq_of(n))
        .find(|&s| ir.str(ir.seq_name(s)) == name);
    ir.seq_info(found.unwrap_or_else(|| panic!("no element {name}")))
}

/// The clock gates of module `m`: name and info, in node order.
pub(crate) fn gates(ir: &BitIr, m: BModuleId) -> Vec<(String, SeqInfo)> {
    ir.nodes_of(m)
        .into_iter()
        .filter(|&n| ir.node_kind(n) == NodeKind::ClockGate)
        .filter_map(|n| ir.seq_of(n))
        .map(|s| (ir.str(ir.seq_name(s)).to_owned(), ir.seq_info(s)))
        .collect()
}

pub(crate) fn out(info: &SeqInfo) -> Lit {
    Lit::new(info.node, false)
}

fn notes(pass: &ClockGatePass<'_>) -> Vec<(String, String)> {
    pass.notes()
        .iter()
        .map(|d| (d.code().as_str().to_owned(), d.message.clone()))
        .collect()
}

fn note_of_notes(all: &[(String, String)], code: &str) -> Vec<String> {
    all.iter()
        .filter(|(c, _)| c == code)
        .map(|(_, m)| m.clone())
        .collect()
}

fn note_of(pass: &ClockGatePass<'_>, code: &str) -> Vec<String> {
    notes(pass)
        .into_iter()
        .filter(|(c, _)| c == code)
        .map(|(_, m)| m)
        .collect()
}

#[test]
fn registers_that_share_an_enable_share_one_gate() {
    let mut d = fx();
    let (clk, e) = (d.clk, d.e);
    d.bus("a", 4, clk, Some(e));
    d.bus("b", 1, clk, Some(e));
    let m = d.m;
    let (s, pass) = run(d.ir, 3);
    assert_eq!(pass.report.gates, 1);
    assert_eq!(pass.report.gated_bits, 5);
    assert_eq!(pass.report.groups, 1);
    let g = gates(&s.ir, m);
    assert_eq!(g.len(), 1);
    assert_eq!(g[0].0, "clock_gate_0");
    assert_eq!(g[0].1.clk, Some(clk));
    assert_eq!(g[0].1.en, Some(e));
    assert_eq!(g[0].1.data, Lit::FALSE);
    for n in ["a[0]", "a[1]", "a[2]", "a[3]", "b[0]"] {
        let i = by_name(&s.ir, m, n);
        assert_eq!(i.clk, Some(out(&g[0].1)), "{n}");
        assert_eq!(i.en, None, "{n}");
    }
    assert_eq!(
        note_of(&pass, "SYN1201"),
        [
            "module top: 5 register bits share 1 new clock gates by their enable (a[0], a[1], a[2], a[3], b[0])"
        ]
    );
    assert_eq!(pass.report.mean_bits_per_gate().to_bits(), 5.0f64.to_bits());
}

#[test]
fn a_group_below_the_width_stays_ungated_with_its_class() {
    let mut d = fx();
    let (clk, f) = (d.clk, d.f);
    d.bus("c", 2, clk, Some(f));
    let before = d.ir.clone();
    let (s, pass) = run(d.ir, 3);
    assert_eq!(pass.report.gates, 0);
    assert!(s.ir.content_eq(&before));
    assert_eq!(
        note_of(&pass, "SYN1204"),
        ["module top: 2 register bits are in groups below 3 bits and get no new gate (c[0], c[1])"]
    );
    assert_eq!(pass.report.total(GateClass::BelowWidth), 2);
    assert_eq!(pass.report.mean_bits_per_gate().to_bits(), 0.0f64.to_bits());
}

#[test]
fn literal_and_complement_are_two_groups() {
    let mut d = fx();
    let (clk, e) = (d.clk, d.e);
    d.bus("p", 3, clk, Some(e));
    d.bus("q", 3, clk, Some(e.not()));
    let m = d.m;
    let (s, pass) = run(d.ir, 3);
    assert_eq!(pass.report.gates, 2);
    let mut enables: Vec<Lit> = gates(&s.ir, m).iter().filter_map(|g| g.1.en).collect();
    enables.sort();
    assert_eq!(enables, [e, e.not()]);
}

#[test]
fn registers_on_two_clocks_get_two_gates() {
    let mut d = fx();
    let (clk, clk2, e) = (d.clk, d.clk2, d.e);
    d.bus("p", 3, clk, Some(e));
    d.bus("q", 3, clk2, Some(e));
    let m = d.m;
    let (s, pass) = run(d.ir, 3);
    assert_eq!(pass.report.gates, 2);
    let mut clocks: Vec<Lit> = gates(&s.ir, m).iter().filter_map(|g| g.1.clk).collect();
    clocks.sort();
    assert_eq!(clocks, [clk, clk2]);
}

#[test]
fn registers_without_an_enable_are_counted() {
    let mut d = fx();
    let clk = d.clk;
    d.flop("n0", clk, None);
    d.flop("n1", clk, Some(Lit::TRUE));
    let (_, pass) = run(d.ir, 1);
    assert_eq!(pass.report.total(GateClass::NoEnable), 2);
    assert_eq!(
        note_of(&pass, "SYN1203"),
        ["module top: 2 register bits have no enable, so no gate stops their clock (n0, n1)"]
    );
}

#[test]
fn a_constant_zero_enable_is_no_enable() {
    let mut d = fx();
    let clk = d.clk;
    d.flop("z", clk, Some(Lit::FALSE));
    let (_, pass) = run(d.ir, 1);
    assert_eq!(pass.report.total(GateClass::NoEnable), 1);
    assert_eq!(pass.report.gates, 0);
}

#[test]
fn a_falling_edge_register_is_counted() {
    let mut d = fx();
    let (clk, e) = (d.clk, d.e);
    d.flop("fall", clk.not(), Some(e));
    let (_, pass) = run(d.ir, 1);
    assert_eq!(pass.report.total(GateClass::FallingEdge), 1);
    assert_eq!(pass.report.gates, 0);
    assert_eq!(
        note_of(&pass, "SYN1207"),
        [
            "module top: 1 register bits are on a falling or inverted clock, and the pass gates rising-edge flops only (fall)"
        ]
    );
}

#[test]
fn a_clock_from_logic_is_not_traced() {
    let mut d = fx();
    let (clk, x, e) = (d.clk, d.x, d.e);
    let derived = d.ir.and(d.m, clk, x, None).unwrap();
    d.flop("logic", derived, Some(e));
    let (_, pass) = run(d.ir, 1);
    assert_eq!(pass.report.total(GateClass::ClockNotTraced), 1);
    assert_eq!(
        note_of(&pass, "SYN1208"),
        [
            "module top: 1 register bits have a clock that is not traced to a module input through clock gates (logic)"
        ]
    );
}

#[test]
fn a_latch_is_counted() {
    let mut d = fx();
    let (e, x) = (d.e, d.x);
    d.ir.latch(d.m, e, x, "lat", None).unwrap();
    let (_, pass) = run(d.ir, 1);
    assert_eq!(pass.report.total(GateClass::Latch), 1);
    assert_eq!(
        note_of(&pass, "SYN1209"),
        ["module top: 1 latch bits are not gated: the pass gates flops only (lat)"]
    );
}

#[test]
fn without_a_gate_cell_every_register_is_in_one_class() {
    let mut d = fx();
    let (clk, e, x) = (d.clk, d.e, d.x);
    d.bus("a", 5, clk, Some(e));
    d.ir.latch(d.m, e, x, "lat", None).unwrap();
    let before = d.ir.clone();
    let (s, pass) = run_with(no_gate_lib(), d.ir, 1);
    assert!(s.ir.content_eq(&before));
    assert_eq!(pass.report.total(GateClass::NoLibraryGate), 6);
    assert_eq!(pass.report.gates, 0);
    assert_eq!(
        notes(&pass),
        [(
            "SYN1210".to_owned(),
            "the libraries have no usable latch-based clock-gate cell for rising-edge registers, so none of the 6 register bits is gated"
                .to_owned()
        )]
    );
    assert_eq!(pass.record().lock().unwrap().takes.len(), 0);
}

#[test]
fn registers_behind_an_rtl_gate_in_latch_form_get_a_chain_of_two() {
    let mut d = fx();
    let (clk, e, f, m) = (d.clk, d.e, d.f, d.m);
    let (_, q) = d.ir.latch(m, clk.not(), f, "cg_lat", None).unwrap();
    let g = d.ir.and(m, clk, q, None).unwrap();
    d.bus("r", 3, g, Some(e));
    let (s, pass) = run(d.ir, 3);
    assert_eq!(pass.report.rtl_gates_taken, 1);
    assert_eq!(pass.record().lock().unwrap().takes.len(), 1);
    let gs = gates(&s.ir, m);
    let names: Vec<&str> = gs.iter().map(|g| g.0.as_str()).collect();
    assert_eq!(names, ["cg_lat", "clock_gate_0"]);
    assert_eq!(gs[0].1.clk, Some(clk));
    assert_eq!(gs[0].1.en, Some(f));
    assert_eq!(gs[1].1.clk, Some(out(&gs[0].1)));
    assert_eq!(gs[1].1.en, Some(e));
    assert_eq!(by_name(&s.ir, m, "r[0]").clk, Some(out(&gs[1].1)));
    assert_eq!(pass.report.total(GateClass::Grouped), 3);
}

#[test]
fn registers_behind_a_library_gate_cell_are_gated_per_chain() {
    let mut d = fx();
    let (clk, e, f, m) = (d.clk, d.e, d.f, d.m);
    let icg = cell("dlclkp_1");
    let (_, outs) =
        d.ir.fixed_cell(
            m,
            icg,
            "u_icg",
            &[(pin_index(icg, "GATE"), f), (pin_index(icg, "CLK"), clk)],
            &[pin_index(icg, "GCLK")],
            None,
        )
        .unwrap();
    d.bus("g", 3, outs[0], Some(e));
    let tie = cell("conb_1");
    let (_, tied) =
        d.ir.fixed_cell(m, tie, "u_tie", &[], &[pin_index(tie, "HI")], None)
            .unwrap();
    d.bus("t", 3, tied[0], Some(e));
    let (s, pass) = run(d.ir, 3);
    assert_eq!(pass.report.gates, 1);
    let gs = gates(&s.ir, m);
    assert_eq!(gs[0].1.clk, Some(outs[0]));
    assert_eq!(pass.report.total(GateClass::ClockNotTraced), 3);
    assert_eq!(pass.report.total(GateClass::Grouped), 3);
}

#[test]
fn a_reset_that_wins_over_the_enable_is_ored_into_the_gate_enable() {
    let mut d = fx();
    let (clk, e, r, m) = (d.clk, d.e, d.r, d.m);
    for i in 0..3 {
        d.flop_with(&format!("s[{i}]"), clk, Some(e), Some((r, SetReset::Reset)));
    }
    let (s, pass) = run(d.ir, 3);
    let record = pass.record();
    let record = record.lock().unwrap();
    let ors = record
        .ops
        .iter()
        .filter(|o| matches!(o, sc_synth::GateOp::Or { .. }))
        .count();
    assert_eq!(ors, 1);
    let gs = gates(&s.ir, m);
    let en = gs[0].1.en.unwrap();
    // `e | r` is the complement of the AND of the complements.
    assert!(en.is_compl());
    assert_eq!(s.ir.node_kind(en.node()), NodeKind::And);
    let mut fanins = s.ir.fanins(en.node());
    fanins.sort();
    let mut want = [e.not(), r.not()];
    want.sort();
    assert_eq!(fanins, want);
    for i in 0..3 {
        let f = by_name(&s.ir, m, &format!("s[{i}]"));
        assert_eq!(f.sync_ctrl, Some((r, SetReset::Reset)));
        assert_eq!(f.en, None);
        assert_eq!(f.clk, Some(out(&gs[0].1)));
    }
}

#[test]
fn a_reset_under_the_enable_is_left_out_of_the_key() {
    let mut d = fx();
    let (clk, e, r, m) = (d.clk, d.e, d.r, d.m);
    let under = d.ir.and(m, r, e, None).unwrap();
    for i in 0..3 {
        d.flop_with(
            &format!("u[{i}]"),
            clk,
            Some(e),
            Some((under, SetReset::Reset)),
        );
    }
    let (s, pass) = run(d.ir, 3);
    let record = pass.record();
    assert!(
        !record
            .lock()
            .unwrap()
            .ops
            .iter()
            .any(|o| matches!(o, sc_synth::GateOp::Or { .. }))
    );
    let gs = gates(&s.ir, m);
    assert_eq!(gs[0].1.en, Some(e));
    assert_eq!(
        by_name(&s.ir, m, "u[0]").sync_ctrl,
        Some((under, SetReset::Reset))
    );
}

#[test]
fn a_new_gate_name_that_is_taken_gets_an_underscore() {
    let mut d = fx();
    let (clk, e, m) = (d.clk, d.e, d.m);
    d.flop("clock_gate_0", clk, None);
    d.bus("a", 3, clk, Some(e));
    let (s, _) = run(d.ir, 3);
    let names: Vec<String> = gates(&s.ir, m).into_iter().map(|g| g.0).collect();
    assert_eq!(names, ["clock_gate_0_"]);
}

#[test]
fn each_module_gets_its_own_gates_and_notes() {
    let mut d = fx();
    let (clk, e) = (d.clk, d.e);
    d.bus("t", 3, clk, Some(e));
    let sub = d.ir.add_module("sub");
    let sclk = d.ir.add_input(sub, "clk", 0).unwrap();
    let se = d.ir.add_input(sub, "e", 0).unwrap();
    let sx = d.ir.add_input(sub, "x", 0).unwrap();
    for i in 0..3 {
        let spec = DffSpec {
            clk: sclk,
            d: sx,
            en: Some(se),
            async_ctrl: None,
            sync_ctrl: None,
        };
        d.ir.dff(sub, spec, &format!("s[{i}]"), None).unwrap();
    }
    let top = d.m;
    let (s, pass) = run(d.ir, 3);
    assert_eq!(pass.report.gates, 2);
    assert_eq!(gates(&s.ir, top).len(), 1);
    assert_eq!(gates(&s.ir, sub).len(), 1);
    assert_eq!(
        note_of(&pass, "SYN1201"),
        [
            "module top: 3 register bits share 1 new clock gates by their enable (t[0], t[1], t[2])",
            "module sub: 3 register bits share 1 new clock gates by their enable (s[0], s[1], s[2])"
        ]
    );
}

#[test]
fn every_register_bit_is_in_exactly_one_class() {
    let mut d = fx();
    let (clk, clk2, e, f, x, m) = (d.clk, d.clk2, d.e, d.f, d.x, d.m);
    d.bus("g", 4, clk, Some(e));
    d.bus("g2", 2, clk, Some(f));
    d.bus("g3", 6, clk2, Some(f));
    d.flop("n0", clk, None);
    d.flop("fall", clk.not(), Some(e));
    let derived = d.ir.and(m, clk, x, None).unwrap();
    d.flop("logic", derived, Some(e));
    d.ir.latch(m, e, x, "lat", None).unwrap();
    let live =
        d.ir.nodes_of(m)
            .into_iter()
            .filter(|&n| matches!(d.ir.node_kind(n), NodeKind::Dff | NodeKind::Latch))
            .count() as u64;
    let (_, pass) = run(d.ir, 3);
    let sum: u64 = pass
        .report
        .classes
        .iter()
        .flat_map(|(_, c)| c.values())
        .map(|c| c.bits)
        .sum();
    assert_eq!(sum, live);
    assert_eq!(pass.report.total(GateClass::Grouped), 10);
    assert_eq!(pass.report.total(GateClass::BelowWidth), 2);
}

#[test]
fn the_result_is_the_same_at_any_thread_count() {
    let build = || {
        let mut d = fx();
        let clk = d.clk;
        for g in 0..300 {
            let en = d.ir.add_input(d.m, &format!("en{g}"), 0).unwrap();
            for i in 0..30 {
                d.flop(&format!("r{g}_{i}"), clk, Some(en));
            }
        }
        d.ir
    };
    let one = |threads: usize| {
        let ir = build();
        sc_kernel::pool(threads).unwrap().install(|| {
            let (s, pass) = run(ir, 3);
            (s.ir, pass.report.clone(), notes(&pass))
        })
    };
    let first = one(1);
    assert_eq!(first.1.gates, 300);
    assert_eq!(first.1.gated_bits, 9000);
    // More than five names end in `, ...`.
    assert_eq!(
        note_of_notes(&first.2, "SYN1201"),
        [
            "module top: 9000 register bits share 300 new clock gates by their enable (r0_0, r0_1, r0_2, r0_3, r0_4, ...)"
        ]
    );
    for threads in [2, 8] {
        let again = one(threads);
        assert!(first.0.content_eq(&again.0), "{threads} threads");
        assert_eq!(first.1, again.1, "{threads} threads");
        assert_eq!(first.2, again.2, "{threads} threads");
    }
}

#[test]
fn the_pass_raises_no_take_note_and_counts_the_refused_latch() {
    let mut d = fx();
    let (clk, e, f, m) = (d.clk, d.e, d.f, d.m);
    let (_, q) = d.ir.latch(m, clk.not(), f, "cg_lat", None).unwrap();
    let g = d.ir.and(m, clk, q, None).unwrap();
    d.ir.add_output(m, "lq", 0, q).unwrap();
    d.bus("r", 3, g, Some(e));
    let (_, pass) = run(d.ir, 3);
    // The notes of the take are the map's; the latch is counted and named in its class.
    assert_eq!(note_of(&pass, "SYN0419"), Vec::<String>::new());
    assert_eq!(
        note_of(&pass, "SYN1209"),
        ["module top: 1 latch bits are not gated: the pass gates flops only (cg_lat)"]
    );
    assert_eq!(pass.report.rtl_gates_taken, 0);
}

/// The gate of a reset `r` that acts as `ctl` while the enable is `e`: the gate enable must be
/// `e | r` for every control that does not imply `e`.
fn reset_gate(make: impl FnOnce(&mut BitIr, BModuleId, Lit, Lit) -> Lit) {
    let mut d = fx();
    let (clk, e, r, m) = (d.clk, d.e, d.r, d.m);
    let ctl = make(&mut d.ir, m, r, e);
    for i in 0..3 {
        d.flop_with(
            &format!("s[{i}]"),
            clk,
            Some(e),
            Some((ctl, SetReset::Reset)),
        );
    }
    let (s, pass) = run(d.ir, 3);
    let ors = pass
        .record()
        .lock()
        .unwrap()
        .ops
        .iter()
        .filter(|o| matches!(o, sc_synth::GateOp::Or { .. }))
        .count();
    assert_eq!(ors, 1);
    let en = gates(&s.ir, m)[0].1.en.unwrap();
    assert!(en.is_compl());
    assert_eq!(s.ir.node_kind(en.node()), NodeKind::And);
    let mut fanins = s.ir.fanins(en.node());
    fanins.sort();
    let mut want = [e.not(), ctl.not()];
    want.sort();
    assert_eq!(fanins, want);
}

#[test]
fn a_reset_with_the_complement_of_the_enable_is_ored() {
    reset_gate(|ir, m, r, e| ir.and(m, r, e.not(), None).unwrap());
}

#[test]
fn a_complemented_and_reset_is_ored() {
    reset_gate(|ir, m, r, e| ir.and(m, r, e, None).unwrap().not());
}

fn cell_chain(cells: &[(&str, &str, &str)], flops: u32) -> (Fx, Lit) {
    let mut d = fx();
    let (m, e) = (d.m, d.e);
    let mut at = d.clk;
    for (i, (name, a, y)) in cells.iter().enumerate() {
        let c = cell(name);
        let (_, outs) =
            d.ir.fixed_cell(
                m,
                c,
                &format!("u{i}"),
                &[(pin_index(c, a), at)],
                &[pin_index(c, y)],
                None,
            )
            .unwrap();
        at = outs[0];
    }
    d.bus("b", flops, at, Some(e));
    (d, at)
}

#[test]
fn a_clock_through_a_buffer_is_traced() {
    let (d, buffered) = cell_chain(&[("buf_1", "A", "X")], 3);
    let m = d.m;
    let (s, pass) = run(d.ir, 3);
    assert_eq!(pass.report.gates, 1);
    assert_eq!(gates(&s.ir, m)[0].1.clk, Some(buffered));
}

#[test]
fn a_clock_through_an_inverter_is_a_falling_edge() {
    let (d, _) = cell_chain(&[("inv_1", "A", "Y")], 1);
    let (_, pass) = run(d.ir, 1);
    assert_eq!(pass.report.gates, 0);
    assert_eq!(
        note_of(&pass, "SYN1207"),
        [
            "module top: 1 register bits are on a falling or inverted clock, and the pass gates rising-edge flops only (b[0])"
        ]
    );
}

#[test]
fn two_inverters_are_the_rising_edge_again() {
    let (d, twice) = cell_chain(&[("inv_1", "A", "Y"), ("inv_1", "A", "Y")], 3);
    let m = d.m;
    let (s, pass) = run(d.ir, 3);
    assert_eq!(pass.report.gates, 1);
    assert_eq!(gates(&s.ir, m)[0].1.clk, Some(twice));
}

#[test]
fn a_complemented_inverter_output_is_the_rising_edge() {
    let mut d = fx();
    let (m, e, clk) = (d.m, d.e, d.clk);
    let c = cell("inv_1");
    let (_, outs) =
        d.ir.fixed_cell(
            m,
            c,
            "u0",
            &[(pin_index(c, "A"), clk)],
            &[pin_index(c, "Y")],
            None,
        )
        .unwrap();
    d.bus("b", 3, outs[0].not(), Some(e));
    let (s, pass) = run(d.ir, 3);
    assert_eq!(pass.report.gates, 1);
    assert_eq!(gates(&s.ir, m)[0].1.clk, Some(outs[0].not()));
}

#[test]
fn a_group_that_spans_a_segment_boundary_stays_one_group() {
    let build = || {
        let mut d = fx();
        let (clk, e, f) = (d.clk, d.e, d.f);
        d.bus("big", 5000, clk, Some(e));
        d.bus("small", 10, clk, Some(f));
        d.ir
    };
    let one = |threads: usize| {
        let ir = build();
        sc_kernel::pool(threads).unwrap().install(|| {
            let (s, pass) = run(ir, 1);
            (s.ir, pass.report.clone())
        })
    };
    let first = one(1);
    assert_eq!(first.1.gates, 2);
    assert_eq!(first.1.gated_bits, 5010);
    for threads in [2, 8] {
        let again = one(threads);
        assert!(first.0.content_eq(&again.0), "{threads} threads");
        assert_eq!(first.1, again.1, "{threads} threads");
    }
}
