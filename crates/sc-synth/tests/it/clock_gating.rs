//! Why this file is Rust: the counts, classes, notes and records of the report, the thread-count runs and library chains that IR text cannot say; the groups and gates that a Bit IR text shows are the cases in `tests/passes/clock_gating/`.
//!
//! The clock gate pass (the stage `clock_gating`): groups by enable literal, classes, notes, the clock
//! trace, determinism. The pass is called directly, as `pass.run`.
#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "tests; literals read best as a, b, e, m"
)]

use std::sync::{Arc, OnceLock};

use craft_bit::{BModuleId, BitIr, DffSpec, Lit, NodeKind, SeqId, SeqInfo, SetReset};
use craft_db::DpRegionTable;
use craft_kernel::Env;
use craft_pass::{Subject, run_pass};
use craft_sat::Budget;
use sc_check::CheckOpts;
use sc_synth::{
    BitSubject, ClockGateFault, ClockGateOpts, ClockGateRefinement, ClockGating, DontUse,
    GateClass, MatchLib,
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
    for d in sc_synth::dev_knob_defs() {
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
        hold: false,
        hold_levels: 25,
        hold_candidates: 1000,
        hold_conflicts: 10,
        hold_vars: 1000,
        hold_flops: 10,
        hold_cover: false,
        hold_cover_vars: 16,
        hold_cover_alphas: 4,
        hold_cover_steps: 4096,
        constraint_roots: false,
        reproof: reproof(1000),
    }
}

/// The options of a test of the hold search: it is on, with the sharing by implication off.
fn hold_opts(min_width: u32, candidates: u32, conflicts: u32) -> ClockGateOpts {
    ClockGateOpts {
        hold: true,
        hold_candidates: candidates,
        hold_conflicts: conflicts,
        hold_vars: 1000,
        hold_flops: 10,
        hold_cover: false,
        hold_cover_vars: 16,
        hold_cover_alphas: 4,
        hold_cover_steps: 4096,
        ..opts(min_width)
    }
}

fn run_with(
    lib: &'static MatchLib,
    ir: BitIr,
    min_width: u32,
) -> (BitSubject, ClockGating<'static>) {
    run_opts(lib, ir, opts(min_width))
}

fn run_opts(
    lib: &'static MatchLib,
    ir: BitIr,
    options: ClockGateOpts,
) -> (BitSubject, ClockGating<'static>) {
    run_fault(lib, ir, options, None)
}

fn run_fault(
    lib: &'static MatchLib,
    ir: BitIr,
    options: ClockGateOpts,
    fault: Option<ClockGateFault>,
) -> (BitSubject, ClockGating<'static>) {
    let mut s = subject(ir);
    let mut pass = ClockGating::new(lib, options);
    pass.fault = fault;
    // Every pass test is also a self-check test: the result goes through the refinement.
    let check = ClockGateRefinement::new(reproof(1000));
    run_pass(&mut env(), &mut pass, &mut s, &check).unwrap();
    assert_eq!(check.undecided(), 0);
    let verified = s.verify();
    assert!(verified.is_empty(), "{verified:#?}");
    (s, pass)
}

fn run(ir: BitIr, min_width: u32) -> (BitSubject, ClockGating<'static>) {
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

fn notes(pass: &ClockGating<'_>) -> Vec<(String, String)> {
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

fn note_of(pass: &ClockGating<'_>, code: &str) -> Vec<String> {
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
fn the_note_says_where_each_trace_stopped_only_with_the_roots_of_the_constraints() {
    let build = || {
        let mut d = fx();
        let (clk, x, e) = (d.clk, d.x, d.e);
        let derived = d.ir.and(d.m, clk, x, None).unwrap();
        d.flop("logic", derived, Some(e));
        d.flop("plain", clk, None);
        d.ir
    };
    let payload = |pass: &ClockGating<'_>, code: &str| {
        pass.notes()
            .into_iter()
            .find(|d| d.code().as_str() == code)
            .map(|d| d.payload)
            .unwrap()
    };
    // Off: the text and the payload are those of a run without constraints.
    let (_, off) = run(build(), 1);
    assert!(payload(&off, "SYN1208").get("first_stop").is_none());
    // On: the kind of the first stop is in the text and the payload of `SYN1208` only.
    let mut options = opts(1);
    options.constraint_roots = true;
    let (_, on) = run_opts(match_lib(), build(), options);
    assert_eq!(
        note_of(&on, "SYN1208"),
        [
            "module top: 1 register bits have a clock that is not traced to a module input or a clock source of the constraints through clock gates, library gate cells and buffers; the first stop was 1 at logic (logic)"
        ]
    );
    let stops = payload(&on, "SYN1208")["first_stop"].clone();
    assert_eq!(
        stops,
        serde_json::json!({
            "register_output": 0, "logic": 1, "cell_passing_no_clock": 0, "instance_output": 0
        })
    );
    assert!(payload(&on, "SYN1203").get("first_stop").is_none());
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
    assert_eq!(pass.record().takes.len(), 0);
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
    assert_eq!(pass.record().takes.len(), 1);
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
        craft_kernel::pool(threads).unwrap().install(|| {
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
fn the_result_with_roots_is_the_same_at_1_8_and_16_threads() {
    // 200 gates `clk & x<g>` are roots of the constraints, each clocks a group of 20 flops.
    let build = || {
        let mut d = fx();
        let clk = d.clk;
        let mut roots = Vec::new();
        for g in 0..200 {
            let x = d.ir.add_input(d.m, &format!("x{g}"), 0).unwrap();
            let en = d.ir.add_input(d.m, &format!("en{g}"), 0).unwrap();
            let c = d.ir.and(d.m, clk, x, None).unwrap();
            roots.push(c.node());
            for i in 0..20 {
                d.flop(&format!("r{g}_{i}"), c, Some(en));
            }
        }
        // A flop clocked by a register output that is no root: counted by its first stop.
        let q = d.flop("div", clk, None);
        let q = d.ir.seq_info(q).node;
        d.flop("late", Lit::new(q, false), None);
        roots.sort_unstable();
        (d.ir, roots)
    };
    let one = |threads: usize| {
        let (ir, roots) = build();
        craft_kernel::pool(threads).unwrap().install(|| {
            let mut s = subject(ir);
            let mut options = opts(3);
            options.constraint_roots = true;
            let mut pass = ClockGating::new(match_lib(), options);
            pass.roots = roots;
            let check = ClockGateRefinement::new(reproof(1000));
            run_pass(&mut env(), &mut pass, &mut s, &check).unwrap();
            assert_eq!(check.undecided(), 0);
            (s.ir, pass.report.clone(), notes(&pass))
        })
    };
    let first = one(1);
    assert_eq!(first.1.gates, 200, "{:?}", first.1);
    assert_eq!(first.1.gated_bits, 4000);
    assert_eq!(first.1.total(GateClass::ClockNotTraced), 1);
    for threads in [8, 16] {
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
        craft_kernel::pool(threads).unwrap().install(|| {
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

/// A register of `width` flops `<name>[i]` whose data is `q ^ x`, with `x` an input: it holds
/// where `x` is 0.
fn toggles(d: &mut Fx, name: &str, width: u32, x: Lit) {
    let (clk, m) = (d.clk, d.m);
    for i in 0..width {
        let seq = d.flop(&format!("{name}[{i}]"), clk, None);
        let q = Lit::new(d.ir.seq_info(seq).node, false);
        let t = d.ir.xor(m, x, q, None).unwrap();
        d.ir.set_seq_data(seq, t).unwrap();
    }
}

/// The hold search of 25 toggle bits of one register, with the solver caps `vars` and `flops`.
fn recycled(vars: u32, flops: u32) -> (BitSubject, ClockGating<'static>) {
    let mut d = fx();
    let x = d.x;
    toggles(&mut d, "t", 25, x);
    let options = ClockGateOpts {
        hold_vars: vars,
        hold_flops: flops,
        ..hold_opts(3, 1000, 10)
    };
    run_opts(match_lib(), d.ir, options)
}

#[test]
fn a_solver_of_the_hold_search_is_dropped_after_its_flops_and_variables() {
    // The default caps (1000 variables, 10 flops): the cones are far below 1000 variables, so
    // one solver serves the 25 bits.
    let (kept, pass) = recycled(1000, 10);
    assert_eq!(pass.report.hold_recycles, 0);
    assert_eq!(pass.report.gated_bits, 25);
    // One variable is passed at once, so the solver is dropped before bit 11 and bit 21.
    let (s, tight) = recycled(1, 10);
    assert_eq!(tight.report.hold_recycles, 2);
    // A solver of one flop: dropped before each of the 24 bits after the first.
    let (every, one) = recycled(1, 1);
    assert_eq!(one.report.hold_recycles, 24);
    // Enough flops but too few variables: no drop.
    let (_, few) = recycled(u32::MAX, 1);
    assert_eq!(few.report.hold_recycles, 0);
    // The enables found, the gates and the rewritten data do not depend on the caps.
    for (other, p) in [(&s, &tight), (&every, &one)] {
        assert!(kept.ir.content_eq(&other.ir));
        assert_eq!(p.report.gates, pass.report.gates);
        assert_eq!(p.report.gated_bits, pass.report.gated_bits);
        assert_eq!(p.report.rewrites, pass.report.rewrites);
    }
}

#[test]
fn the_search_output_is_the_same_at_1_8_and_16_threads() {
    let build = || {
        let mut d = fx();
        // The cone of each register is a chain of 39 ANDs over a window of a pool of inputs,
        // so the cost of the bits is above one task (`TASK_COST`) and the cut gives several.
        let pool: Vec<Lit> = (0..140)
            .map(|i| d.ir.add_input(d.m, &format!("p{i}"), 0).unwrap())
            .collect();
        for g in 0..100 {
            let mut x = pool[g];
            for k in 1..40 {
                x = d.ir.and(d.m, x, pool[g + k], None).unwrap();
            }
            toggles(&mut d, &format!("r{g}"), 8, x);
        }
        // Registers with no hold condition, in the same tasks.
        let (m, clk, y) = (d.m, d.clk, d.x);
        for i in 0..8 {
            let seq = d.flop(&format!("plain[{i}]"), clk, None);
            let q = Lit::new(d.ir.seq_info(seq).node, false);
            let z = d.ir.and(m, y, q.not(), None).unwrap();
            d.ir.set_seq_data(seq, z).unwrap();
        }
        d.ir
    };
    let one = |threads: usize| {
        let ir = build();
        craft_kernel::pool(threads).unwrap().install(|| {
            let (s, pass) = run_opts(match_lib(), ir, hold_opts(3, 1000, 10));
            (s.ir, pass.report.clone(), notes(&pass))
        })
    };
    let first = one(1);
    assert_eq!(first.1.gates, 100);
    assert_eq!(first.1.gated_bits, 800);
    assert_eq!(first.1.total(GateClass::NoHold), 8);
    // The data rewrite is in the compared output: every gated bit is rewritten.
    assert_eq!(first.1.rewrites.len(), 1);
    assert_eq!(first.1.rewrites[0].bits, 800);
    assert_eq!(first.1.rewrites[0].kept, 0);
    assert_eq!(
        note_of_notes(&first.2, "SYN1220"),
        [
            "module top: 8 register bits have no hold condition (plain[0], plain[1], plain[2], plain[3], plain[4], ...)"
        ]
    );
    for threads in [8, 16] {
        let again = one(threads);
        assert!(first.0.content_eq(&again.0), "{threads} threads");
        assert_eq!(first.1, again.1, "{threads} threads");
        assert_eq!(first.2, again.2, "{threads} threads");
    }
}

#[test]
fn every_bit_is_in_one_class_with_the_search_on_and_a_cap_skips_and_counts() {
    let mut d = fx();
    let (clk, m, x, y) = (d.clk, d.m, d.x, d.f);
    toggles(&mut d, "t", 4, x);
    // A window with more than 3 candidates: skipped.
    for i in 0..2 {
        let seq = d.flop(&format!("w[{i}]"), clk, None);
        let q = Lit::new(d.ir.seq_info(seq).node, false);
        let a = d.ir.and(m, x, y, None).unwrap();
        let t = d.ir.xor(m, a, q, None).unwrap();
        d.ir.set_seq_data(seq, t).unwrap();
    }
    d.flop("n0", clk, None);
    let live =
        d.ir.nodes_of(m)
            .into_iter()
            .filter(|&n| matches!(d.ir.node_kind(n), NodeKind::Dff | NodeKind::Latch))
            .count() as u64;
    let (_, pass) = run_opts(match_lib(), d.ir, hold_opts(3, 3, 10));
    let sum: u64 = pass
        .report
        .classes
        .iter()
        .flat_map(|(_, c)| c.values())
        .map(|c| c.bits)
        .sum();
    assert_eq!(sum, live);
    assert_eq!(pass.report.total(GateClass::Grouped), 4);
    assert_eq!(pass.report.total(GateClass::HoldSkipped), 2);
    assert_eq!(pass.report.total(GateClass::NoHold), 1);
    assert_eq!(
        note_of(&pass, "SYN1218"),
        [
            "module top: 2 register bits are skipped by the hold search: the cone of their data has more than 3 candidates (w[0], w[1])"
        ]
    );
}

#[test]
fn a_toggle_is_gated_by_its_enable_and_never_by_a_constant() {
    let mut d = fx();
    let (clk, m, x, y) = (d.clk, d.m, d.x, d.f);
    toggles(&mut d, "t", 4, x);
    // `d = x | y` and `d = !q` have no cover but the constant.
    for i in 0..2 {
        let seq = d.flop(&format!("o[{i}]"), clk, None);
        let t = d.ir.and(m, x.not(), y.not(), None).unwrap().not();
        d.ir.set_seq_data(seq, t).unwrap();
    }
    let seq = d.flop("inv", clk, None);
    d.ir.set_seq_data(seq, Lit::new(d.ir.seq_info(seq).node, true))
        .unwrap();
    let (s, pass) = run_opts(match_lib(), d.ir, hold_opts(1, 1000, 10));
    let gs = gates(&s.ir, d.m);
    assert_eq!(gs.len(), 1);
    assert_eq!(gs[0].1.en, Some(x));
    assert_eq!(pass.report.total(GateClass::NoHold), 3);
}

#[test]
fn a_second_run_of_the_search_gates_nothing_more() {
    let mut d = fx();
    let x = d.x;
    toggles(&mut d, "t", 4, x);
    let (s, first) = run_opts(match_lib(), d.ir, hold_opts(3, 1000, 10));
    assert_eq!(first.report.gates, 1);
    let m = d.m;
    let (s2, second) = run_opts(match_lib(), s.ir, hold_opts(3, 1000, 10));
    assert_eq!(second.report.gates, 0);
    assert_eq!(gates(&s2.ir, m).len(), 1);
    // The first run rewrote the data under the enable, the second finds nothing to rewrite.
    assert_eq!(first.report.rewrites[0].bits, 4);
    assert_eq!(second.report.rewrites, Vec::new());
}

#[test]
fn a_condition_read_outside_the_gated_bits_is_kept_and_counted() {
    let mut d = fx();
    let (m, x) = (d.m, d.x);
    toggles(&mut d, "t", 4, x);
    // A port reads the node of the condition.
    d.ir.add_output(m, "n", 0, x).unwrap();
    let (s, pass) = run_opts(match_lib(), d.ir, hold_opts(3, 1000, 10));
    assert_eq!(pass.report.gates, 1);
    assert_eq!(pass.report.rewrites[0].bits, 0);
    assert_eq!(
        note_of(&pass, "SYN1221"),
        [
            "module top: 1 hold condition nodes are not replaced by their constant in the data of the gated bits: a flop, a port, an instance pin or a gate outside those data cones reads them"
        ]
    );
    let info = by_name(&s.ir, m, "t[0]");
    assert_ne!(info.data, Lit::new(info.node, false).not());
}

#[test]
fn a_rewrite_that_is_not_decided_is_not_applied_and_is_counted() {
    let mut d = fx();
    let x = d.x;
    toggles(&mut d, "t", 4, x);
    let m = d.m;
    let options = ClockGateOpts {
        prove: reproof(0),
        ..hold_opts(3, 1000, 10)
    };
    let (s, pass) = run_opts(match_lib(), d.ir.clone(), options.clone());
    assert_eq!(pass.report.gates, 1);
    assert_eq!(
        note_of(&pass, "SYN1225"),
        [
            "module top: the data of 4 gated bits is not rewritten under their enable, the rewrite was not proved (t[0], t[1], t[2], t[3])"
        ]
    );
    let info = by_name(&s.ir, m, "t[0]");
    assert_ne!(info.data, Lit::new(info.node, false).not());
    // The same bits are rewritten when the fault takes an unproved rewrite.
    let (s, _) = run_fault(
        match_lib(),
        d.ir,
        options,
        Some(ClockGateFault::TakeUnprovedRewrite),
    );
    let info = by_name(&s.ir, m, "t[0]");
    assert_eq!(info.data, Lit::new(info.node, false).not());
}

#[test]
fn a_module_with_no_sequential_model_is_skipped_with_a_note_and_its_bits_stay_in_their_class() {
    let mut d = fx();
    let x = d.x;
    toggles(&mut d, "t", 4, x);
    let m = d.m;
    // The same module with a model gets a gate.
    let (_, with) = run_opts(match_lib(), d.ir.clone(), hold_opts(3, 1000, 10));
    assert_eq!(with.report.gates, 1);
    assert_eq!(note_of(&with, "SYN1224"), Vec::<String>::new());
    let (s, pass) = run_fault(
        match_lib(),
        d.ir,
        hold_opts(3, 1000, 10),
        Some(ClockGateFault::NoModel),
    );
    assert_eq!(pass.report.gates, 0);
    assert_eq!(gates(&s.ir, m).len(), 0);
    assert_eq!(pass.report.total(GateClass::NoEnable), 4);
    assert_eq!(pass.report.total(GateClass::NoHold), 0);
    assert_eq!(
        note_of(&pass, "SYN1224"),
        [
            "module top: no hold condition is chosen: the module has no sequential model, so 4 register bits stay in the class no enable (t[0], t[1], t[2], t[3])"
        ]
    );
    // No error: the run ends and the other classes are unchanged.
    assert_eq!(note_of(&pass, "SYN1222"), Vec::<String>::new());
}

/// `regs` registers of 4 bits in each of two modules whose data holds when `!(a & b) & !c` over
/// inputs of their own: no single node is a hold condition, so only the cover search gates them.
/// The cones are above the cost of one task, so each module has several.
fn cover_design(regs: u32) -> BitIr {
    let mut ir = BitIr::new();
    for name in ["top", "other"] {
        let m = ir.add_module(name);
        let clk = ir.add_input(m, "clk", 0).unwrap();
        for g in 0..regs {
            let mut input = |n: &str| ir.add_input(m, &format!("{n}{g}"), 0).unwrap();
            let (a, b, c) = (input("a"), input("b"), input("c"));
            let ab = ir.and(m, a, b, None).unwrap();
            for i in 0..4 {
                let x = ir.add_input(m, &format!("x{g}_{i}"), 0).unwrap();
                let y = ir.add_input(m, &format!("y{g}_{i}"), 0).unwrap();
                let spec = DffSpec {
                    clk,
                    d: x,
                    en: None,
                    async_ctrl: None,
                    sync_ctrl: None,
                };
                let (s, _) = ir.dff(m, spec, &format!("r{g}[{i}]"), None).unwrap();
                let q = Lit::new(ir.seq_info(s).node, false);
                // c ? y : q, then ab ? x : that
                let n1 = ir.and(m, c, y, None).unwrap();
                let n2 = ir.and(m, c.not(), q, None).unwrap();
                let inner = ir.and(m, n1.not(), n2.not(), None).unwrap().not();
                let n3 = ir.and(m, ab, x, None).unwrap();
                let n4 = ir.and(m, ab.not(), inner, None).unwrap();
                let data = ir.and(m, n3.not(), n4.not(), None).unwrap().not();
                ir.set_seq_data(s, data).unwrap();
            }
        }
    }
    ir
}

#[test]
fn the_cover_search_is_the_same_at_1_8_and_16_threads() {
    let on = ClockGateOpts {
        hold: true,
        hold_cover: true,
        ..opts(4)
    };
    let one = |threads: usize| {
        let ir = cover_design(400);
        craft_kernel::pool(threads).unwrap().install(|| {
            let (s, pass) = run_opts(match_lib(), ir, on.clone());
            (
                s.ir,
                pass.report.clone(),
                notes(&pass),
                pass.record().clone(),
            )
        })
    };
    let first = one(1);
    let c = &first.1.cover;
    // More than one task and more than one module, so the merge in task order is tested.
    assert!(c.tasks > 1 && c.modules > 1, "{c:?}");
    assert_eq!(first.1.gates, 800, "{:?}", first.1.classes);
    assert_eq!(first.1.gated_bits, 3200);
    assert_eq!(c.found, 3200);
    // One chosen cover for each register; the covers of a module are built once each.
    assert!(c.covers_built >= 2 && c.cover_nodes > 0, "{c:?}");
    let ops: Vec<_> = first
        .3
        .ops
        .iter()
        .filter(|o| matches!(o, sc_synth::GateOp::Cover { .. }))
        .collect();
    assert_eq!(ops.len(), 2, "one op for each module");
    for threads in [8, 16] {
        let again = one(threads);
        assert!(first.0.content_eq(&again.0), "{threads} threads");
        assert_eq!(first.1, again.1, "{threads} threads");
        assert_eq!(first.2, again.2, "{threads} threads");
        assert_eq!(first.3, again.3, "{threads} threads");
    }
}
