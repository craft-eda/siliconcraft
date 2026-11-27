//! `RemoveUnread`: what it removes, what it keeps, and the self-check by node ID.

#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "tests; literals read best as a, b, m"
)]

use sc_api::diag::Diagnostic;
use sc_api::knob::Knobs;
use sc_bit::{BModuleId, BitIr, DffSpec, Lit, NodeKind, SetReset};
use sc_core::id::LibCellId;
use sc_db::DpRegionTable;
use sc_kernel::Env;
use sc_pass::{CheckKind, IrKind, OutputBy, Pass, PassMeta, Subject, run_pass};
use sc_synth::codes::{SYN0601, SYN0603, SYN0604, SYN0605, SYN0606};
use sc_synth::{BitRefinement, BitSubject, RemoveUnread, SynthKnobs};

fn env() -> Env {
    let mut env = Env::default();
    for d in SynthKnobs::defs() {
        env.knobs.insert(d.name, d.default);
    }
    env.step = "sweep".into();
    env.seed = 1;
    env
}

fn spec(clk: Lit, d: Lit) -> DffSpec {
    DffSpec {
        clk,
        d,
        en: None,
        async_ctrl: None,
        sync_ctrl: None,
    }
}

struct Fix {
    ir: BitIr,
    m: BModuleId,
    clk: Lit,
    a: Lit,
    b: Lit,
}

fn fix() -> Fix {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let clk = ir.add_input(m, "clk", 0).unwrap();
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    Fix { ir, m, clk, a, b }
}

fn run(ir: BitIr) -> (Result<(), Diagnostic>, BitSubject, RemoveUnread) {
    let mut s = BitSubject {
        ir,
        regions: DpRegionTable::default(),
        libs: None,
        tops: Vec::new(),
        kept: Vec::new(),
    };
    let mut pass = RemoveUnread::default();
    let r = run_pass(&mut env(), &mut pass, &mut s, &BitRefinement).map(|_| ());
    (r, s, pass)
}

fn alive(ir: &BitIr, l: Lit) -> bool {
    ir.is_alive(l.node())
}

#[test]
fn a_register_that_nothing_reads_is_removed() {
    let mut f = fix();
    let (_, dead) = f.ir.dff(f.m, spec(f.clk, f.a), "dead[0]", None).unwrap();
    let (_, live) = f.ir.dff(f.m, spec(f.clk, f.b), "live[0]", None).unwrap();
    f.ir.add_output(f.m, "o", 0, live).unwrap();
    let (r, s, pass) = run(f.ir);
    r.unwrap();
    assert!(!alive(&s.ir, dead) && alive(&s.ir, live));
    assert_eq!(pass.registers(), 1);
    let notes = pass.notes();
    assert_eq!(notes.len(), 1);
    assert_eq!(*notes[0].code(), SYN0601);
    assert_eq!(
        notes[0].message,
        "module top: removed 1 register bits that nothing reads, and 0 gates that fed only unread nodes"
    );
    let regs = |s: &BitSubject| s.metrics().iter().find(|m| m.0 == "registers").unwrap().1;
    assert!((regs(&s) - 1.0).abs() < f64::EPSILON);
}

#[test]
fn a_register_read_only_by_another_dead_register_is_removed() {
    let mut f = fix();
    let (_, tail) = f.ir.dff(f.m, spec(f.clk, f.a), "tail", None).unwrap();
    let g = f.ir.and(f.m, tail, f.b, None).unwrap();
    let (_, head) = f.ir.dff(f.m, spec(f.clk, g), "head", None).unwrap();
    let (r, s, pass) = run(f.ir);
    r.unwrap();
    assert!(!alive(&s.ir, tail) && !alive(&s.ir, head) && !alive(&s.ir, g));
    assert_eq!(pass.registers(), 2);
    assert_eq!(pass.removed[0].gates, 1);
}

#[test]
fn a_register_read_only_through_its_own_feedback_is_removed() {
    let mut f = fix();
    let (q_seq, q) =
        f.ir.dff(f.m, spec(f.clk, Lit::FALSE), "loop", None)
            .unwrap();
    let x = f.ir.xor(f.m, q, f.a, None).unwrap();
    f.ir.set_seq_data(q_seq, x).unwrap();
    let (r, s, pass) = run(f.ir);
    r.unwrap();
    assert!(!alive(&s.ir, q) && !alive(&s.ir, x));
    assert_eq!(pass.registers(), 1);
}

#[test]
fn a_cycle_of_two_dead_registers_is_removed() {
    let mut f = fix();
    let (s0, q0) = f.ir.dff(f.m, spec(f.clk, Lit::FALSE), "p", None).unwrap();
    let (s1, q1) = f.ir.dff(f.m, spec(f.clk, Lit::FALSE), "q", None).unwrap();
    f.ir.set_seq_data(s0, q1).unwrap();
    f.ir.set_seq_data(s1, q0).unwrap();
    let (r, s, pass) = run(f.ir);
    r.unwrap();
    assert!(!alive(&s.ir, q0) && !alive(&s.ir, q1));
    assert_eq!(pass.registers(), 2);
}

#[test]
fn a_register_that_drives_an_output_is_kept() {
    let mut f = fix();
    let (_, q) = f.ir.dff(f.m, spec(f.clk, f.a), "r", None).unwrap();
    f.ir.add_output(f.m, "o", 0, q.not()).unwrap();
    let before = f.ir.clone();
    let (r, s, pass) = run(f.ir);
    r.unwrap();
    assert!(s.ir.content_eq(&before));
    assert!(pass.removed.is_empty() && pass.notes().is_empty());
}

#[test]
fn a_register_behind_a_register_that_drives_an_output_is_kept() {
    let mut f = fix();
    let (_, q1) = f.ir.dff(f.m, spec(f.clk, f.a), "first", None).unwrap();
    let (_, q2) = f.ir.dff(f.m, spec(f.clk, q1), "second", None).unwrap();
    f.ir.add_output(f.m, "o", 0, q2).unwrap();
    let (r, s, pass) = run(f.ir);
    r.unwrap();
    assert!(alive(&s.ir, q1) && alive(&s.ir, q2));
    assert_eq!(pass.registers(), 0);
}

#[test]
fn a_register_that_drives_an_ignored_instance_input_is_removed_and_one_that_is_read_is_kept() {
    let mut f = fix();
    // The callee reads its input `x` and the other callee ignores its input: only the first
    // is a read, because the pass looks into the callee.
    let reads = f.ir.add_module("reads");
    let rx = f.ir.add_input(reads, "x", 0).unwrap();
    f.ir.add_output(reads, "y", 0, rx).unwrap();
    let ignores = f.ir.add_module("ignores");
    f.ir.add_input(ignores, "x", 0).unwrap();
    f.ir.add_output(ignores, "y", 0, Lit::FALSE).unwrap();
    let (_, q1) = f.ir.dff(f.m, spec(f.clk, f.a), "to_reads", None).unwrap();
    let (_, q2) = f.ir.dff(f.m, spec(f.clk, f.b), "to_ignores", None).unwrap();
    let (_, o1) = f.ir.inst(f.m, reads, "u0", &[q1]).unwrap();
    let (_, o2) = f.ir.inst(f.m, ignores, "u1", &[q2]).unwrap();
    f.ir.add_output(f.m, "o", 0, o1[0]).unwrap();
    f.ir.add_output(f.m, "p", 0, o2[0]).unwrap();
    let (r, s, pass) = run(f.ir);
    r.unwrap();
    assert!(alive(&s.ir, q1) && !alive(&s.ir, q2));
    assert_eq!(pass.registers(), 1);
    // The instance input that read the removed register is connected to 0.
    let u1 = s.ir.insts_of(f.m)[1];
    assert_eq!(s.ir.inst_inputs(u1), [Lit::FALSE]);
}

#[test]
fn registers_behind_tri_state_pins_and_cells_are_kept() {
    let mut f = fix();
    let (_, en) = f.ir.dff(f.m, spec(f.clk, f.a), "en", None).unwrap();
    let (_, data) = f.ir.dff(f.m, spec(f.clk, f.b), "data", None).unwrap();
    let (_, pin) = f.ir.dff(f.m, spec(f.clk, f.b), "pin", None).unwrap();
    f.ir.add_tri_output(f.m, "pad", 0, en, data, LibCellId::new(4))
        .unwrap();
    f.ir.fixed_cell(f.m, LibCellId::new(3), "c", &[(0, pin)], &[1], None)
        .unwrap();
    let (r, s, pass) = run(f.ir);
    r.unwrap();
    assert!(alive(&s.ir, en) && alive(&s.ir, data) && alive(&s.ir, pin));
    assert_eq!(pass.registers(), 0);
}

#[test]
fn a_clock_gate_is_kept_while_a_kept_register_uses_its_clock() {
    let mut f = fix();
    let (_, gate) =
        f.ir.clock_gate(f.m, f.clk, f.a, Lit::FALSE, "cg", None)
            .unwrap();
    let (_, q) = f.ir.dff(f.m, spec(gate, f.b), "r", None).unwrap();
    f.ir.add_output(f.m, "o", 0, q).unwrap();
    let (_, unused_gate) =
        f.ir.clock_gate(f.m, f.clk, f.b, Lit::FALSE, "cg2", None)
            .unwrap();
    let (r, s, pass) = run(f.ir);
    r.unwrap();
    assert!(alive(&s.ir, gate) && alive(&s.ir, q));
    assert!(!alive(&s.ir, unused_gate));
    assert_eq!(s.ir.node_kind(unused_gate.node()), NodeKind::ClockGate);
    assert_eq!(pass.registers(), 1);
}

#[test]
fn the_count_is_per_module() {
    let mut f = fix();
    f.ir.dff(f.m, spec(f.clk, f.a), "d0", None).unwrap();
    f.ir.dff(f.m, spec(f.clk, f.a), "d1", None).unwrap();
    let other = f.ir.add_module("other");
    let oc = f.ir.add_input(other, "clk", 0).unwrap();
    let oa = f.ir.add_input(other, "a", 0).unwrap();
    f.ir.dff(other, spec(oc, oa), "e0", None).unwrap();
    let clean = f.ir.add_module("clean");
    let cx = f.ir.add_input(clean, "x", 0).unwrap();
    f.ir.add_output(clean, "y", 0, cx).unwrap();
    let (r, _, pass) = run(f.ir);
    r.unwrap();
    let got: Vec<_> = pass
        .removed
        .iter()
        .map(|r| (r.module.as_str(), r.registers))
        .collect();
    assert_eq!(got, [("top", 2), ("other", 1)]);
    let notes = pass.notes();
    assert_eq!(notes.len(), 2);
    assert!(
        notes[1]
            .message
            .starts_with("module other: removed 1 register bits")
    );
    assert_eq!(notes[0].payload["registers"], 2);
}

#[test]
fn a_second_run_changes_nothing_and_the_result_is_the_same_each_time() {
    let mut f = fix();
    let (_, tail) = f.ir.dff(f.m, spec(f.clk, f.a), "tail", None).unwrap();
    f.ir.dff(f.m, spec(f.clk, tail), "head", None).unwrap();
    let (r, s, _) = run(f.ir.clone());
    r.unwrap();
    let (r2, s2, _) = run(f.ir);
    r2.unwrap();
    assert!(s.ir.content_eq(&s2.ir));
    let (r3, s3, pass3) = run(s.ir.clone());
    r3.unwrap();
    assert!(s3.ir.content_eq(&s.ir) && pass3.removed.is_empty());
}

/// A pass that kills the unread nodes and then also repoints an output.
struct KillAndEdit;

impl Pass<BitSubject> for KillAndEdit {
    type Evidence = ();

    fn meta(&self) -> PassMeta {
        PassMeta::new("kill_and_edit", "a test pass", IrKind::Bit).with_check(CheckKind::Output {
            by: OutputBy::Simulate {
                patterns: "synth.self_check_patterns",
            },
        })
    }
    fn run(&mut self, s: &mut BitSubject, _: &mut Env) -> Result<(), Diagnostic> {
        let unread = s.ir.unread_nodes()?;
        s.ir.kill_nodes(&unread)?;
        let a = Lit::new(sc_bit::NodeId::new(2), false);
        let b = Lit::new(sc_bit::NodeId::new(3), false);
        s.ir.replace_uses(a, b)?;
        Ok(())
    }
}

fn subject(ir: BitIr) -> BitSubject {
    BitSubject {
        ir,
        regions: DpRegionTable::default(),
        libs: None,
        tops: Vec::new(),
        kept: Vec::new(),
    }
}

#[test]
fn a_pass_that_changes_more_than_liveness_is_syn0606() {
    let mut f = fix();
    f.ir.dff(f.m, spec(f.clk, f.a), "dead", None).unwrap();
    let (_, q) = f.ir.dff(f.m, spec(f.clk, f.b), "live", None).unwrap();
    f.ir.add_output(f.m, "o", 0, f.a).unwrap();
    f.ir.add_output(f.m, "p", 0, q).unwrap();
    let mut s = subject(f.ir);
    let before = s.ir.clone();
    let e = run_pass(&mut env(), &mut KillAndEdit, &mut s, &BitRefinement).unwrap_err();
    assert_eq!(*e.code(), SYN0606, "{e:?}");
    assert_eq!(e.message, "the pass changed more than which nodes are live");
    // A failed pass leaves its subject as it was.
    assert!(s.ir.content_eq(&before));
}

/// A pass that repoints every use of a node to 0 and kills it, which no removal of unread
/// nodes does.
struct RepointAndKill(sc_bit::NodeId);

impl Pass<BitSubject> for RepointAndKill {
    type Evidence = ();

    fn meta(&self) -> PassMeta {
        PassMeta::new("repoint_and_kill", "a test pass", IrKind::Bit).with_check(
            CheckKind::Output {
                by: OutputBy::Simulate {
                    patterns: "synth.self_check_patterns",
                },
            },
        )
    }
    fn run(&mut self, s: &mut BitSubject, _: &mut Env) -> Result<(), Diagnostic> {
        s.ir.replace_uses(Lit::new(self.0, false), Lit::FALSE)?;
        s.ir.kill_node(self.0)?;
        Ok(())
    }
}

#[test]
fn a_pass_that_removes_a_read_register_is_syn0603() {
    let mut f = fix();
    let (_, q) = f.ir.dff(f.m, spec(f.clk, f.a), "live", None).unwrap();
    f.ir.add_output(f.m, "o", 0, q).unwrap();
    let mut s = subject(f.ir);
    let before = s.ir.clone();
    let mut rogue = RepointAndKill(q.node());
    let e = run_pass(&mut env(), &mut rogue, &mut s, &BitRefinement).unwrap_err();
    assert_eq!(*e.code(), SYN0603, "{e:?}");
    assert!(e.message.contains("still has users"), "{}", e.message);
    assert!(s.ir.content_eq(&before));
}

/// A register `x` that no gate reads and a live flop `l` that reads it through the control pin
/// `pin`: 0 enable, 1 asynchronous reset, 2 synchronous reset.
fn control_pin(pin: u8) -> (BitIr, Lit, Lit) {
    let mut f = fix();
    let (_, x) = f.ir.dff(f.m, spec(f.clk, f.a), "x", None).unwrap();
    let mut d = spec(f.clk, f.b);
    match pin {
        0 => d.en = Some(x),
        1 => d.async_ctrl = Some((x, SetReset::Reset)),
        _ => d.sync_ctrl = Some((x, SetReset::Set)),
    }
    let (_, l) = f.ir.dff(f.m, d, "l", None).unwrap();
    f.ir.add_output(f.m, "o", 0, l).unwrap();
    (f.ir, x, l)
}

#[test]
fn a_live_flop_keeps_what_its_control_pins_read() {
    for pin in 0..3 {
        let (ir, x, l) = control_pin(pin);
        assert_eq!(ir.unread_nodes().unwrap(), [], "pin {pin}");
        let mut copy = ir.clone();
        let e = copy.kill_nodes(&[x.node()]).unwrap_err();
        assert_eq!(e.code().as_str(), "BIT0001", "pin {pin}");
        assert!(copy.content_eq(&ir));
        let (r, s, pass) = run(ir.clone());
        r.unwrap();
        assert!(alive(&s.ir, x) && alive(&s.ir, l), "pin {pin}");
        assert_eq!(pass.removed, []);
        // A rogue pass that repoints the control pin and kills the register is refused.
        let mut s = subject(ir);
        let mut rogue = RepointAndKill(x.node());
        let e = run_pass(&mut env(), &mut rogue, &mut s, &BitRefinement).unwrap_err();
        assert_eq!(*e.code(), SYN0603, "pin {pin}: {e:?}");
    }
}

/// A pass that adds a gate.
struct AddNode;

impl Pass<BitSubject> for AddNode {
    type Evidence = ();

    fn meta(&self) -> PassMeta {
        PassMeta::new("add_node", "a test pass", IrKind::Bit).with_check(CheckKind::Output {
            by: OutputBy::Simulate {
                patterns: "synth.self_check_patterns",
            },
        })
    }
    fn run(&mut self, s: &mut BitSubject, _: &mut Env) -> Result<(), Diagnostic> {
        let m = s.ir.modules()[0];
        let a = Lit::new(sc_bit::NodeId::new(2), false);
        let b = Lit::new(sc_bit::NodeId::new(3), false);
        s.ir.and(m, a, b, None)?;
        Ok(())
    }
}

#[test]
fn a_pass_that_adds_a_node_is_syn0604() {
    let f = fix();
    let mut s = subject(f.ir);
    let e = run_pass(&mut env(), &mut AddNode, &mut s, &BitRefinement).unwrap_err();
    assert_eq!(*e.code(), SYN0604, "{e:?}");
    assert!(e.message.contains("5 nodes instead of 4"), "{}", e.message);
}

/// A pass that puts back an older value.
struct Revive(BitIr);

impl Pass<BitSubject> for Revive {
    type Evidence = ();

    fn meta(&self) -> PassMeta {
        PassMeta::new("revive", "a test pass", IrKind::Bit).with_check(CheckKind::Output {
            by: OutputBy::Simulate {
                patterns: "synth.self_check_patterns",
            },
        })
    }
    fn run(&mut self, s: &mut BitSubject, _: &mut Env) -> Result<(), Diagnostic> {
        s.ir = self.0.clone();
        Ok(())
    }
}

#[test]
fn a_pass_that_revives_a_dead_node_is_syn0605() {
    let mut f = fix();
    let (_, q) = f.ir.dff(f.m, spec(f.clk, f.a), "x", None).unwrap();
    let older = f.ir.clone();
    f.ir.kill_node(q.node()).unwrap();
    let mut s = subject(f.ir);
    let e = run_pass(&mut env(), &mut Revive(older), &mut s, &BitRefinement).unwrap_err();
    assert_eq!(*e.code(), SYN0605, "{e:?}");
    assert!(e.message.contains(&q.node().to_string()), "{}", e.message);
}
