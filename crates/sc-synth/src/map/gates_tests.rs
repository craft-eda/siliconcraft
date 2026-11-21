//! The rewrite of gated clocks into enables ([`read_gates_as_enables`]) on small Bit IRs.

#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "tests; short names for the signals of a small circuit"
)]

use sc_bit::{BModuleId, BitIr, DffSpec, Lit, NodeKind};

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
        self.ir.dff(self.m, spec, name, None).unwrap().1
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
    assert_eq!(read_gates_as_enables(&mut f.ir).unwrap(), 1);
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
    assert_eq!(read_gates_as_enables(&mut f.ir).unwrap(), 3);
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
    assert_eq!(read_gates_as_enables(&mut f.ir).unwrap(), 1);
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
    assert_eq!(read_gates_as_enables(&mut f.ir).unwrap(), 0);
    assert_eq!(f.info(r), (Some(g), None));
    assert!(f.alive(g) && f.alive(q));
}

#[test]
fn an_enable_that_reads_a_gated_clock_deeper_in_the_chain_is_not_rewritten() {
    let mut f = fx();
    let (g0, _) = f.gate(f.clk, f.en, "cg0");
    let (g1, _) = f.gate(g0, g0, "cg1");
    let r = f.flop(g1, None, "r");
    assert_eq!(read_gates_as_enables(&mut f.ir).unwrap(), 0);
    assert_eq!(f.info(r), (Some(g1), None));
}

#[test]
fn a_complemented_gated_clock_is_not_rewritten() {
    let mut f = fx();
    let (g, q) = f.gate(f.clk, f.en, "cg");
    let r = f.flop(g.not(), None, "r");
    assert_eq!(read_gates_as_enables(&mut f.ir).unwrap(), 0);
    assert_eq!(f.info(r), (Some(g.not()), None));
    assert!(f.alive(g) && f.alive(q));
}

#[test]
fn a_gate_that_a_complemented_flop_also_reads_stays_for_that_flop() {
    let mut f = fx();
    let (g, q) = f.gate(f.clk, f.en, "cg");
    let pos = f.flop(g, None, "pos");
    let neg = f.flop(g.not(), None, "neg");
    assert_eq!(read_gates_as_enables(&mut f.ir).unwrap(), 1);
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
    assert_eq!(read_gates_as_enables(&mut f.ir).unwrap(), 1);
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
    assert_eq!(read_gates_as_enables(&mut f.ir).unwrap(), 1);
    assert_eq!(f.info(r), (Some(f.clk), Some(f.en)));
    assert!(f.alive(g) && f.alive(q));
}

#[test]
fn a_latch_that_something_else_reads_stays_when_its_gate_goes() {
    let mut f = fx();
    let (g, q) = f.gate(f.clk, f.en, "cg");
    let r = f.flop(g, None, "r");
    f.ir.add_output(f.m, "q", 0, q).unwrap();
    assert_eq!(read_gates_as_enables(&mut f.ir).unwrap(), 1);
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
    assert_eq!(read_gates_as_enables(&mut f.ir).unwrap(), 0);
    assert_eq!(f.info(r), (Some(g), None));
    assert_eq!(f.info(r2), (Some(g2), None));
    assert_eq!(f.ir.node_kind(g.node()), NodeKind::And);
}

#[test]
fn a_flop_with_a_synchronous_control_is_built_again_with_the_control_in_its_data() {
    let mut f = fx();
    let (g, q) = f.gate(f.clk, f.en, "cg");
    let spec = DffSpec {
        clk: g,
        d: f.d,
        en: Some(f.own),
        async_ctrl: None,
        sync_ctrl: Some((f.own.not(), sc_bit::SetReset::Set)),
    };
    let (_, r) = f.ir.dff(f.m, spec, "r", None).unwrap();
    let out = f.ir.add_output(f.m, "r", 0, r);
    out.unwrap();
    assert_eq!(read_gates_as_enables(&mut f.ir).unwrap(), 1);
    assert!(!f.alive(g) && !f.alive(q) && !f.alive(r));
    // The output reads the new flop: clock, the gate enable as its only enable, no control.
    let new = f.ir.nodes_of(f.m).into_iter().find(|&n| {
        f.ir.node_kind(n) == NodeKind::Dff
            && f.ir.str(f.ir.seq_name(f.ir.seq_of(n).unwrap())) == "r"
    });
    let info = f.ir.seq_info(f.ir.seq_of(new.unwrap()).unwrap());
    assert_eq!((info.clk, info.en), (Some(f.clk), Some(f.en)));
    assert!(info.sync_ctrl.is_none() && info.async_ctrl.is_none());
}
