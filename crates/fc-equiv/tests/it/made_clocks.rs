//! Clocks that logic, a register or a cell makes: small designs written by hand, right netlists and wrong ones, and for
//! each rule about such clocks a design that is wrong without it. `cones_micro` holds random ones to a simulation.

#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "small test designs"
)]

use fc_equiv::cones::testing::{Found, check_models};
use fc_equiv::model::ir::{
    Bit4, Bits4, CellTarget, ClockGate, Conn, DeclName, Dir, Edge, Inst, InstTarget, Level, Model,
    Op, SigId, net_inst_name,
};
use fc_equiv::model::miter::{MiterSpec, build};
use fc_equiv::model::rules::{Mutation, Rules};
use fc_equiv::model::seq::{ClockPort, ClockSpec};

use crate::cones_random::{B, MUX, model};

/// A design with the clocks `ck` and `cb`, the reset `rst` and the data `d` and `en`.
struct Top {
    b: B,
    ck: SigId,
    cb: SigId,
    rst: SigId,
    d: SigId,
    en: SigId,
}

fn top() -> Top {
    let mut b = B::new("top");
    let [ck, cb, rst, d, en] = ["ck", "cb", "rst", "d", "en"].map(|n| b.input(n, 1));
    Top {
        b,
        ck,
        cb,
        rst,
        d,
        en,
    }
}

impl Top {
    /// A register `name` on the rising edge of `clk` that starts at 0.
    fn reg(&mut self, name: &str, clk: SigId, d: SigId) -> SigId {
        let q = self.b.sig(1);
        self.reg_to(name, (clk, Edge::Pos), d, q);
        q
    }

    fn reg_to(&mut self, name: &str, (clk, edge): (SigId, Edge), d: SigId, q: SigId) {
        let r = self.b.reg(name, clk, d, q);
        r.edge = edge;
        r.init = Some(Bits4::new(vec![Bit4::Zero]));
    }

    /// A register `name` that divides `clk` by two.
    fn divider(&mut self, name: &str, clk: SigId) -> SigId {
        let q = self.b.sig(1);
        let next = self.not(q);
        self.reg_to(name, (clk, Edge::Pos), next, q);
        q
    }

    fn not(&mut self, s: SigId) -> SigId {
        self.b.node(Op::Not, &[s], 1)
    }

    fn mux(&mut self, s: SigId, a: SigId, b: SigId) -> SigId {
        self.b.node(MUX, &[s, a, b], 1)
    }

    fn name(&mut self, s: SigId, name: &str) {
        self.b.0.sigs[s.index()].name = Some(DeclName::parse(name).unwrap());
    }

    /// The output `y`, a copy of `s`.
    fn end(mut self, s: SigId) -> Model {
        let y = self.b.node(Op::Concat, &[s], 1);
        self.b.output("y", y);
        model(vec![self.b.0])
    }
}

fn spec() -> MiterSpec {
    let port = |p: &str| ClockPort {
        port: p.to_owned(),
        pos: true,
        neg: true,
    };
    MiterSpec {
        clock: ClockSpec::Several(vec![port("ck"), port("cb")]),
        resets: vec![],
        reset_steps: 0,
        start_pairs: vec![],
        constants: vec![],
        ignored_outputs: vec![],
        clock_pairs: None,
    }
}

/// What the check says about the output `y`: whether it is proved, and whether a run shows a difference.
fn verdict_with(gold: &Model, imp: &Model, spec: &MiterSpec, rules: Rules) -> (bool, bool, Found) {
    let found = check_models(gold, imp, spec, &rules, 1, &[]).unwrap();
    found
        .files
        .check(&found.files.certificate, &found.proved)
        .unwrap();
    let spec = MiterSpec {
        clock_pairs: found.clock_pairs.clone(),
        ..spec.clone()
    };
    let m = build(gold, imp, &spec, &rules).unwrap();
    let shown = found.shown_on(&m, spec.reset_steps);
    (found.proved[0], shown.contains(&0), found)
}

fn verdict(gold: &Model, imp: &Model) -> (bool, bool) {
    let (proved, shown, _) = verdict_with(gold, imp, &spec(), Rules::exact());
    (proved, shown)
}

const PROVED: (bool, bool) = (true, false);
const DIFFERENT: (bool, bool) = (false, true);
const UNDECIDED: (bool, bool) = (false, false);

/// `r <= d` on `ck` and `q <= r` on a clock that `f` makes, at its rising edge or the falling one.
fn on_clock(edge: Edge, f: impl Fn(&mut Top) -> SigId) -> Model {
    let mut t = top();
    let (ck, d) = (t.ck, t.d);
    let r = t.reg("r", ck, d);
    let clk = f(&mut t);
    let q = t.b.sig(1);
    t.reg_to("q", (clk, edge), r, q);
    t.end(q)
}

fn div(t: &mut Top) -> SigId {
    let ck = t.ck;
    t.divider("div", ck)
}

#[test]
fn a_divided_clock_is_proved_and_its_other_phase_differs() {
    let gold = on_clock(Edge::Pos, div);
    assert_eq!(verdict(&gold, &gold), PROVED);
    // The divider stores the inverse, and the netlist inverts it again.
    let inverse = on_clock(Edge::Pos, |t| {
        let q = t.b.sig(1);
        let next = t.not(q);
        let ck = t.ck;
        t.reg_to("n", (ck, Edge::Pos), next, q);
        t.b.0.regs.last_mut().unwrap().init = Some(Bits4::new(vec![Bit4::One]));
        t.not(q)
    });
    let (proved, shown) = verdict(&gold, &inverse);
    // No name says that `n` is the inverse of `div`, so the claim about the clock can stay open.
    assert!(!shown, "{proved}");
    let phase = on_clock(Edge::Pos, |t| {
        let q = div(t);
        t.not(q)
    });
    assert_eq!(verdict(&gold, &phase), DIFFERENT);
    assert_eq!(verdict(&gold, &on_clock(Edge::Neg, div)), DIFFERENT);
    // The inverse of the clock at the other edge.
    let both = on_clock(Edge::Neg, |t| {
        let q = div(t);
        t.not(q)
    });
    assert_eq!(verdict(&gold, &both), PROVED);
}

#[test]
fn a_choice_between_two_clocks_is_proved_and_a_swapped_select_differs() {
    let choice = |swap: bool, sel: fn(&mut Top) -> SigId| {
        on_clock(Edge::Pos, move |t| {
            let s = sel(t);
            let (a, b) = if swap { (t.cb, t.ck) } else { (t.ck, t.cb) };
            let k = t.mux(s, a, b);
            t.name(k, "k");
            k
        })
    };
    let by_register = |t: &mut Top| {
        let (ck, en) = (t.ck, t.en);
        t.reg("s", ck, en)
    };
    let by_input = |t: &mut Top| t.en;
    for sel in [by_register, by_input] {
        assert_eq!(verdict(&choice(false, sel), &choice(false, sel)), PROVED);
        assert_eq!(verdict(&choice(false, sel), &choice(true, sel)), DIFFERENT);
    }
}

/// The netlist has several clocks for one of gold, or the other way round, and one is the inverse.
#[test]
fn clocks_with_one_value_are_one_clock() {
    let design = |names: [&str; 2], inverse: bool| {
        let mut t = top();
        let (ck, d, en) = (t.ck, t.d, t.en);
        let s = t.reg("s", ck, en);
        let mut last = d;
        let mut clocks = Vec::new();
        for (k, name) in names.iter().enumerate() {
            if k == 0 || *name != names[0] {
                let mut c = t.b.node(Op::And, &[ck, s], 1);
                if inverse && k == 1 {
                    c = t.not(c);
                }
                t.name(c, name);
                clocks.push(c);
            }
            let clk = *clocks.last().unwrap();
            let q = t.b.sig(1);
            let edge = if inverse && k == 1 {
                Edge::Neg
            } else {
                Edge::Pos
            };
            t.reg_to(&format!("q{k}"), (clk, edge), last, q);
            last = q;
        }
        t.end(last)
    };
    let one = design(["a", "a"], false);
    for two in [design(["b", "c"], false), design(["b", "c"], true)] {
        assert_eq!(verdict(&one, &two), PROVED);
        assert_eq!(verdict(&two, &one), PROVED);
        assert_eq!(verdict(&two, &two), PROVED);
    }
}

/// `q` takes `r` when the divider goes up: gold on the divided clock, the netlist on `ck` with an enable.
fn enable_for_clock() -> [Model; 2] {
    let gold = on_clock(Edge::Pos, div);
    let mut t = top();
    let (ck, d) = (t.ck, t.d);
    let r = t.reg("r", ck, d);
    let k = div(&mut t);
    let rises = t.not(k);
    let q = t.b.sig(1);
    let next = t.mux(rises, r, q);
    t.reg_to("q", (ck, Edge::Pos), next, q);
    [gold, t.end(q)]
}

/// The netlist takes the old value of `r`, which gold may take too: the processes have no order. So it is no
/// difference, and no claim says that it is right.
#[test]
fn an_enable_in_place_of_a_divided_clock_is_undecided() {
    let [gold, imp] = enable_for_clock();
    assert_eq!(verdict(&gold, &imp), UNDECIDED);
}

/// A gate on a divided clock, and logic that reads it.
#[test]
fn a_gate_on_a_divided_clock_is_proved_and_a_wrong_enable_differs() {
    let design = |wrong: bool, edge: Edge, as_data: bool| {
        let mut t = top();
        let (ck, d, input) = (t.ck, t.d, t.en);
        let r = t.reg("r", ck, d);
        let e = t.reg("e", ck, input);
        let clk = div(&mut t);
        let te = t.b.bit(Bit4::Zero);
        let gclk = t.b.sig(1);
        let en = if wrong { r } else { e };
        t.b.0.clock_gates.push(ClockGate { clk, en, te, gclk });
        let q = t.b.sig(1);
        t.reg_to("q", (gclk, edge), r, q);
        let y = if as_data {
            t.b.node(Op::Xor, &[q, gclk], 1)
        } else {
            q
        };
        t.end(y)
    };
    for edge in [Edge::Pos, Edge::Neg] {
        for as_data in [false, true] {
            let gold = design(false, edge, as_data);
            assert_eq!(verdict(&gold, &gold), PROVED, "{edge:?} {as_data}");
            let wrong = design(true, edge, as_data);
            assert_eq!(verdict(&gold, &wrong), DIFFERENT, "{edge:?} {as_data}");
        }
    }
}

/// The enable of a gate must not read the clock of the gate, also when a register makes it.
#[test]
fn an_enable_that_reads_the_made_clock_of_its_gate_is_refused() {
    let mut t = top();
    let (d, en) = (t.d, t.en);
    let clk = div(&mut t);
    let te = t.b.bit(Bit4::Zero);
    let gclk = t.b.sig(1);
    let en = t.b.node(Op::Or, &[clk, en], 1);
    t.b.0.clock_gates.push(ClockGate { clk, en, te, gclk });
    let q = t.reg("q", gclk, d);
    let gold = t.end(q);
    let e = check_models(&gold, &gold, &spec(), &Rules::exact(), 1, &[]).unwrap_err();
    assert_eq!(e[0].code().as_str(), "EQV0369", "{e:?}");
}

/// A divider that its reset starts, with one edge of one clock in the run and a phase, as designs have it.
#[test]
fn a_divider_with_a_reset_needs_no_edge_in_the_phase() {
    let design = |reset_q: bool| {
        let mut t = top();
        let (ck, rst, d) = (t.ck, t.rst, t.d);
        let zero = t.b.bit(Bit4::Zero);
        let q = t.b.sig(1);
        let next = t.not(q);
        t.b.reg("div", ck, next, q).async_rst = Some((rst, Level::High, zero));
        let r = t.b.sig(1);
        t.b.reg("r", ck, d, r).async_rst = Some((rst, Level::High, zero));
        let y = t.b.sig(1);
        let reg = t.b.reg("q", q, r, y);
        if reset_q {
            reg.async_rst = Some((rst, Level::High, zero));
        }
        t.end(y)
    };
    let spec = MiterSpec {
        clock: ClockSpec::Several(vec![ClockPort {
            port: "ck".to_owned(),
            pos: true,
            neg: true,
        }]),
        resets: vec![("rst".to_owned(), Level::High)],
        reset_steps: 2,
        ..spec()
    };
    let gold = design(true);
    let (proved, shown, found) = verdict_with(&gold, &gold, &spec, Rules::exact());
    assert!(proved && !shown, "{}", found.table);
    assert!(found.defined[0]);
    // Without the reset the register has any start, and the netlist may have another one.
    let (proved, shown, _) = verdict_with(&gold, &design(false), &spec, Rules::exact());
    assert_eq!((proved, shown), DIFFERENT);
}

/// The clock pin of a cell that is not modelled.
#[test]
fn a_cell_on_a_made_clock_has_the_same_clock_in_both_designs() {
    let design = |wrong: bool, named: bool| {
        let mut t = top();
        let (d, cb) = (t.d, t.cb);
        let mut clk = if named && wrong { t.en } else { div(&mut t) };
        if named {
            // Logic, no wiring for the clock trace.
            clk = t.b.node(Op::RedAnd, &[clk], 1);
            t.name(clk, "k");
        } else if wrong {
            clk = t.divider("other", cb);
        }
        let o = t.b.sig(1);
        let mut target = CellTarget::new("BOX").with_dep("o", &[]);
        target.clock_pins = std::sync::Arc::from(["ck".to_owned()]);
        let conn = |port: &str, dir, sig| Conn {
            port: port.to_owned(),
            dir,
            sig,
        };
        t.b.0.insts.push(Inst {
            name: net_inst_name("u0").unwrap(),
            target: InstTarget::Cell(target),
            conns: vec![
                conn("i", Dir::In, d),
                conn("o", Dir::Out, o),
                conn("ck", Dir::In, clk),
            ],
        });
        t.end(o)
    };
    // The names say that the clocks are one, or nothing does.
    for named in [false, true] {
        let gold = design(false, named);
        assert_eq!(verdict(&gold, &gold), PROVED);
        let wrong = design(true, named);
        assert_eq!(verdict(&gold, &wrong), UNDECIDED, "{named}");
        // The cell rests on the claims about its clock. A pin without a pair has one that nothing proves.
        let fault = Mutation::MadeClockValueUnchecked;
        assert_eq!(proves_with(fault, &gold, &wrong), named);
    }
}

/// The output of a cell can be a clock, as that of a cell that generates one.
#[test]
fn the_output_of_a_cell_can_be_a_clock() {
    let design = |other: bool| {
        let mut t = top();
        let (d, en) = (t.d, t.en);
        let o = t.b.sig(1);
        let i = if other { t.not(en) } else { en };
        t.b.cell(i, o, true);
        let q = t.reg("q", o, d);
        t.end(q)
    };
    let gold = design(false);
    assert_eq!(verdict(&gold, &gold), PROVED);
    assert!(!verdict(&gold, &design(true)).0);
}

/// Whether `y` is proved with the seeded fault, when it is not with the rules as they are.
fn proves_with(fault: Mutation, gold: &Model, imp: &Model) -> bool {
    let (proved, _) = verdict(gold, imp);
    assert!(!proved);
    verdict_with(gold, imp, &spec(), Rules::mutated(fault)).0
}

/// Two clocks with one name and another value.
#[test]
fn mutation_made_clock_value_unchecked_is_caught() {
    let gold = on_clock(Edge::Pos, |t| {
        let k = div(t);
        let s = t.en;
        let k = t.b.node(Op::And, &[k, s], 1);
        t.name(k, "k");
        k
    });
    let imp = on_clock(Edge::Pos, |t| {
        let k = div(t);
        let s = t.en;
        let k = t.b.node(Op::Or, &[k, s], 1);
        t.name(k, "k");
        k
    });
    assert_eq!(verdict(&gold, &imp), DIFFERENT);
    assert!(proves_with(Mutation::MadeClockValueUnchecked, &gold, &imp));
}

/// Gold is x where the netlist has the divider: it may choose the value, and a clock that is x is no clock.
#[test]
fn mutation_made_clock_may_be_x_is_caught() {
    let gold = on_clock(Edge::Pos, |t| {
        let k = div(t);
        let (s, x) = (t.en, t.b.bit(Bit4::X));
        let k = t.mux(s, k, x);
        t.name(k, "k");
        k
    });
    let imp = on_clock(Edge::Pos, |t| {
        let k = div(t);
        let k = t.b.node(Op::RedOr, &[k], 1);
        t.name(k, "k");
        k
    });
    assert_eq!(verdict(&gold, &imp), UNDECIDED);
    assert!(proves_with(Mutation::MadeClockMayBeX, &gold, &imp));
}

/// The netlist reads the level of `ck` in its clock, where it makes no difference to the settled value.
#[test]
fn mutation_made_clock_ports_ignored_is_caught() {
    let gold = on_clock(Edge::Pos, |t| {
        let k = div(t);
        let k = t.b.node(Op::RedOr, &[k], 1);
        t.name(k, "k");
        k
    });
    let imp = on_clock(Edge::Pos, |t| {
        let k = div(t);
        let ck = t.ck;
        let not = t.not(ck);
        let a = t.b.node(Op::And, &[ck, k], 1);
        let b = t.b.node(Op::And, &[not, k], 1);
        let k = t.b.node(Op::Or, &[a, b], 1);
        t.name(k, "k");
        k
    });
    assert_eq!(verdict(&gold, &imp), UNDECIDED);
    assert!(proves_with(Mutation::MadeClockPortsIgnored, &gold, &imp));
}

/// Dividers of two ports.
#[test]
fn mutation_made_clock_shared_unpaired_is_caught() {
    let gold = on_clock(Edge::Pos, div);
    let imp = on_clock(Edge::Pos, |t| {
        let cb = t.cb;
        t.divider("other", cb)
    });
    assert_eq!(verdict(&gold, &imp), DIFFERENT);
    assert!(proves_with(Mutation::MadeClockSharedUnpaired, &gold, &imp));
}

/// A run with an edge that no divider makes shows a difference where there is none.
#[test]
fn mutation_made_clock_edges_free_is_caught() {
    let [gold, imp] = enable_for_clock();
    let rules = Rules::mutated(Mutation::MadeClockEdgesFree);
    assert!(verdict_with(&gold, &imp, &spec(), rules).1);
}

/// A run in which `q` takes the new value of `r` shows a difference to a netlist that takes the old one.
#[test]
fn mutation_made_clock_one_order_is_caught() {
    let [gold, imp] = enable_for_clock();
    let rules = Rules::mutated(Mutation::MadeClockOneOrder);
    assert!(verdict_with(&gold, &imp, &spec(), rules).1);
}
