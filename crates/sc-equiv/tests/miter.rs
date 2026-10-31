//! Miter tests that need the bounded search: the search lives in `sc-equiv-search`, which
//! `sc-equiv-model` never uses.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::many_single_char_names,
    reason = "test code"
)]

use std::time::Duration;

use sc_equiv::aig::{Aig, eval};
use sc_equiv::model::ir::{
    Bit4, Bits4, DeclName, Dir, Edge, Level, Model, Module, ModuleId, Node, Op, Port, Reg,
    RegName, Sig, SigId,
};
use sc_equiv::model::miter::{MiterSpec, build};
use sc_equiv::model::rules::Rules;
use sc_equiv::model::seq::ClockSpec;
use sc_equiv::search::SearchBudget;
use sc_equiv::search::bmc::{BmcResult, bmc};

const DEPTH: u32 = 4;

fn budget() -> SearchBudget {
    SearchBudget {
        conflicts: None,
        time: Duration::from_secs(30),
        rounds: 4,
    }
}

struct B(Module);

impl B {
    fn new() -> B {
        B(Module {
            name: "top".to_owned(),
            ports: vec![],
            sigs: vec![],
            nodes: vec![],
            regs: vec![],
            latches: vec![],
            clock_gates: vec![],
            insts: vec![],
        })
    }
    fn sig(&mut self, width: u32) -> SigId {
        self.0.sigs.push(Sig { width, name: None });
        SigId(u32::try_from(self.0.sigs.len() - 1).unwrap())
    }
    fn port(&mut self, name: &str, dir: Dir, sig: SigId) {
        self.0.ports.push(Port {
            name: DeclName::parse(name).unwrap(),
            dir,
            sig,
        });
    }
    fn input(&mut self, name: &str, width: u32) -> SigId {
        let s = self.sig(width);
        self.port(name, Dir::In, s);
        s
    }
    fn output(&mut self, name: &str, sig: SigId) {
        self.port(name, Dir::Out, sig);
    }
    fn konst(&mut self, c: Bits4) -> SigId {
        let out = self.sig(c.width());
        self.0.nodes.push(Node {
            op: Op::Const(c),
            args: vec![],
            out,
        });
        out
    }
    fn reg(&mut self, clk: SigId, d: SigId, width: u32) -> (usize, SigId) {
        let q = self.sig(width);
        self.0.regs.push(Reg {
            name: RegName::parse("q[1:0]").unwrap(),
            clk,
            edge: Edge::Pos,
            d,
            en: None,
            sync_rst: None,
            async_rst: None,
            init: None,
            q,
        });
        (self.0.regs.len() - 1, q)
    }
    fn model(self) -> Model {
        Model {
            modules: vec![self.0],
            top: ModuleId(0),
        }
    }
}

fn clk() -> ClockSpec {
    ClockSpec::One {
        port: "clk".to_owned(),
        edge: Edge::Pos,
    }
}

/// A registered top: `q` is a 2-bit register with data `d` and a reset on `rst` that loads 01.
fn reg_top(async_rst: bool) -> Model {
    let mut b = B::new();
    let c = b.input("clk", 1);
    let d = b.input("d", 2);
    let rst = b.input("rst", 1);
    let (r, q) = b.reg(c, d, 2);
    let one = Bits4::from_u64(2, 1);
    if async_rst {
        b.0.regs[r].async_rst = Some((rst, Level::High, one));
    } else {
        b.0.regs[r].sync_rst = Some((rst, one));
    }
    b.output("q", q);
    b.model()
}

fn miter(g: &Model, i: &Model, clock: ClockSpec, resets: &[(&str, Level)]) -> Aig {
    let spec = MiterSpec {
        clock,
        resets: resets.iter().map(|(n, l)| ((*n).to_owned(), *l)).collect(),
    };
    build(g, i, &spec, &Rules::exact())
        .unwrap_or_else(|d| panic!("{d:?}"))
        .model
}

/// The first trace of any bad of `aig` within `DEPTH`, with the bad it reaches, checked by
/// evaluation.
fn find_trace(aig: &Aig) -> Option<usize> {
    for t in 0..aig.bads().len() {
        match bmc(aig, u32::try_from(t).unwrap(), DEPTH, &budget()) {
            BmcResult::Trace(tr) => {
                tr.check_shape(aig).unwrap();
                let ev = eval(aig, &tr);
                assert!(ev.bad_at(t, tr.steps.len() - 1), "the trace reaches bad {t}");
                return Some(t);
            }
            BmcResult::NoneUpTo(d) => assert_eq!(d, DEPTH),
            BmcResult::Stopped(s) => panic!("stopped: {s:?}"),
        }
    }
    None
}

#[test]
fn x_output_gold_matches_any_impl() {
    // Gold drives x on both output bits; impl drives an input. No behaviour differs where
    // gold is defined, which is nowhere.
    let mut g = B::new();
    g.input("a", 2);
    let x = g.konst(Bits4::repeat(Bit4::X, 2));
    g.output("y", x);
    let mut i = B::new();
    let a = i.input("a", 2);
    i.output("y", a);
    let (g, i) = (g.model(), i.model());
    let m = miter(&g, &i, ClockSpec::None, &[]);
    assert_eq!(find_trace(&m), None);
    // The control: a defined gold output against the same impl has a trace.
    let mut g2 = B::new();
    let k = g2.konst(Bits4::from_u64(2, 3));
    g2.input("a", 2);
    g2.output("y", k);
    let m2 = miter(&g2.model(), &i, ClockSpec::None, &[]);
    assert!(find_trace(&m2).is_some());
}

#[test]
fn x_register_gold_matches_any_impl() {
    // Gold holds x forever (its data is x); impl holds an input. Unreset gold state is x, and
    // gold stays x, so every bit is excused in every step.
    let mut g = B::new();
    g.input("d", 2);
    let c = g.input("clk", 1);
    let x = g.konst(Bits4::repeat(Bit4::X, 2));
    let (_, q) = g.reg(c, x, 2);
    g.output("q", q);
    let mut i = B::new();
    let c = i.input("clk", 1);
    let d = i.input("d", 2);
    let (_, q) = i.reg(c, d, 2);
    i.output("q", q);
    let m = miter(&g.model(), &i.model(), clk(), &[]);
    assert_eq!(find_trace(&m), None);
}

#[test]
fn async_made_sync_is_different() {
    // Gold: asynchronous reset, so q shows the reset value in step 0 (the reset is forced
    // active there). Impl: synchronous reset, so q is a free value in step 0.
    let m = miter(
        &reg_top(true),
        &reg_top(false),
        clk(),
        &[("rst", Level::High)],
    );
    let bad = find_trace(&m).expect("the sides differ in step 0");
    assert!(bad < 2);
    // Controls: the same reset style on both sides is equivalent.
    let same = miter(&reg_top(true), &reg_top(true), clk(), &[("rst", Level::High)]);
    assert_eq!(find_trace(&same), None);
    let same = miter(&reg_top(false), &reg_top(false), clk(), &[("rst", Level::High)]);
    assert_eq!(find_trace(&same), None);
}
