//! Miter tests that need the bounded search: the search lives in `sc-equiv-search`, which
//! `sc-equiv-model` never uses.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::many_single_char_names,
    reason = "test code"
)]

use std::time::Duration;

use crate::cones_random::reachable;
use sc_api::diag::Diagnostic;
use sc_equiv::aig::{Aig, eval};
use sc_equiv::model::ir::{
    Bit4, Bits4, CellTarget, Conn, DeclName, Dir, Edge, Inst, InstTarget, Level, Model, Module,
    ModuleId, Node, Op, Port, Reg, RegName, SelectForm, Sig, SigId,
};
use sc_equiv::model::miter::{Miter, MiterSpec, RegBitRef, StartPair, build};
use sc_equiv::model::rules::Rules;
use sc_equiv::model::seq::ClockSpec;
use sc_equiv::model::verify::verify;
use sc_equiv::search::SearchBudget;
use sc_equiv::search::bmc::{BmcResult, bmc, covers};
use sc_equiv::testing::rules_of;

const DEPTH: u32 = 4;

fn budget() -> SearchBudget {
    SearchBudget {
        conflicts: None,
        work: u64::MAX,
        backstop: Duration::from_secs(30),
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
    fn node(&mut self, op: Op, args: &[SigId], width: u32) -> SigId {
        let out = self.sig(width);
        self.0.nodes.push(Node {
            op,
            args: args.to_vec(),
            out,
        });
        out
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
            wires: std::collections::BTreeMap::new(),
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
        let v = b.konst(one);
        b.0.regs[r].async_rst = Some((rst, Level::High, v));
    } else {
        b.0.regs[r].sync_rst = Some((rst, one));
    }
    b.output("q", q);
    b.model()
}

fn miter(g: &Model, i: &Model, clock: ClockSpec, resets: &[(&str, Level)]) -> Aig {
    miter_n(g, i, clock, resets, 1).model
}

/// The miter with a reset phase of `steps` steps.
fn miter_n(g: &Model, i: &Model, clock: ClockSpec, resets: &[(&str, Level)], steps: u32) -> Miter {
    let spec = MiterSpec {
        clock,
        resets: resets.iter().map(|(n, l)| ((*n).to_owned(), *l)).collect(),
        reset_steps: steps,
        start_pairs: vec![],
        constants: vec![],
        ignored_outputs: vec![],
        clock_pairs: None,
    };
    build(g, i, &spec, &Rules::exact()).unwrap_or_else(|d| panic!("{d:?}"))
}

/// The first trace of any bad of `aig` within `depth`, as (bad, number of steps).
fn trace_within(aig: &Aig, depth: u32) -> Option<(usize, usize)> {
    for t in 0..aig.bads().len() {
        match bmc(aig, u32::try_from(t).unwrap(), depth, &budget()) {
            BmcResult::Trace(tr) => {
                tr.check_shape(aig).unwrap();
                assert!(eval(aig, &tr).bad_at(t, tr.steps.len() - 1));
                return Some((t, tr.steps.len()));
            }
            BmcResult::NoneUpTo(d) => assert_eq!(d, depth),
            BmcResult::Stopped(s) => panic!("stopped: {s:?}"),
        }
    }
    None
}

/// Whether no run from a start reaches a bad of the miter, by enumeration of the states.
fn proves_all(m: &Miter) -> bool {
    !reachable(&m.model).contains(&true)
}

/// The first trace of any bad of `aig` within `DEPTH`, with the bad it reaches, checked by
/// evaluation.
fn find_trace(aig: &Aig) -> Option<usize> {
    for t in 0..aig.bads().len() {
        match bmc(aig, u32::try_from(t).unwrap(), DEPTH, &budget()) {
            BmcResult::Trace(tr) => {
                tr.check_shape(aig).unwrap();
                let ev = eval(aig, &tr);
                assert!(
                    ev.bad_at(t, tr.steps.len() - 1),
                    "the trace reaches bad {t}"
                );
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
    // Gold starts at an x constant and holds x forever (its data is x); impl holds an input.
    // Gold stays x, so every bit is excused in every step.
    let mut g = B::new();
    g.input("d", 2);
    let c = g.input("clk", 1);
    let x = g.konst(Bits4::repeat(Bit4::X, 2));
    let (r, q) = g.reg(c, x, 2);
    g.0.regs[r].init = Some(Bits4::repeat(Bit4::X, 2));
    g.output("q", q);
    let mut i = B::new();
    let c = i.input("clk", 1);
    let d = i.input("d", 2);
    let (_, q) = i.reg(c, d, 2);
    i.output("q", q);
    let m = miter(&g.model(), &i.model(), clk(), &[]);
    assert_eq!(find_trace(&m), None);
}

/// One unreset 2-bit register `q` that loads `d` while `ld` and drives the output.
fn unreset_top() -> Model {
    let mut b = B::new();
    let c = b.input("clk", 1);
    let ld = b.input("ld", 1);
    let d = b.input("d", 2);
    let (r, q) = b.reg(c, d, 2);
    b.0.regs[r].en = Some(ld);
    b.output("q", q);
    b.model()
}

#[test]
fn unreset_register_read_before_written_is_different() {
    // Rule "free start": each side starts the register at its own arbitrary value. Step 0 is
    // the reset phase; without a load in step 0 the register still holds its start in step 1,
    // where the outputs are compared and the starts can differ.
    let m = miter(&unreset_top(), &unreset_top(), clk(), &[]);
    let (bad, steps) = trace_within(&m, DEPTH).expect("the free starts differ after the phase");
    assert!(bad < 2);
    assert_eq!(steps, 2, "the first step after the phase");
    let free = m
        .latches()
        .iter()
        .filter(|l| l.init == sc_equiv::aig::Init::Free)
        .count();
    assert_eq!(free, 4, "two value latches per side");
}

#[test]
fn async_made_sync_is_different() {
    // Gold: asynchronous reset, impl: synchronous reset, both loading 01. In the reset phase
    // (step 0) the outputs are masked. After it the reset is free: a reset in step k shows 01
    // at once in gold and only in step k + 1 in impl, so a bit of `q` differs after step 0.
    let m = miter(
        &reg_top(true),
        &reg_top(false),
        clk(),
        &[("rst", Level::High)],
    );
    let (bad, steps) = trace_within(&m, DEPTH).expect("the sides differ after the phase");
    assert!(bad < 2, "a bit of q, not a cell input");
    assert!(steps >= 2, "the difference is after the reset phase");
    // Controls: the same reset style on both sides has no trace.
    for asynchronous in [true, false] {
        let same = miter(
            &reg_top(asynchronous),
            &reg_top(asynchronous),
            clk(),
            &[("rst", Level::High)],
        );
        assert_eq!(trace_within(&same, DEPTH), None, "{asynchronous}");
    }
}

#[test]
fn sync_reset_register_needs_the_reset_phase() {
    // Rule "reset phase": with one step the synchronous reset loads at the edge of step 0 and
    // the comparison starts at step 1, so the register against itself is equivalent (proved).
    let m = miter_n(
        &reg_top(false),
        &reg_top(false),
        clk(),
        &[("rst", Level::High)],
        1,
    );
    assert_eq!(trace_within(&m.model, DEPTH), None);
    assert!(proves_all(&m));
    // Without a phase step 0 is compared and the free starts differ there.
    let m0 = miter_n(
        &reg_top(false),
        &reg_top(false),
        clk(),
        &[("rst", Level::High)],
        0,
    );
    let (bad, steps) = trace_within(&m0.model, DEPTH).expect("the free starts differ");
    assert!(bad < 2);
    assert_eq!(steps, 1);
}

/// The raw inputs of the reset ports are recorded with their active level, for the simulations
/// that hold a reset after the reset phase: they are AIG inputs of the miter named like the port,
/// and the reset phase forces what the sides read, not these inputs.
#[test]
fn the_raw_reset_inputs_are_recorded_with_their_active_level() {
    let g = synchroniser_top();
    let low = miter_n(&g, &g, clk(), &[("rst_ni", Level::Low)], 3);
    assert_eq!(low.reset_inputs, vec![("rst_ni".to_owned(), false)]);
    assert!(low.model.inputs().any(|(name, _)| name == "rst_ni"));
    let high = miter_n(
        &reg_top(false),
        &reg_top(false),
        clk(),
        &[("rst", Level::High)],
        1,
    );
    assert_eq!(high.reset_inputs, vec![("rst".to_owned(), true)]);
    // No listed reset, no record.
    let unreset = miter_n(&g, &g, clk(), &[], 3);
    assert_eq!(unreset.reset_inputs.len(), 0);
}

/// A 2-bit register `q` with a synchronous reset from a 2-flop synchroniser of `rst_ni`
/// (`s1 <= rst_ni`, `s2 <= s1`, none of them reset): `q` is 0 in the step after `s2` is 0.
fn synchroniser_top() -> Model {
    let mut b = B::new();
    let c = b.input("clk", 1);
    let rst_ni = b.input("rst_ni", 1);
    let d = b.input("d", 2);
    let (k1, s1) = b.reg(c, rst_ni, 1);
    b.0.regs[k1].name = RegName::parse("s1").unwrap();
    let (k2, s2) = b.reg(c, s1, 1);
    b.0.regs[k2].name = RegName::parse("s2").unwrap();
    let rst = b.sig(1);
    b.0.nodes.push(Node {
        op: Op::Not,
        args: vec![s2],
        out: rst,
    });
    let (r, q) = b.reg(c, d, 2);
    b.0.regs[r].sync_rst = Some((rst, Bits4::from_u64(2, 0)));
    b.output("q", q);
    b.model()
}

#[test]
fn reset_synchroniser_needs_three_phase_steps() {
    // Held reset: s1 is 0 from step 1, s2 from step 2, q from step 3. Before, each side shows
    // its own free starts, so a phase of 2 steps compares step 2 and finds a difference; a
    // phase of 3 steps compares from step 3 and finds none.
    let g = synchroniser_top();
    let resets = [("rst_ni", Level::Low)];
    let two = miter_n(&g, &g, clk(), &resets, 2);
    let (_, steps) = trace_within(&two.model, 6).expect("step 2 differs");
    assert_eq!(steps, 3);
    let three = miter_n(&g, &g, clk(), &resets, 3);
    assert_eq!(trace_within(&three.model, 6), None);
}

/// A top `a`, a cell `u0` (BUF) whose input `I` reads `fed(a)` and whose output `Z` feeds a
/// register `q` (when `clocked`) and the output `y`.
fn cell_top(inv_in: bool, x_in: bool, clocked: bool) -> Model {
    let mut b = B::new();
    let c = clocked.then(|| b.input("clk", 1));
    let a = b.input("a", 2);
    let fed = if x_in {
        b.konst(Bits4::repeat(Bit4::X, 2))
    } else if inv_in {
        let out = b.sig(2);
        b.0.nodes.push(Node {
            op: Op::Not,
            args: vec![a],
            out,
        });
        out
    } else {
        a
    };
    let z = b.sig(2);
    b.0.insts.push(Inst {
        name: sc_equiv::model::ir::net_inst_name("u0").unwrap(),
        target: InstTarget::Cell(CellTarget::new("BUF")),
        conns: vec![
            Conn {
                port: "I".to_owned(),
                dir: Dir::In,
                sig: fed,
            },
            Conn {
                port: "Z".to_owned(),
                dir: Dir::Out,
                sig: z,
            },
        ],
    });
    // The register has an asynchronous reset, so its free start is never seen.
    let y = match c {
        Some(c) => {
            let rst = b.input("rst", 1);
            let (r, q) = b.reg(c, z, 2);
            let v = b.konst(Bits4::from_u64(2, 0));
            b.0.regs[r].async_rst = Some((rst, Level::High, v));
            q
        }
        None => z,
    };
    b.output("y", y);
    b.model()
}

#[test]
fn cell_output_stays_shared_across_a_register_step() {
    // The cell output reaches a register on both sides: the registered value is the shared
    // input of the step before, so the sides agree for as long as the cell inputs agree.
    let g = cell_top(false, false, true);
    let m = miter(&g, &g, clk(), &[("rst", Level::High)]);
    assert_eq!(find_trace(&m), None);
    // Control: impl feeds the cell with the inverted input, and the input bads find it.
    let i = cell_top(true, false, true);
    let m = miter(&g, &i, clk(), &[("rst", Level::High)]);
    assert!(find_trace(&m).is_some());
}

#[test]
fn gold_x_cell_input_is_vacuous_in_the_cover() {
    // Gold drives the cell input with x, impl with a defined input. The input bads are excused,
    // so the miter has no trace, but the cover target of the input is unreachable: the run
    // cannot pass as if the cut point were checked.
    let g = cell_top(false, true, false);
    let i = cell_top(false, false, false);
    let spec = MiterSpec {
        clock: ClockSpec::None,
        resets: vec![],
        reset_steps: 1,
        start_pairs: vec![],
        constants: vec![],
        ignored_outputs: vec![],
        clock_pairs: None,
    };
    let mit = build(&g, &i, &spec, &Rules::exact()).unwrap_or_else(|d| panic!("{d:?}"));
    assert_eq!(find_trace(&mit.model), None);
    let names: Vec<&str> = mit.cover.bads().iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(names, vec!["y[0]", "y[1]", "inst:u0.I[0]", "inst:u0.I[1]"]);
    let results = covers(&mit.cover, DEPTH, &budget());
    assert_eq!(results.len(), 4);
    // The output bits come from the free cell output and are defined.
    assert!(matches!(results[0].1, BmcResult::Trace(_)));
    assert!(matches!(results[1].1, BmcResult::Trace(_)));
    // The cell input bits are x in gold in every step.
    assert_eq!(results[2].1, BmcResult::NoneUpTo(DEPTH));
    assert_eq!(results[3].1, BmcResult::NoneUpTo(DEPTH));
}

/// A clocked top: a cell `u0` (BUF) whose input reads `0`, or, when `reg_in`, a register that
/// starts at 1 and loads 0; the cell output feeds the output `y`.
fn first_step_top(reg_in: bool) -> Model {
    let mut b = B::new();
    let c = b.input("clk", 1);
    let zero = b.konst(Bits4::from_u64(1, 0));
    let fed = if reg_in {
        let (r, q) = b.reg(c, zero, 1);
        b.0.regs[r].init = Some(Bits4::from_u64(1, 1));
        b.0.regs[r].name = RegName(vec![]);
        q
    } else {
        zero
    };
    let z = b.sig(1);
    b.0.insts.push(Inst {
        name: sc_equiv::model::ir::net_inst_name("u0").unwrap(),
        target: InstTarget::Cell(CellTarget::new("BUF")),
        conns: vec![
            Conn {
                port: "I".to_owned(),
                dir: Dir::In,
                sig: fed,
            },
            Conn {
                port: "Z".to_owned(),
                dir: Dir::Out,
                sig: z,
            },
        ],
    });
    b.output("y", z);
    b.model()
}

#[test]
fn cell_input_bad_has_no_step0_excuse() {
    // The cell input differs in step 0 only: gold reads 0, impl reads the initial 1 of its
    // register and 0 afterwards. The reset excuse `first` is for the cover only, so the bad
    // fires in step 0 and the shortest trace has one step.
    let m = miter(&first_step_top(false), &first_step_top(true), clk(), &[]);
    assert_eq!(m.bads().len(), 2);
    match bmc(&m, 1, DEPTH, &budget()) {
        BmcResult::Trace(t) => {
            assert_eq!(t.steps.len(), 1);
            assert!(eval(&m, &t).bad_at(1, 0));
        }
        other => panic!("expected a trace in step 0, got {other:?}"),
    }
    // The output bit never differs: the cell output is shared.
    assert_eq!(bmc(&m, 0, DEPTH, &budget()), BmcResult::NoneUpTo(DEPTH));
}

/// A 2-bit register `q` with a synchronous reset that acts only when `rst_ni` is low in two steps
/// in a row (`s1 <= rst_ni`, not reset; reset is `!rst_ni & !s1`), and an enable `ld`.
fn reset_filter_top() -> Model {
    let mut b = B::new();
    let c = b.input("clk", 1);
    let rst_ni = b.input("rst_ni", 1);
    let ld = b.input("ld", 1);
    let d = b.input("d", 2);
    let (k1, s1) = b.reg(c, rst_ni, 1);
    b.0.regs[k1].name = RegName::parse("s1").unwrap();
    let both = b.sig(1);
    b.0.nodes.push(Node {
        op: Op::Or,
        args: vec![rst_ni, s1],
        out: both,
    });
    let rst = b.sig(1);
    b.0.nodes.push(Node {
        op: Op::Not,
        args: vec![both],
        out: rst,
    });
    let (r, q) = b.reg(c, d, 2);
    b.0.regs[r].en = Some(ld);
    b.0.regs[r].sync_rst = Some((rst, Bits4::from_u64(2, 0)));
    b.output("q", q);
    b.model()
}

#[test]
fn reset_is_held_in_every_phase_step() {
    // Rule "reset phase": the reset is active in steps 0 and 1, so the filter sees it twice in
    // a row and loads 0 at the edge of step 1; step 2 is compared and agrees. Held in step 0
    // only, `q` could still hold its free start in step 2.
    let g = reset_filter_top();
    let m = miter_n(&g, &g, clk(), &[("rst_ni", Level::Low)], 2);
    assert_eq!(trace_within(&m.model, 6), None);
}

/// The miter of `g` against `i` with a reset phase of one step and the start pairs `pairs`
/// (gold bit, impl bit, inverted) of register 0 on each side.
fn miter_pairs(
    g: &Model,
    i: &Model,
    pairs: &[(u32, u32, bool)],
) -> Result<Miter, Vec<sc_api::diag::Diagnostic>> {
    let bit = |b: u32| RegBitRef { reg: 0, bit: b };
    let spec = MiterSpec {
        clock: clk(),
        resets: vec![],
        reset_steps: 1,
        start_pairs: pairs
            .iter()
            .map(|&(gb, ib, inverted)| StartPair {
                gold: bit(gb),
                imp: bit(ib),
                inverted,
            })
            .collect(),
        constants: vec![],
        ignored_outputs: vec![],
        clock_pairs: None,
    };
    build(g, i, &spec, &Rules::exact())
}

#[test]
fn paired_starts_make_an_unreset_register_equivalent() {
    // Rule "paired start": each gold bit starts at the start of its impl bit, so the register
    // that is read before its first load agrees in every step. Without the pairs it differs
    // (`unreset_register_read_before_written_is_different`).
    let m = miter_pairs(
        &unreset_top(),
        &unreset_top(),
        &[(0, 0, false), (1, 1, false)],
    )
    .unwrap();
    assert_eq!(trace_within(&m.model, DEPTH), None);
    assert!(proves_all(&m));
    // The value latches stay free; the shared starts are inputs read in step 0.
    let free = m
        .model
        .latches()
        .iter()
        .filter(|l| l.init == sc_equiv::aig::Init::Free)
        .count();
    assert_eq!(free, 4);
}

#[test]
fn a_wrong_pair_is_different_never_equivalent() {
    // Crossed bits, a wrong polarity, and a pair for one bit only: each leaves a gold start
    // that can differ from the impl start of the same bit.
    for pairs in [
        &[(0, 1, false), (1, 0, false)][..],
        &[(0, 0, true), (1, 1, false)][..],
        &[(0, 0, false)][..],
    ] {
        let m = miter_pairs(&unreset_top(), &unreset_top(), pairs).unwrap();
        assert!(trace_within(&m.model, DEPTH).is_some(), "{pairs:?}");
        assert!(!proves_all(&m), "{pairs:?}");
    }
    // Two gold bits may share one impl bit: the miter is built (and differs in bit 1).
    let m = miter_pairs(
        &unreset_top(),
        &unreset_top(),
        &[(0, 0, false), (1, 0, false)],
    )
    .unwrap();
    assert!(trace_within(&m.model, DEPTH).is_some());
}

#[test]
fn a_gold_bit_in_two_pairs_is_refused() {
    let e = miter_pairs(
        &unreset_top(),
        &unreset_top(),
        &[(0, 0, false), (0, 1, false)],
    )
    .map(|_| ())
    .unwrap_err();
    assert_eq!(e.len(), 1);
    assert_eq!(e[0].code().as_str(), "EQV0339");
    assert_eq!(
        e[0].message,
        "gold register 0 bit 0 is in more than one start pair"
    );
}

#[test]
fn a_pair_without_a_free_start_is_refused() {
    // A register with an initial value.
    let mut g = unreset_top();
    g.modules[0].regs[0].init = Some(Bits4::from_u64(2, 0));
    let e = miter_pairs(&g, &unreset_top(), &[(0, 0, false)])
        .map(|_| ())
        .unwrap_err();
    assert_eq!(e[0].code().as_str(), "EQV0340");
    assert!(
        e[0].message
            .contains("bit 0 is in a start pair, but the register has an initial value"),
        "{}",
        e[0].message
    );
    // A bit the design does not have.
    let e = miter_pairs(&unreset_top(), &unreset_top(), &[(5, 0, false)])
        .map(|_| ())
        .unwrap_err();
    assert_eq!(e[0].code().as_str(), "EQV0340");
    assert_eq!(
        e[0].message,
        "gold: 1 of the 1 paired register bits are not in the design"
    );
}

// Cycles of words of the implementation that are no cycles of bits (`seq::unroll_cycles`).

/// `s = c ? {op[2](u, s[1]), op[1](u, s[0]), n} : {n, n, n}` as one variable that is joined by a
/// conditional; with `reverse` every node stands behind the nodes that read it.
fn joined(ops: [Op; 2], reverse: bool) -> Model {
    let mut b = B::new();
    let [c, u, n] = ["c", "u", "n"].map(|p| b.input(p, 1));
    let s = b.sig(3);
    let [r0, r1, f1, f2] = [1; 4].map(|w| b.sig(w));
    let [low, alt] = [3; 2].map(|w| b.sig(w));
    let bit = |lo| Op::Slice { lo, width: 1 };
    let [op1, op2] = ops;
    let mut nodes = vec![
        (bit(0), vec![s], r0),
        (op1, vec![u, r0], f1),
        (bit(1), vec![s], r1),
        (op2, vec![u, r1], f2),
        (Op::Concat, vec![f2, f1, n], low),
        (Op::Repl(3), vec![n], alt),
        (COND, vec![c, low, alt], s),
    ];
    if reverse {
        nodes.reverse();
    }
    for (op, args, out) in nodes {
        b.0.nodes.push(Node { op, args, out });
    }
    b.output("y", s);
    b.model()
}

const COND: Op = Op::Mux {
    form: SelectForm::Cond,
};

/// The function of `joined([And, And], _)` with a signal for each bit.
fn joined_by_bit() -> Model {
    let mut b = B::new();
    let [c, u, n] = ["c", "u", "n"].map(|p| b.input(p, 1));
    let mut bits = vec![n];
    for k in 0..2 {
        let f = b.node(Op::And, &[u, bits[k]], 1);
        let s = b.node(COND, &[c, f, n], 1);
        bits.push(s);
    }
    bits.reverse();
    let y = b.node(Op::Concat, &bits, 3);
    b.output("y", y);
    b.model()
}

fn miter_under(g: &Model, i: &Model, word: bool) -> Result<Miter, Vec<Diagnostic>> {
    let spec = MiterSpec {
        clock: ClockSpec::None,
        resets: vec![],
        reset_steps: 1,
        start_pairs: vec![],
        constants: vec![],
        ignored_outputs: vec![],
        clock_pairs: None,
    };
    build(g, i, &spec, &rules_of(word))
}

/// The bads that some input reaches.
fn reached(m: &Miter) -> Vec<bool> {
    reachable(&m.model)
}

#[test]
fn a_cycle_of_words_of_the_implementation_has_the_value_of_its_bits() {
    let gold = joined_by_bit();
    for (word, reverse) in [(false, false), (false, true), (true, false), (true, true)] {
        let imp = joined([Op::And, Op::And], reverse);
        verify(&imp).unwrap();
        let m = miter_under(&gold, &imp, word).unwrap();
        // The copies make no input: the first one reads a constant.
        let names: Vec<&str> = m.model.inputs().map(|i| i.0).collect();
        assert_eq!(names, ["c", "u", "n"], "word {word}, reverse {reverse}");
        assert_eq!(reached(&m), [false; 3], "word {word}, reverse {reverse}");
    }
}

#[test]
fn a_difference_in_a_cycle_of_words_is_found_at_every_depth() {
    let gold = joined_by_bit();
    for (word, reverse) in [(false, false), (false, true), (true, false), (true, true)] {
        // A wrong gate for bit 1 also changes bit 2, which reads it; one for bit 2 changes bit 2 alone.
        for (ops, want) in [
            ([Op::Or, Op::And], [false, true, true]),
            ([Op::And, Op::Or], [false, false, true]),
        ] {
            let imp = joined(ops, reverse);
            verify(&imp).unwrap();
            let m = miter_under(&gold, &imp, word).unwrap();
            assert_eq!(reached(&m), want, "word {word}, reverse {reverse}");
        }
    }
}

#[test]
fn a_loop_of_bits_of_the_implementation_is_refused() {
    // Bit 1 reads itself: `s = c ? {n, u & s[1], n} : {n, n, n}`.
    let mut imp = joined([Op::And, Op::And], false);
    imp.modules[0].nodes[0].op = Op::Slice { lo: 1, width: 1 };
    let codes = |d: Vec<Diagnostic>| -> Vec<String> {
        d.iter().map(|d| d.code().as_str().to_owned()).collect()
    };
    assert_eq!(codes(verify(&imp).unwrap_err()), ["EQV0303"]);
    // The miter checks its models itself.
    for word in [false, true] {
        let e = miter_under(&joined_by_bit(), &imp, word).unwrap_err();
        assert_eq!(codes(e), ["EQV0303"], "word {word}");
    }
}

#[test]
fn every_copy_of_a_cycle_of_words_reads_one_free_value() {
    // `s = c ? {s[1] ^ h, h, n} : 0` with `h = s[0] ? a : free`. The exclusive or reads `h` itself and
    // the copy of `h` in `s`, so bit 2 is 0 when both have one free value.
    let mut g = B::new();
    for p in ["c", "a", "n"] {
        g.input(p, 1);
    }
    let zero = g.konst(Bits4::from_u64(1, 0));
    g.output("y", zero);
    let gold = g.model();
    let bit = |lo| Op::Slice { lo, width: 1 };
    // An x constant of a netlist is a free value too.
    for unknown in [Op::Free, Op::Const(Bits4::repeat(Bit4::X, 1))] {
        for (out, want) in [(2, false), (1, true)] {
            let mut b = B::new();
            let [c, a, n] = ["c", "a", "n"].map(|p| b.input(p, 1));
            let s = b.sig(3);
            let r0 = b.node(bit(0), &[s], 1);
            let f = b.node(unknown.clone(), &[], 1);
            let h = b.node(COND, &[r0, a, f], 1);
            let r1 = b.node(bit(1), &[s], 1);
            let d = b.node(Op::Xor, &[r1, h], 1);
            let low = b.node(Op::Concat, &[d, h, n], 3);
            let zero = b.konst(Bits4::from_u64(3, 0));
            b.0.nodes.push(Node {
                op: COND,
                args: vec![c, low, zero],
                out: s,
            });
            let y = b.node(bit(out), &[s], 1);
            b.output("y", y);
            let imp = b.model();
            verify(&imp).unwrap();
            for word in [false, true] {
                let m = miter_under(&gold, &imp, word).unwrap();
                assert_eq!(m.model.num_inputs(), 4, "{unknown:?}, word {word}");
                // Bit 1 is `h`, which is not 0: the free value is read.
                assert_eq!(reached(&m), [want], "{unknown:?}, bit {out}, word {word}");
            }
        }
    }
}
