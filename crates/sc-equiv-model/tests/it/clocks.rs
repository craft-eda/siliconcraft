//! Runs with a list of clocks: which edges the run has, what is refused, and the clocks of the miter.

#![allow(
    clippy::many_single_char_names,
    clippy::unwrap_used,
    reason = "test code: a failed unwrap is the failure"
)]

use std::collections::BTreeSet;
use std::sync::Arc;

use sc_equiv_model::aig::{Init, Trace, eval};
use sc_equiv_model::ir::{
    CellTarget, ClockGate, Conn, Dir, Edge, Inst, InstTarget, Latch, Level, Model, Op, RegName,
    SigId, net_inst_name,
};
use sc_equiv_model::miter::{MiterSpec, build};
use sc_equiv_model::rules::Rules;
use sc_equiv_model::seq::{ClockPort, ClockSpec};
use sc_equiv_model::step::{Step, one_step};

use crate::miter::input_index;
use crate::rules::seq::{B, model};

fn list(ports: &[(&str, bool, bool)]) -> MiterSpec {
    let port = |&(port, pos, neg): &(&str, bool, bool)| ClockPort {
        port: port.to_owned(),
        pos,
        neg,
    };
    MiterSpec {
        clock: ClockSpec::Several(ports.iter().map(port).collect()),
        resets: vec![("rst".to_owned(), Level::High)],
        reset_steps: 1,
        start_pairs: vec![],
        constants: vec![],
        ignored_outputs: vec![],
        clock_pairs: None,
    }
}

const BOTH: [(&str, bool, bool); 2] = [("a", true, true), ("b", true, true)];

/// Where a register or a clock pin is.
#[derive(Clone, Copy)]
enum On {
    A(Edge),
    B(Edge),
    /// Behind a clock gate on `a`.
    Gated(Edge),
    /// Behind a latch and an `and` on `a`, as RTL writes a gate.
    Latched(Edge),
}

/// A top with the clock ports `a` and `b`, one register `q<k>` for each of `regs`, and a memory cell with a
/// clock pin when `pin` gives its port.
fn top(regs: &[On], pin: Option<char>) -> Model {
    let mut b = B::new("top");
    let (ck_a, ck_b) = (b.input("a", 1), b.input("b", 1));
    let (d, _) = (b.input("d", 1), b.input("rst", 1));
    for (k, on) in regs.iter().enumerate() {
        let (clk, edge) = match *on {
            On::A(e) => (ck_a, e),
            On::B(e) => (ck_b, e),
            On::Gated(e) => {
                let gclk = b.sig(1);
                b.0.clock_gates.push(ClockGate {
                    clk: ck_a,
                    en: d,
                    te: d,
                    gclk,
                });
                (gclk, e)
            }
            On::Latched(e) => {
                let q = b.sig(1);
                b.0.latches.push(Latch {
                    name: RegName::parse("en_q").unwrap(),
                    en: ck_a,
                    en_level: Level::Low,
                    d,
                    q,
                });
                (b.node(Op::And, &[ck_a, q], 1), e)
            }
        };
        let (r, q) = b.reg(clk, d, 1);
        b.0.regs[r].edge = edge;
        b.0.regs[r].name = RegName::parse(&format!("q{k}")).unwrap();
        b.output(&format!("y{k}"), q);
    }
    if let Some(p) = pin {
        let o = b.sig(1);
        let conn = |port: &str, dir, sig: SigId| Conn {
            port: port.to_owned(),
            dir,
            sig,
        };
        let mut target = CellTarget::new("MEM").with_dep("o", &[]);
        target.clock_pins = Arc::from(["ck".to_owned()]);
        b.0.insts.push(Inst {
            name: net_inst_name("u0").unwrap(),
            target: InstTarget::Cell(target),
            conns: vec![
                conn("i", Dir::In, d),
                conn("ck", Dir::In, if p == 'a' { ck_a } else { ck_b }),
                conn("o", Dir::Out, o),
            ],
        });
        b.output("m", o);
    }
    model(vec![b.0])
}

fn step(g: &Model, i: &Model, spec: &MiterSpec) -> Result<Step, Vec<(String, String)>> {
    one_step(g, i, spec, &Rules::exact(), &BTreeSet::new()).map_err(|d| {
        let of = |d: sc_api::diag::Diagnostic| (d.code().as_str().to_owned(), d.message);
        d.into_iter().map(of).collect()
    })
}

fn events(g: &Model, i: &Model) -> (Vec<String>, Vec<String>, usize) {
    let s = step(g, i, &list(&BOTH)).unwrap_or_else(|d| panic!("{d:?}"));
    let names = s.clocks.events.iter().map(ToString::to_string);
    (names.collect(), s.clocks.idle, s.ticks.len())
}

/// The edges are those that a register of one side is on; one edge makes a run with one clock.
#[test]
fn the_edges_of_a_run_are_those_that_are_used() {
    use Edge::{Neg, Pos};
    let one = top(&[On::A(Pos)], None);
    let of = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
    assert_eq!(events(&one, &one), (of(&["posedge a"]), of(&["b"]), 0));
    let falls = top(&[On::B(Neg)], None);
    assert_eq!(events(&falls, &falls), (of(&["negedge b"]), of(&["a"]), 0));
    // An edge that only the netlist uses counts.
    assert_eq!(
        events(&one, &falls),
        (of(&["posedge a", "negedge b"]), of(&[]), 2)
    );
    let both = top(&[On::A(Neg), On::A(Pos)], None);
    let two = of(&["posedge a", "negedge a"]);
    assert_eq!(events(&both, &both), (two, of(&["b"]), 2));
    // A cell with a clock pin sees the edges of its port, also where no register is.
    let cell = top(&[On::A(Pos)], Some('b'));
    let two = of(&["posedge a", "posedge b"]);
    assert_eq!(events(&cell, &cell), (two, of(&[]), 2));
    let same = top(&[On::A(Neg)], Some('a'));
    assert_eq!(events(&same, &same), (of(&["negedge a"]), of(&["b"]), 0));
}

/// With one edge a step can be without it when a register of one side has an asynchronous reset, whichever
/// side that is.
#[test]
fn an_asynchronous_reset_acts_between_two_edges() {
    let plain = top(&[On::A(Edge::Pos)], None);
    let mut reset = plain.clone();
    let sig = |m: &Model, name: &str| {
        let ports = &m.modules[0].ports;
        ports.iter().find(|p| p.name.key() == *name).unwrap().sig
    };
    let (rst, d) = (sig(&reset, "rst"), sig(&reset, "d"));
    reset.modules[0].regs[0].async_rst = Some((rst, Level::High, d));
    let mut one = list(&BOTH);
    one.clock = ClockSpec::One {
        port: "a".to_owned(),
        edge: Edge::Pos,
    };
    for spec in [&one, &list(&BOTH)] {
        for (g, i, ticks) in [
            (&plain, &plain, 0),
            (&reset, &reset, 1),
            (&reset, &plain, 1),
            (&plain, &reset, 1),
        ] {
            let s = step(g, i, spec).unwrap();
            assert_eq!((s.ticks.len(), s.gold_ticks.len()), (ticks, ticks));
            let events: Vec<String> = s.clocks.events.iter().map(ToString::to_string).collect();
            assert_eq!(events, ["posedge a"]);
            // The edge comes after all logic of a step with it, so that logic has the numbers that it has when
            // every step has the edge. The search draws its values by the numbers.
            let next = s.imp.iter().filter_map(|l| s.next_of(l.var()));
            let next = next.chain(s.gold.iter().flat_map(|g| [g.next, g.undefined]));
            let all = next.chain(s.compares.iter().flat_map(|c| [c.gold, c.undefined, c.imp]));
            let last = all.map(sc_equiv_model::aig::Lit::var).max().unwrap();
            assert!(s.ticks.iter().all(|t| t.input.var() > last));
            let inputs = s.aig.inputs().filter(|i| i.0.starts_with("posedge"));
            assert_eq!(inputs.count(), ticks);
        }
    }
}

/// The graph of a list in which one edge is used is the one of that clock.
#[test]
fn a_list_with_one_edge_in_use_is_one_clock() {
    let m = top(&[On::A(Edge::Pos), On::Gated(Edge::Pos)], Some('a'));
    let mut one = list(&BOTH);
    one.clock = ClockSpec::One {
        port: "a".to_owned(),
        edge: Edge::Pos,
    };
    // The one clock leaves the other port as an input that nothing reads.
    let (s, t) = (
        step(&m, &m, &list(&BOTH)).unwrap(),
        step(&m, &m, &one).unwrap(),
    );
    assert_eq!(s.aig.num_ands(), t.aig.num_ands());
    assert_eq!(s.aig.latches().len(), t.aig.latches().len());
    assert_eq!(s.aig.num_inputs() + 1, t.aig.num_inputs());
    assert!(s.ticks.is_empty() && s.gold_ticks.is_empty());
}

#[test]
fn a_clock_or_an_edge_that_the_list_lacks_is_refused() {
    let m = top(&[On::A(Edge::Pos), On::B(Edge::Neg)], None);
    let d = step(&m, &m, &list(&[("a", true, true)])).unwrap_err();
    assert_eq!(d.len(), 2);
    assert_eq!(d[0].0, "EQV0317");
    assert_eq!(
        d[0].1,
        "gold: register `q1` in the top module is not clocked by a clock of the run or a clock \
         gated from it: the run does not name the input port `b` that clocks it"
    );
    let d = step(&m, &m, &list(&[("a", true, true), ("b", true, false)])).unwrap_err();
    assert_eq!(d[0].0, "EQV0317");
    assert!(d[0].1.contains("is clocked on the Neg edge"), "{}", d[0].1);
    let d = step(&m, &m, &list(&[("a", true, true), ("c", true, false)])).unwrap_err();
    assert_eq!(d[0].0, "EQV0319");
    // A memory on a clock that is not in the list.
    let m = top(&[On::A(Edge::Pos)], Some('b'));
    let d = step(&m, &m, &list(&[("a", true, true)])).unwrap_err();
    assert_eq!(d[0].0, "EQV0344");
}

/// A register on the falling edge of a gated clock waits for the enable that the latch of the gate holds: a
/// register on the rising edge, with the name of the latch when there is one. Without such a reader there is none.
#[test]
fn the_falling_edge_of_a_gated_clock_reads_what_the_latch_holds() {
    for (on, name) in [
        (On::Gated(Edge::Neg), "gate0_enable"),
        (On::Latched(Edge::Neg), "en_q"),
    ] {
        let m = top(&[on, On::B(Edge::Pos)], None);
        let s = step(&m, &m, &list(&BOTH)).unwrap();
        let events: Vec<String> = s.clocks.events.iter().map(ToString::to_string).collect();
        assert_eq!(events, ["posedge a", "negedge a", "posedge b"]);
        // One more bit on each side, on the opening edge, with a claim like any other.
        assert_eq!(
            (s.gold.len(), s.imp.len(), s.expected.register_bits),
            (3, 3, 3)
        );
        assert_eq!((s.gold_ticks[2], s.imp_ticks[2]), (0, 0));
        assert_eq!((s.gold_ticks[0], s.imp_ticks[0]), (1, 1));
        assert!(!s.gold[2].has_init);
        assert!(s.names.iter().any(|(_, _, n)| n == name), "{:?}", s.names);
    }
    for on in [On::Gated(Edge::Pos), On::Latched(Edge::Pos)] {
        let m = top(&[on, On::B(Edge::Pos)], None);
        assert_eq!(step(&m, &m, &list(&BOTH)).unwrap().gold.len(), 2);
    }
    // The run has to have the edge at which the gate opens.
    let m = top(&[On::Gated(Edge::Neg)], None);
    let d = step(&m, &m, &list(&[("a", false, true)])).unwrap_err();
    assert_eq!(d[0].0, "EQV0317");
    assert!(
        d[0].1
            .contains("clock gate 0 in the top module opens on the Pos edge"),
        "{}",
        d[0].1
    );
}

/// Two gates on `a` with an inverter between them, so the second one opens when the clock of the first one falls. With
/// `pin` a memory cell is on its clock, else an output port is.
fn uneven(pin: bool) -> Model {
    let mut b = B::new("top");
    let clk = b.input("a", 1);
    let (_, d, _) = (b.input("b", 1), b.input("d", 1), b.input("rst", 1));
    let gate = |b: &mut B, clk: SigId| {
        let gclk = b.sig(1);
        b.0.clock_gates.push(ClockGate {
            clk,
            en: d,
            te: d,
            gclk,
        });
        gclk
    };
    let first = gate(&mut b, clk);
    let not = b.node(Op::Not, &[first], 1);
    let second = gate(&mut b, not);
    if pin {
        let mut target = CellTarget::new("MEM");
        target.clock_pins = Arc::from(["ck".to_owned()]);
        b.0.insts.push(Inst {
            name: net_inst_name("u0").unwrap(),
            target: InstTarget::Cell(target),
            conns: vec![Conn {
                port: "ck".to_owned(),
                dir: Dir::In,
                sig: second,
            }],
        });
    }
    b.output("y", if pin { d } else { second });
    model(vec![b.0])
}

/// A pin and a port show both edges of a clock, and there is one claim about an enable.
#[test]
fn a_clock_with_two_enables_is_at_no_pin_and_no_port() {
    for (pin, what) in [
        (true, "the clock pin `ck` of the cell instance `u0`"),
        (false, "bit 0 of the output port `y`"),
    ] {
        let m = uneven(pin);
        let d = step(&m, &m, &list(&BOTH)).unwrap_err();
        assert_eq!(d.len(), 2, "{d:?}");
        assert_eq!(d[0].0, "EQV0370");
        assert!(d[0].1.contains(what), "{}", d[0].1);
    }
}

/// A clock `a` that an output reads with `d`, and a register on `b` and one on `a` that store it.
fn level(inverted: bool) -> Model {
    let mut b = B::new("top");
    let (ck_a, ck_b) = (b.input("a", 1), b.input("b", 1));
    let (d, _) = (b.input("d", 1), b.input("rst", 1));
    let mut of = ck_a;
    if inverted {
        of = b.node(Op::Not, &[ck_a], 1);
    }
    let y = b.node(Op::And, &[of, d], 1);
    b.output("y", y);
    for (k, clk) in [ck_b, ck_a].into_iter().enumerate() {
        let (r, q) = b.reg(clk, of, 1);
        b.0.regs[r].name = RegName::parse(&format!("q{k}")).unwrap();
        b.output(&format!("q{k}"), q);
    }
    model(vec![b.0])
}

/// In the graph of one step the level of a clock is one input that both sides read, and it is no edge.
#[test]
fn a_clock_as_data_is_one_level_for_both_sides() {
    let (m, not) = (level(false), level(true));
    let s = step(&m, &not, &list(&BOTH)).unwrap();
    let [(port, l)] = s.levels.as_slice() else {
        panic!("{:?}", s.levels);
    };
    assert_eq!(port, "a");
    assert!(s.ticks.iter().all(|t| t.input != *l));
    assert_eq!(s.ticks.len(), 2);
    for (d, a) in [(false, false), (false, true), (true, false), (true, true)] {
        let row = s
            .aig
            .inputs()
            .map(|(n, v)| (n == "d" && d) || (v == l.var() && a));
        let trace = Trace {
            init: vec![false; s.aig.latches().len()],
            steps: vec![row.collect()],
        };
        let ev = eval(&s.aig, &trace);
        assert_eq!(ev.value(0, s.compares[0].gold), a && d);
        assert_eq!(ev.value(0, s.compares[0].imp), !a && d);
    }
    // A run with one edge has steps without it, because the level changes between two of them.
    let one = step(&m, &m, &list(&[("a", true, false), ("b", true, false)])).unwrap();
    assert_eq!(one.ticks.len(), 2);
}

/// In the miter the level is that of the port. A register on the edge that changes it reads the one before or the one after
/// it, and each side has a choice of its own. Nothing is compared in a step in which the level changes.
#[test]
fn the_miter_reads_the_level_from_before_or_after_the_edge() {
    let m = level(false);
    let miter = build(
        &m,
        &m,
        &list(&[("a", true, false), ("b", true, false)]),
        &Rules::exact(),
    );
    let miter = miter.unwrap();
    let names: Vec<String> = miter.ticks.iter().map(|t| t.event.to_string()).collect();
    // No register is on the falling edge of `a`, but it changes the level.
    assert_eq!(names, ["posedge a", "negedge a", "posedge b"]);
    let races: Vec<&str> = { miter.model.inputs() }
        .filter(|(_, v)| miter.races.iter().any(|l| l.var() == *v))
        .map(|x| x.0)
        .collect();
    assert_eq!(races, ["late a gold", "late a impl"]);
    let latches = miter.model.latches();
    let run = |asked: &[&str]| {
        let steps = asked.iter().map(|names| {
            let mut row = vec![false; miter.model.num_inputs()];
            for name in names.split(',').filter(|n| !n.is_empty()) {
                row[input_index(&miter.model, name)] = true;
            }
            row
        });
        let trace = Trace {
            init: latches.iter().map(|l| l.init == Init::One).collect(),
            steps: steps.collect(),
        };
        let ev = eval(&miter.model, &trace);
        // `q1` in the last step, on both sides, and whether a bit differs there.
        let last = asked.len() - 1;
        let q1 = |side| {
            let mut bits = miter.reg_bits.iter();
            let l = bits.find(|(_, (s, r))| *s == side && r.reg == 1).unwrap().0;
            ev.value(last, *l)
        };
        let of = [
            q1(sc_equiv_model::aig::Side::Gold),
            q1(sc_equiv_model::aig::Side::Impl),
        ];
        (of, (0..miter.outputs.len()).any(|k| ev.bad_at(k, last)))
    };
    let (up, both) = (
        "posedge a,posedge b",
        "posedge a,posedge b,late a gold,late a impl",
    );
    assert_eq!(run(&[up, ""]), ([false, false], false));
    assert_eq!(run(&[both, ""]), ([true, true], false));
    assert_eq!(
        run(&["posedge a,posedge b,late a gold", ""]),
        ([true, false], true)
    );
    // The same difference is not looked at while the level changes.
    assert_eq!(
        run(&["posedge a,posedge b,late a gold", "negedge a"]),
        ([true, false], false)
    );
}

/// The latch of a gate stops to follow at the edge of its clock, so its enable does not read that clock.
#[test]
fn an_enable_that_reads_the_clock_of_its_gate_is_refused() {
    let of = |own: bool, latch: bool| {
        let mut b = B::new("top");
        let (ck_a, ck_b) = (b.input("a", 1), b.input("b", 1));
        let (d, rst) = (b.input("d", 1), b.input("rst", 1));
        let read = if own { ck_a } else { ck_b };
        // Through the output of a register whose reset reads the clock.
        let arst = b.node(Op::And, &[read, rst], 1);
        let zero = b.konst(sc_equiv_model::ir::Bits4::from_u64(1, 0));
        let (r, en) = b.reg(ck_b, d, 1);
        b.0.regs[r].async_rst = Some((arst, Level::High, zero));
        let gclk = if latch {
            let q = b.sig(1);
            b.0.latches.push(Latch {
                name: RegName::parse("en_q").unwrap(),
                en: ck_a,
                en_level: Level::Low,
                d: en,
                q,
            });
            b.node(Op::And, &[ck_a, q], 1)
        } else {
            let gclk = b.sig(1);
            b.0.clock_gates.push(ClockGate {
                clk: ck_a,
                en: d,
                te: en,
                gclk,
            });
            gclk
        };
        let (_, q) = b.reg(gclk, d, 1);
        b.output("y", q);
        let m = model(vec![b.0]);
        step(&m, &m, &list(&BOTH))
    };
    for latch in [false, true] {
        of(false, latch).unwrap();
        let d = of(true, latch).unwrap_err();
        assert_eq!(d.len(), 2, "{d:?}");
        assert_eq!(d[0].0, "EQV0369");
        let gate = if latch {
            "latch `en_q`"
        } else {
            "clock gate 0"
        };
        assert!(d[0].1.contains(gate), "{}", d[0].1);
    }
}

/// The same through a cell that is not modelled: its output is one value for all readers of a step, and the latch
/// has the one for the level before the edge.
#[test]
fn an_enable_that_reads_the_clock_of_its_gate_through_a_cell_is_refused() {
    let of = |own: bool| {
        let mut b = B::new("top");
        let (ck_a, ck_b) = (b.input("a", 1), b.input("b", 1));
        let (d, _) = (b.input("d", 1), b.input("rst", 1));
        let en = b.sig(1);
        let conn = |port: &str, dir, sig: SigId| Conn {
            port: port.to_owned(),
            dir,
            sig,
        };
        b.0.insts.push(Inst {
            name: net_inst_name("u0").unwrap(),
            target: InstTarget::Cell(CellTarget::new("BOX").with_dep("o", &["i"])),
            conns: vec![
                conn("i", Dir::In, if own { ck_a } else { ck_b }),
                conn("o", Dir::Out, en),
            ],
        });
        let gclk = b.sig(1);
        b.0.clock_gates.push(ClockGate {
            clk: ck_a,
            en,
            te: d,
            gclk,
        });
        let (_, q) = b.reg(gclk, d, 1);
        b.output("y", q);
        let m = model(vec![b.0]);
        step(&m, &m, &list(&BOTH))
    };
    of(false).unwrap();
    let d = of(true).unwrap_err();
    assert_eq!(d.len(), 2, "{d:?}");
    assert_eq!(d[0].0, "EQV0369");
    assert!(d[0].1.contains("clock gate 0"), "{}", d[0].1);
}

#[test]
fn a_cell_has_one_clock_in_both_designs() {
    let of = |p| top(&[On::A(Edge::Pos), On::B(Edge::Pos)], Some(p));
    step(&of('b'), &of('b'), &list(&BOTH)).unwrap();
    let d = step(&of('a'), &of('b'), &list(&BOTH)).unwrap_err();
    assert_eq!(d.len(), 1);
    assert_eq!(d[0].0, "EQV0365");
    assert_eq!(
        d[0].1,
        "the clock pin `ck` of the cell instance `u0` is on `a` in gold and on `b` in impl"
    );
}

/// In the miter the edges of one port alternate from the level at the start, and the comparison waits until
/// each edge came as often as the phase asks.
#[test]
fn the_miter_has_clocks_that_can_be() {
    let m = top(
        &[On::A(Edge::Pos), On::A(Edge::Neg), On::B(Edge::Pos)],
        None,
    );
    let other = top(
        &[On::A(Edge::Pos), On::A(Edge::Pos), On::B(Edge::Pos)],
        None,
    );
    let mut spec = list(&BOTH);
    spec.reset_steps = 2;
    let miter = build(&m, &other, &spec, &Rules::exact()).unwrap();
    let names: Vec<String> = miter.ticks.iter().map(|t| t.event.to_string()).collect();
    assert_eq!(names, ["posedge a", "negedge a", "posedge b"]);
    let level = miter.ticks[0].level.unwrap();
    assert_eq!(miter.ticks[1].level, Some(level));
    assert_eq!(miter.ticks[2].level, None);
    let latches = miter.model.latches();
    let at = latches.iter().position(|l| l.var == level.var()).unwrap();
    assert_eq!(latches[at].init, Init::Free);

    let run = |start: bool, asked: &[&str]| {
        let mut init: Vec<bool> = latches.iter().map(|l| l.init == Init::One).collect();
        init[at] = start;
        // The register of gold on the falling edge differs from the start.
        let q1 = miter
            .reg_bits
            .iter()
            .find(|(_, (side, r))| *side == sc_equiv_model::aig::Side::Gold && r.reg == 1);
        let q1 = q1.unwrap().0.var();
        init[latches.iter().position(|l| l.var == q1).unwrap()] = true;
        let row = |asked: &&str| {
            let mut row = vec![false; miter.model.num_inputs()];
            for name in asked.split(',').filter(|n| !n.is_empty()) {
                row[input_index(&miter.model, name)] = true;
            }
            row
        };
        let trace = Trace {
            init,
            steps: asked.iter().map(row).collect(),
        };
        let ev = eval(&miter.model, &trace);
        let steps = 0..asked.len();
        steps
            .map(|s| {
                let on = miter.ticks.iter().map(|t| u8::from(ev.value(s, t.on)));
                (on.collect::<Vec<u8>>(), ev.bad_at(1, s))
            })
            .collect::<Vec<_>>()
    };
    let all = "posedge a,negedge a,posedge b";
    // Both edges of `a` are asked for in each step, and the one that fits comes.
    let r = run(false, &[all, all, all, all, all]);
    let on: Vec<&[u8]> = r.iter().map(|x| x.0.as_slice()).collect();
    let (up, down): (&[u8], &[u8]) = (&[1, 0, 1], &[0, 1, 1]);
    assert_eq!(on, [up, down, up, down, up]);
    let r = run(
        true,
        &["posedge a", "negedge a", "negedge a", "", "posedge a"],
    );
    let on: Vec<&[u8]> = r.iter().map(|x| x.0.as_slice()).collect();
    let none: &[u8] = &[0, 0, 0];
    assert_eq!(on, [none, &[0, 1, 0], none, none, &[1, 0, 0]]);

    // Only the start of the register differs, which a falling edge takes away. So a difference shows
    // when the phase ends without one, and it ends after the last of the counts.
    let wait = run(false, &["posedge b"; 6]);
    assert!(wait.iter().all(|x| !x.1), "{wait:?}");
    let q = "posedge a,negedge a";
    let late = run(
        false,
        &[q, q, q, q, "posedge b,d", "posedge b,posedge a,d", "", ""],
    );
    let bads: Vec<bool> = late.iter().map(|x| x.1).collect();
    assert_eq!(bads, [false, false, false, false, false, false, true, true]);
}

/// The clock of a pin or a port has to have the wave that gold gives it. A netlist that has another one is refused,
/// also when the enable of a gate would make a claim that fails.
#[test]
fn a_pin_and_a_port_have_one_wave_in_both_designs() {
    use crate::rules::clock_nets::{shown, step_of};
    let rules = Rules::exact();
    let (rise, fall) = (Some(Level::High), Some(Level::Low));
    let on = "`clk`";
    let gated = "`clk` behind a gate that opens when it rises";
    let late = "`clk` behind a gate that opens when it falls";
    let not = "the inverse of `clk`";
    for (g, i, ours, theirs) in [
        ((None, false), (None, true), on, not.to_owned()),
        ((None, true), (None, false), not, on.to_owned()),
        ((rise, false), (fall, false), gated, late.to_owned()),
        ((rise, false), (None, true), gated, not.to_owned()),
        (
            (rise, false),
            (rise, true),
            gated,
            format!("the inverse of {gated}"),
        ),
    ] {
        let d = step_of(&shown(g.0, g.1), &shown(i.0, i.1), &rules).unwrap_err();
        let want = [
            (
                "EQV0367".to_owned(),
                format!("bit 1 of the output port `c` is {ours} in gold and {theirs} in impl"),
            ),
            (
                "EQV0366".to_owned(),
                format!(
                    "the clock pin `ck` of the cell instance `u0` is on {ours} in gold and on \
                     {theirs} in impl"
                ),
            ),
        ];
        assert_eq!(d, want);
    }
    for k in [
        (None, false),
        (None, true),
        (rise, true),
        (fall, false),
        (fall, true),
    ] {
        let m = shown(k.0, k.1);
        step_of(&m, &m, &rules).unwrap_or_else(|d| panic!("{d:?}"));
    }
}

/// A port that is a clock in gold and data in the netlist, and the other way round.
#[test]
fn a_port_that_is_a_clock_in_one_design_only_is_refused() {
    let side = |port: &str| {
        let mut b = B::new("top");
        let (a, _, d) = (b.input("a", 1), b.input("b", 1), b.input("d", 1));
        let (_, q) = b.reg(a, d, 1);
        b.output("q", q);
        let y =
            b.0.ports
                .iter()
                .find(|p| p.name.key() == *port)
                .unwrap()
                .sig;
        b.output("y", y);
        model(vec![b.0])
    };
    let mut spec = list(&BOTH);
    spec.resets.clear();
    for (g, i, ours, theirs) in [
        ("a", "d", "`a`", "no clock"),
        ("d", "a", "no clock", "`a`"),
        ("a", "b", "`a`", "`b`"),
    ] {
        let d = step(&side(g), &side(i), &spec).unwrap_err();
        let text = format!("bit 0 of the output port `y` is {ours} in gold and {theirs} in impl");
        assert_eq!(d, [("EQV0367".to_owned(), text)]);
    }
    let s = step(&side("a"), &side("a"), &spec).unwrap();
    assert_eq!(s.compares.len(), 2);
    assert_eq!(s.compares[1].gold, s.compares[1].imp);
    // A port that only the netlist has is left out, as any other one.
    let mut gold = side("a");
    gold.modules[0].ports.pop();
    spec.ignored_outputs = vec!["y".to_owned()];
    assert_eq!(step(&gold, &side("b"), &spec).unwrap().compares.len(), 1);
}

/// What takes one bit of a clock gets one, and a vector of clocks as a word is no clock: a clock pin of two bits, an
/// `and` of a vector with the latches of its gates, and a part-select of the data beside a clock.
#[test]
fn a_vector_of_clocks_is_no_clock() {
    let code = |m: Model| step(&m, &m, &list(&BOTH)).unwrap_err();
    let mut m = top(&[On::A(Edge::Pos)], Some('a'));
    let t = &mut m.modules[0];
    let two = SigId(u32::try_from(t.sigs.len()).unwrap());
    t.sigs.push(sc_equiv_model::ir::Sig {
        width: 2,
        name: None,
    });
    let clk = t.regs[0].clk;
    t.nodes.push(sc_equiv_model::ir::Node {
        op: Op::Repl(2),
        args: vec![clk],
        out: two,
    });
    let pin = t.insts[0]
        .conns
        .iter_mut()
        .find(|c| c.port == "ck")
        .unwrap();
    pin.sig = two;
    let d = code(m);
    assert_eq!((d.len(), d[0].0.as_str()), (2, "EQV0344"), "{d:?}");

    let mut b = B::new("top");
    let clk = b.input("a", 1);
    let (_, _, en, d) = (
        b.input("b", 1),
        b.input("rst", 1),
        b.input("en", 2),
        b.input("d", 1),
    );
    let q = b.sig(2);
    b.0.latches.push(Latch {
        name: RegName::parse("en_q[1:0]").unwrap(),
        en: clk,
        en_level: Level::Low,
        d: en,
        q,
    });
    let clks = b.node(Op::Repl(2), &[clk], 2);
    let gated = b.node(Op::And, &[clks, q], 2);
    let one = b.node(Op::Slice { lo: 1, width: 1 }, &[gated], 1);
    let (_, r) = b.reg(one, d, 1);
    b.output("r", r);
    let d = code(model(vec![b.0]));
    assert!(d.iter().any(|d| d.0 == "EQV0314"), "{d:?}");

    // Bit 0 is the clock and the others are data.
    let mut b = B::new("top");
    let clk = b.input("a", 1);
    let (_, _, d) = (b.input("b", 1), b.input("rst", 1), b.input("d", 1));
    let two = b.node(Op::Concat, &[d, d, clk], 3);
    let data = b.node(Op::Slice { lo: 1, width: 2 }, &[two], 2);
    b.output("data", data);
    let right = model(vec![b.0]);
    step(&right, &right, &list(&BOTH)).unwrap();
    let mut b = B(right.modules.into_iter().next().unwrap());
    let one = b.node(Op::Slice { lo: 1, width: 1 }, &[two], 1);
    let (_, r) = b.reg(one, d, 1);
    b.output("r", r);
    let found = code(model(vec![b.0]));
    assert_eq!(found[0].0, "EQV0317", "{found:?}");
    assert!(found[0].1.contains("does not name the input port `d`"));
}

/// A top whose clock is bit `clk` of the input `tag` of three bits, with the other bits as data. The register on
/// it reads bit `d`.
fn tagged(clk: u32, d: u32) -> Model {
    let mut b = B::new("top");
    let (tag, _) = (b.input("tag", 3), b.input("rst", 1));
    let bit = |b: &mut B, lo| b.node(Op::Slice { lo, width: 1 }, &[tag], 1);
    let (clk, d) = (bit(&mut b, clk), bit(&mut b, d));
    let (r, q) = b.reg(clk, d, 1);
    b.0.regs[r].name = RegName::parse("q").unwrap();
    b.output("y", q);
    model(vec![b.0])
}

fn split(gold: &Model, imp: &Model, spec: &MiterSpec) -> [Model; 2] {
    let [mut g, mut i] = [gold.clone(), imp.clone()];
    sc_equiv_model::clock_bits::split([&mut g, &mut i], &spec.clock);
    [g, i]
}

/// The run names the clock by its bit. The other bits are inputs of the step.
#[test]
fn a_clock_is_a_bit_of_an_input_port() {
    let m = tagged(2, 0);
    let spec = list(&[("tag[2]", true, true)]);
    // Without the cut there is no such port, and the port as a whole is no clock.
    assert_eq!(step(&m, &m, &spec).unwrap_err()[0].0, "EQV0319");
    let d = step(&m, &m, &list(&[("tag", true, true)])).unwrap_err();
    assert_eq!(d[0].0, "EQV0319");
    assert!(d[0].1.contains("for example `tag[0]`"), "{}", d[0].1);
    let [g, i] = split(&m, &m, &spec);
    let names: Vec<String> = { g.modules[0].ports.iter().map(|p| p.name.key()) }.collect();
    assert_eq!(names, ["tag[0]", "tag[1]", "tag[2]", "rst", "y"]);
    let s = step(&g, &i, &spec).unwrap();
    let events: Vec<String> = s.clocks.events.iter().map(ToString::to_string).collect();
    assert_eq!(events, ["posedge tag[2]"]);
    for data in ["tag[0]", "tag[1]", "rst"] {
        input_index(&s.aig, data);
    }
    // Another bit is not the clock: the message names the bit that is.
    let other = list(&[("tag[1]", true, true)]);
    let [g, i] = split(&m, &m, &other);
    let d = step(&g, &i, &other).unwrap_err();
    assert_eq!(d[0].0, "EQV0317");
    assert!(d[0].1.contains("the input port `tag[2]`"), "{}", d[0].1);
    // Also when the port is not cut.
    let d = step(&m, &m, &list(&[("rst", true, true)])).unwrap_err();
    assert_eq!(d[0].0, "EQV0317");
    assert!(d[0].1.contains("the input port `tag[2]`"), "{}", d[0].1);
}

/// What `split` leaves alone: a text that is no bit of an input port of both designs, and a port with the name.
#[test]
fn a_port_is_cut_in_both_designs_or_in_none() {
    let m = tagged(2, 0);
    for no_bit in [
        "tag[3]", "tag[02]", "tag[+2]", "tag[]", "tag", "rst[1]", "y[0]", "[2]",
    ] {
        let [g, i] = split(&m, &m, &list(&[(no_bit, true, true)]));
        assert_eq!((&g, &i), (&m, &m), "{no_bit}");
    }
    let whole = top(&[On::A(Edge::Pos)], None);
    let spec = list(&[("tag[2]", true, true)]);
    assert_eq!(split(&m, &whole, &spec), [m.clone(), whole]);
    // An element of an array of ports has the name of a bit.
    let mut named = m.clone();
    let sig = named.modules[0].ports[1].sig;
    for name in ["tag[2]", "tag[0]"] {
        let mut b = B::new("top");
        b.input(name, 1);
        named.modules[0].ports[1] = b.0.ports[0].clone();
        named.modules[0].ports[1].sig = sig;
        assert_eq!(
            split(&m, &named, &spec),
            [m.clone(), named.clone()],
            "{name}"
        );
        assert_eq!(
            split(&named, &m, &spec),
            [named.clone(), m.clone()],
            "{name}"
        );
    }
}
