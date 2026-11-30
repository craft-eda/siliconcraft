//! The rewrite of gated clocks into enables ([`read_gates_as_enables`]) on small Bit IRs.

#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "tests; short names for the signals of a small circuit"
)]

use std::collections::BTreeMap;

use sc_bit::{BModuleId, BitIr, DffSpec, Lit, NodeKind, SetReset};

use super::read_gates_as_enables;

struct Fx {
    ir: BitIr,
    m: BModuleId,
    clk: Lit,
    en: Lit,
    own: Lit,
    d: Lit,
}

fn fx() -> Fx {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let mut inp = |n: &str| ir.add_input(m, n, 0).unwrap();
    let (clk, en, own, d) = (inp("clk"), inp("en"), inp("own"), inp("d"));
    Fx {
        ir,
        m,
        clk,
        en,
        own,
        d,
    }
}

impl Fx {
    /// `c & latch(!c, g)`, the latch called `name`.
    fn gate(&mut self, c: Lit, g: Lit, name: &str) -> (Lit, Lit) {
        let (_, q) = self.ir.latch(self.m, c.not(), g, name, None).unwrap();
        (self.ir.and(self.m, c, q, None).unwrap(), q)
    }

    fn flop(&mut self, clk: Lit, en: Option<Lit>, name: &str) -> Lit {
        let spec = DffSpec {
            clk,
            d: self.d,
            en,
            async_ctrl: None,
            sync_ctrl: None,
        };
        let q = self.ir.dff(self.m, spec, name, None).unwrap().1;
        // An output port reads the flop: a register that nothing reads is removed.
        self.ir.add_output(self.m, name, 0, q).unwrap();
        q
    }

    fn info(&self, q: Lit) -> (Option<Lit>, Option<Lit>) {
        let i = self.ir.seq_info(self.ir.seq_of(q.node()).unwrap());
        (i.clk, i.en)
    }

    fn alive(&self, l: Lit) -> bool {
        self.ir.is_alive(l.node())
    }

    fn fanins(&self, l: Lit) -> [Lit; 2] {
        let mut f = self.ir.fanins(l.node());
        f.sort_by_key(|x| x.raw());
        f
    }
}

#[test]
fn a_gated_flop_gets_the_root_clock_and_the_gate_enable_and_the_gate_is_removed() {
    let mut f = fx();
    let (g, q) = f.gate(f.clk, f.en, "cg");
    let r = f.flop(g, None, "r");
    assert_eq!(read_gates_as_enables(&mut f.ir).unwrap().moved, 1);
    assert_eq!(f.info(r), (Some(f.clk), Some(f.en)));
    assert!(!f.alive(g) && !f.alive(q));
}

#[test]
fn the_own_enable_joins_the_gate_enable_and_one_and_serves_every_flop() {
    let mut f = fx();
    let (g, _) = f.gate(f.clk, f.en, "cg");
    let a = f.flop(g, Some(f.own), "a");
    let b = f.flop(g, Some(f.own), "b");
    let c = f.flop(g, None, "c");
    assert_eq!(read_gates_as_enables(&mut f.ir).unwrap().moved, 3);
    let (ca, ea) = f.info(a);
    let (cb, eb) = f.info(b);
    assert_eq!(ca, Some(f.clk));
    assert_eq!((ca, ea), (cb, eb));
    let mut want = [f.en, f.own];
    want.sort_by_key(|x| x.raw());
    assert_eq!(f.fanins(ea.unwrap()), want);
    assert_eq!(f.info(c).1, Some(f.en));
}

#[test]
fn a_chain_ands_the_enables_and_removes_every_gate() {
    let mut f = fx();
    let (g0, q0) = f.gate(f.clk, f.en, "cg0");
    let (g1, q1) = f.gate(g0, f.own, "cg1");
    let r = f.flop(g1, Some(f.d), "r");
    assert_eq!(read_gates_as_enables(&mut f.ir).unwrap().moved, 1);
    let (c, e) = f.info(r);
    assert_eq!(c, Some(f.clk));
    // (en & own) & d
    let outer = f.fanins(e.unwrap());
    assert!(outer.contains(&f.d), "{outer:?}");
    let inner = outer.into_iter().find(|l| *l != f.d).unwrap();
    let mut want = [f.en, f.own];
    want.sort_by_key(|x| x.raw());
    assert_eq!(f.fanins(inner), want);
    for l in [g0, q0, g1, q1] {
        assert!(!f.alive(l));
    }
}

#[test]
fn a_gate_enable_that_reads_its_own_gated_clock_is_not_rewritten() {
    let mut f = fx();
    let (g, q) = f.gate(f.clk, f.en, "cg");
    let or = f.ir.and(f.m, f.en.not(), g.not(), None).unwrap().not();
    f.ir.set_seq_data(f.ir.seq_of(q.node()).unwrap(), or)
        .unwrap();
    let r = f.flop(g, None, "r");
    assert_eq!(read_gates_as_enables(&mut f.ir).unwrap().moved, 0);
    assert_eq!(f.info(r), (Some(g), None));
    assert!(f.alive(g) && f.alive(q));
}

#[test]
fn an_enable_that_reads_a_gated_clock_deeper_in_the_chain_is_not_rewritten() {
    let mut f = fx();
    let (g0, _) = f.gate(f.clk, f.en, "cg0");
    let (g1, _) = f.gate(g0, g0, "cg1");
    let r = f.flop(g1, None, "r");
    assert_eq!(read_gates_as_enables(&mut f.ir).unwrap().moved, 0);
    assert_eq!(f.info(r), (Some(g1), None));
}

#[test]
fn a_complemented_gated_clock_is_not_rewritten() {
    let mut f = fx();
    let (g, q) = f.gate(f.clk, f.en, "cg");
    let r = f.flop(g.not(), None, "r");
    assert_eq!(read_gates_as_enables(&mut f.ir).unwrap().moved, 0);
    assert_eq!(f.info(r), (Some(g.not()), None));
    assert!(f.alive(g) && f.alive(q));
}

#[test]
fn a_gate_that_a_complemented_flop_also_reads_stays_for_that_flop() {
    let mut f = fx();
    let (g, q) = f.gate(f.clk, f.en, "cg");
    let pos = f.flop(g, None, "pos");
    let neg = f.flop(g.not(), None, "neg");
    assert_eq!(read_gates_as_enables(&mut f.ir).unwrap().moved, 1);
    assert_eq!(f.info(pos), (Some(f.clk), Some(f.en)));
    assert_eq!(f.info(neg), (Some(g.not()), None));
    assert!(f.alive(g) && f.alive(q));
}

#[test]
fn a_gated_clock_that_is_data_or_an_output_stays_with_its_latch() {
    let mut f = fx();
    let (g, q) = f.gate(f.clk, f.en, "cg");
    let r = f.flop(g, None, "r");
    let spec = DffSpec {
        clk: f.clk,
        d: g,
        en: None,
        async_ctrl: None,
        sync_ctrl: None,
    };
    let (_, seen) = f.ir.dff(f.m, spec, "seen", None).unwrap();
    f.ir.add_output(f.m, "g", 0, g).unwrap();
    assert_eq!(read_gates_as_enables(&mut f.ir).unwrap().moved, 1);
    assert_eq!(f.info(r), (Some(f.clk), Some(f.en)));
    assert_eq!(f.info(seen).0, Some(f.clk));
    assert!(f.alive(g) && f.alive(q));
}

#[test]
fn a_gated_clock_on_a_latch_enable_stays_with_its_latch() {
    let mut f = fx();
    let (g, q) = f.gate(f.clk, f.en, "cg");
    let r = f.flop(g, None, "r");
    let (_, l) = f.ir.latch(f.m, g, f.d, "other", None).unwrap();
    f.ir.add_output(f.m, "l", 0, l).unwrap();
    assert_eq!(read_gates_as_enables(&mut f.ir).unwrap().moved, 1);
    assert_eq!(f.info(r), (Some(f.clk), Some(f.en)));
    assert!(f.alive(g) && f.alive(q));
}

#[test]
fn a_latch_that_something_else_reads_stays_when_its_gate_goes() {
    let mut f = fx();
    let (g, q) = f.gate(f.clk, f.en, "cg");
    let r = f.flop(g, None, "r");
    f.ir.add_output(f.m, "q", 0, q).unwrap();
    assert_eq!(read_gates_as_enables(&mut f.ir).unwrap().moved, 1);
    assert_eq!(f.info(r), (Some(f.clk), Some(f.en)));
    assert!(!f.alive(g) && f.alive(q));
}

#[test]
fn a_latch_in_another_phase_is_no_gate() {
    let mut f = fx();
    // `clk & latch(en, d)`: transparent while `en`, not while the clock is low.
    let (_, q) = f.ir.latch(f.m, f.en, f.d, "cg", None).unwrap();
    let g = f.ir.and(f.m, f.clk, q, None).unwrap();
    let r = f.flop(g, None, "r");
    // `clk & !latch(!clk, en)`: the complemented output.
    let (_, q2) = f.ir.latch(f.m, f.clk.not(), f.en, "cg2", None).unwrap();
    let g2 = f.ir.and(f.m, f.clk, q2.not(), None).unwrap();
    let r2 = f.flop(g2, None, "r2");
    assert_eq!(read_gates_as_enables(&mut f.ir).unwrap().moved, 0);
    assert_eq!(f.info(r), (Some(g), None));
    assert_eq!(f.info(r2), (Some(g2), None));
    assert_eq!(f.ir.node_kind(g.node()), NodeKind::And);
}

/// The value of `l` when each input and each flop output has the value in `vals` (by node).
fn eval(ir: &BitIr, l: Lit, vals: &BTreeMap<u32, bool>) -> bool {
    let n = l.node();
    let v = match ir.node_kind(n) {
        NodeKind::And => {
            let [a, b] = ir.fanins(n);
            eval(ir, a, vals) && eval(ir, b, vals)
        }
        NodeKind::Xor => {
            let [a, b] = ir.fanins(n);
            eval(ir, a, vals) ^ eval(ir, b, vals)
        }
        _ => vals[&n.raw()],
    };
    v ^ l.is_compl()
}

#[test]
fn a_complemented_inner_gate_in_a_chain_is_not_unwrapped() {
    let mut f = fx();
    let (g0, _) = f.gate(f.clk, f.en, "cg0");
    // The next gate runs on the complement of the first gated clock (the falling edge).
    let (g1, _) = f.gate(g0.not(), f.own, "cg1");
    let r = f.flop(g1, None, "r");
    assert_eq!(read_gates_as_enables(&mut f.ir).unwrap().moved, 1);
    assert_eq!(f.info(r), (Some(g0.not()), Some(f.own)));
    assert!(f.alive(g0));
}

#[test]
fn a_latch_that_is_transparent_while_the_clock_is_high_is_no_gate() {
    let mut f = fx();
    // `clk & latch(clk, en)`: it lets a change of `en` while `clk` is high through.
    let (_, q) = f.ir.latch(f.m, f.clk, f.en, "cg", None).unwrap();
    let g = f.ir.and(f.m, f.clk, q, None).unwrap();
    let r = f.flop(g, None, "r");
    let read = read_gates_as_enables(&mut f.ir).unwrap();
    assert_eq!(read.moved, 0);
    assert_eq!(read.notes("Bit IR").len(), 0);
    assert_eq!(f.info(r), (Some(g), None));
}

/// A flop with the synchronous control `ctrl`, the own enable `own` and data `d` behind a gate
/// of `en`; the new data function against `sync ? val : (own ? d : q)` on every input.
fn sync_fold(kind: SetReset, ctrl: Lit) {
    let mut f = fx();
    let (g, q) = f.gate(f.clk, f.en, "cg");
    let spec = DffSpec {
        clk: g,
        d: f.d,
        en: Some(f.own),
        async_ctrl: None,
        sync_ctrl: Some((ctrl, kind)),
    };
    let (seq, rq) = f.ir.dff(f.m, spec, "r", None).unwrap();
    f.ir.add_output(f.m, "r", 0, rq).unwrap();
    assert_eq!(read_gates_as_enables(&mut f.ir).unwrap().moved, 1);
    let info = f.ir.seq_info(seq);
    assert_eq!((info.clk, info.en), (Some(f.clk), Some(f.en)));
    assert!(info.sync_ctrl.is_none());
    assert!(!f.alive(g) && !f.alive(q));
    let val = kind == SetReset::Set;
    for bits in 0..16_u32 {
        let vals: BTreeMap<u32, bool> = [f.d, f.own, f.en, rq]
            .iter()
            .enumerate()
            .map(|(k, l)| (l.node().raw(), bits >> k & 1 == 1))
            .collect();
        let (d, own, qv) = (
            vals[&f.d.node().raw()],
            vals[&f.own.node().raw()],
            vals[&rq.node().raw()],
        );
        let ctrl_on = eval(&f.ir, ctrl, &vals);
        let want = if ctrl_on {
            val
        } else if own {
            d
        } else {
            qv
        };
        assert_eq!(eval(&f.ir, info.data, &vals), want, "bits {bits:04b}");
    }
}

#[test]
fn a_synchronous_reset_is_folded_into_the_data_of_a_gated_flop() {
    // The control is the own enable's partner `en` complemented or not: both polarities.
    sync_fold(SetReset::Reset, fx().en);
    sync_fold(SetReset::Reset, fx().en.not());
}

#[test]
fn a_synchronous_set_is_folded_into_the_data_of_a_gated_flop() {
    sync_fold(SetReset::Set, fx().en);
    sync_fold(SetReset::Set, fx().en.not());
}

#[test]
fn a_gate_enable_that_is_the_output_of_the_flop_it_gates_is_read() {
    let mut f = fx();
    let spec = DffSpec {
        clk: f.clk,
        d: f.d,
        en: Some(f.own),
        async_ctrl: Some((f.en, SetReset::Reset)),
        sync_ctrl: Some((f.own, SetReset::Reset)),
    };
    let (seq, rq) = f.ir.dff(f.m, spec, "r", None).unwrap();
    f.ir.add_output(f.m, "r", 0, rq).unwrap();
    // The gate enable is the output of the flop (and the async control reads it too).
    let (g, _) = f.gate(f.clk, rq, "cg");
    f.ir.set_dff_controls(&[(seq, g, Some(f.own))]).unwrap();
    assert_eq!(read_gates_as_enables(&mut f.ir).unwrap().moved, 1);
    let info = f.ir.seq_info(seq);
    assert_eq!(info.clk, Some(f.clk));
    assert!(info.sync_ctrl.is_none() && f.alive(rq));
    assert!(!f.alive(g));
}

#[test]
fn flops_that_stay_on_a_gated_clock_are_counted_by_reason_and_module() {
    let mut f = fx();
    let (g, _) = f.gate(f.clk, f.en, "cg");
    f.flop(g.not(), None, "n0");
    f.flop(g.not(), None, "n1");
    let (g2, q2) = f.gate(f.clk, f.en, "cg2");
    let or = f.ir.and(f.m, f.own.not(), g2.not(), None).unwrap().not();
    f.ir.set_seq_data(f.ir.seq_of(q2.node()).unwrap(), or)
        .unwrap();
    f.flop(g2, None, "s0");
    let read = read_gates_as_enables(&mut f.ir).unwrap();
    assert_eq!(read.moved, 0);
    let notes = read.notes("netlist");
    let text: Vec<(&str, &str)> = notes
        .iter()
        .map(|n| (n.code().as_str(), n.message.as_str()))
        .collect();
    assert_eq!(
        text,
        [
            (
                "SYN0544",
                "module top: 2 flops of the netlist run on a gated clock that they read complemented, so their gate stays in the comparison and the clock is compared as it is; first n0"
            ),
            (
                "SYN0545",
                "module top: 1 flops of the netlist run on a gated clock whose gate enable reads a gated clock of its chain, so their gate stays in the comparison and the clock is compared as it is; first s0"
            ),
        ]
    );
}

/// A register that nothing reads goes with the gate edit, and a register that the RTL keeps stays
/// with the clock it needs, whatever reads it.
#[test]
fn an_unread_gated_flop_goes_and_a_kept_one_stays_with_its_enable() {
    let mut f = fx();
    let (g, q) = f.gate(f.clk, f.en, "cg");
    let spec = DffSpec {
        clk: g,
        d: f.d,
        en: None,
        async_ctrl: None,
        sync_ctrl: None,
    };
    let (_, dead) = f.ir.dff(f.m, spec, "dead", None).unwrap();
    let (seq, kept) = f.ir.dff(f.m, spec, "kept", None).unwrap();
    f.ir.set_seq_keep(seq, true);
    let live = f.flop(g, None, "live");
    assert_eq!(read_gates_as_enables(&mut f.ir).unwrap().moved, 3);
    assert!(!f.alive(dead));
    assert!(f.alive(kept) && f.alive(live));
    assert_eq!(f.info(kept), (Some(f.clk), Some(f.en)));
    assert!(!f.alive(g) && !f.alive(q));
}
