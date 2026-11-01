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
    Bit4, Bits4, CellTarget, Conn, DeclName, Dir, Edge, Inst, InstTarget, Level, Model, Module,
    ModuleId, Node, Op, Port, Reg, RegName, Sig, SigId,
};
use sc_equiv::model::miter::{MiterSpec, build};
use sc_equiv::model::rules::Rules;
use sc_equiv::model::seq::ClockSpec;
use sc_equiv::search::SearchBudget;
use sc_equiv::search::bmc::{BmcResult, bmc, covers};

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

/// One unreset 2-bit register `q` that loads `d` and drives the output.
fn unreset_top() -> Model {
    let mut b = B::new();
    let c = b.input("clk", 1);
    let d = b.input("d", 2);
    let (_, q) = b.reg(c, d, 2);
    b.output("q", q);
    b.model()
}

#[test]
fn unreset_register_read_before_written_is_different() {
    // Rule "free start": each side starts the register at its own arbitrary value, so the two
    // starts can differ and the output shows it in step 0, before the first load.
    let m = miter(&unreset_top(), &unreset_top(), clk(), &[]);
    let bad = find_trace(&m).expect("the free starts differ in step 0");
    let tr = match bmc(&m, u32::try_from(bad).unwrap(), DEPTH, &budget()) {
        BmcResult::Trace(tr) => tr,
        other => panic!("{other:?}"),
    };
    assert_eq!(tr.steps.len(), 1, "the difference is in step 0");
    // The trace holds the two free starts, and they differ in the bit of the bad.
    let ev = eval(&m, &tr);
    assert!(ev.bad_at(bad, 0));
    let free = m
        .latches()
        .iter()
        .filter(|l| l.init == sc_equiv::aig::Init::Free)
        .count();
    assert_eq!(free, 4, "two value latches per side");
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
    let same = miter(
        &reg_top(true),
        &reg_top(true),
        clk(),
        &[("rst", Level::High)],
    );
    assert_eq!(find_trace(&same), None);
    // A synchronous reset acts at the edge of step 0: before it, each side shows its own free
    // start, so even the same design differs in step 0 (rule "free start").
    let same = miter(
        &reg_top(false),
        &reg_top(false),
        clk(),
        &[("rst", Level::High)],
    );
    let bad = find_trace(&same).expect("the free starts differ in step 0");
    assert!(bad < 2);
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
        name: "u0".to_owned(),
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
            b.0.regs[r].async_rst = Some((rst, Level::High, Bits4::from_u64(2, 0)));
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
        name: "u0".to_owned(),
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
