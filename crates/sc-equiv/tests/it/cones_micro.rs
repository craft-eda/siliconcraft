//! The check on random small modules whose clocks do more than clock registers, against a simulation of what happens at
//! each edge: registers on both edges of gated clocks, gates on inverses of gated clocks, logic that reads clocks, and
//! clocks that logic or a register makes.
//!
//! The simulation ([`Sim`]) is written here and knows nothing of steps, events, enables of edges or what a latch
//! holds for one. It has nets with levels, latches that follow while they are open (IEEE 1800-2023
//! 9.2.2.3), and registers that run when the level of their clock net changes (9.4.2). It goes through every state that
//! the netlist reaches, with every input, every set of ports that change at one moment, and at each such
//! moment both levels that a reader of a clock can get: that from before and that from after it (4.8).
//!
//! A made clock has its edges when its logic settles at another level. When the levels of the ports give the change, the
//! registers on it read what those on the port read. When registers give it, the processes on the clock
//! run before or after the other registers of that moment have their new values (4.7): both are taken. The registers of
//! one moment change together for each reader, as the page assumes.
//!
//! - A proved bit has for each run of the netlist a run of gold with the same readings and the same values.
//! - A bit that a run shows to be different has a run of the netlist that no run of gold agrees with, whatever
//!   gold reads.

#![allow(
    clippy::unwrap_used,
    clippy::cast_possible_truncation,
    clippy::many_single_char_names,
    clippy::type_complexity,
    reason = "small test designs"
)]

use std::collections::{BTreeMap, BTreeSet};

use sc_equiv::cones::testing::check_models;
use sc_equiv::model::ir::{
    Bit4, Bits4, ClockGate, DeclName, Dir, Edge, Latch, Level, Model, Module, Node, Op, Port, Reg,
    RegName, SelectForm, Sig, SigId,
};
use sc_equiv::model::miter::{MiterSpec, build};
use sc_equiv::model::rules::{Mutation, Rules};
use sc_equiv::model::seq::{ClockPort, ClockSpec};
use sc_equiv::model::step::one_step;

use crate::cones_random::{R, model};

/// The clock ports and the inputs.
const PORTS: [&str; 2] = ["ck", "cb"];
const INPUTS: [&str; 3] = ["i0", "i1", "rst"];

/// A function of one bit.
#[derive(Clone, Debug, PartialEq)]
enum Ex {
    In(usize),
    Reg(usize),
    /// The clock of that position, as data.
    Clock(usize),
    Not(Box<Ex>),
    Two(Op, Box<Ex>, Box<Ex>),
    Mux(Box<[Ex; 3]>),
}

/// Where a clock comes from.
#[derive(Clone, Debug, PartialEq)]
enum From {
    Port(usize),
    /// The clock of a position before it, its inverse with `true`, behind a gate with an enable or not.
    Clock(usize, bool, Option<Ex>),
    /// Logic that reads clocks before it, registers and inputs.
    Made(Ex),
}

#[derive(Clone, Debug, PartialEq)]
struct Flop {
    clock: usize,
    falls: bool,
    d: Ex,
    init: bool,
    /// Whether `rst` clears it at once.
    reset: bool,
}

/// A design. The first clocks are the ports.
#[derive(Clone, Debug, PartialEq)]
struct Design {
    clocks: Vec<From>,
    flops: Vec<Flop>,
    outs: Vec<Ex>,
}

/// What the readers of clocks are allowed to read.
#[derive(Clone, Copy)]
struct Shape {
    /// Whether logic reads clocks behind gates.
    gated_data: bool,
    /// Whether logic and registers make clocks.
    made: bool,
    /// A seeded fault: a run counts as different for the one reading that it has.
    one_reading: bool,
}

const PLAIN: Shape = Shape {
    gated_data: false,
    made: false,
    one_reading: false,
};
const GATED: Shape = Shape {
    gated_data: true,
    ..PLAIN
};
const MADE: Shape = Shape {
    made: true,
    ..PLAIN
};

fn leaf(r: &mut R, regs: usize, clocks: &[usize]) -> Ex {
    match r.below(10) {
        0..=3 => Ex::In(r.below(2)),
        4..=7 => Ex::Reg(r.below(regs)),
        _ if clocks.is_empty() => Ex::In(0),
        _ => Ex::Clock(clocks[r.below(clocks.len())]),
    }
}

fn ex(r: &mut R, depth: u32, regs: usize, clocks: &[usize]) -> Ex {
    if depth == 0 || r.pct(35) {
        return leaf(r, regs, clocks);
    }
    let mut of = || Box::new(ex(r, depth - 1, regs, clocks));
    let (a, b, c) = (of(), of(), of());
    match r.below(5) {
        0 => Ex::Not(a),
        1 => Ex::Two(Op::And, a, b),
        2 => Ex::Two(Op::Or, a, b),
        3 => Ex::Two(Op::Xor, a, b),
        _ => Ex::Mux(Box::new([*a, *b, *c])),
    }
}

/// The clocks of `d` that logic may read.
fn readable(d: &Design, shape: Shape) -> Vec<usize> {
    let is_gated = |mut k: usize| {
        loop {
            match &d.clocks[k] {
                From::Port(_) | From::Made(_) => return false,
                From::Clock(_, _, Some(_)) => return true,
                From::Clock(j, _, None) => k = *j,
            }
        }
    };
    (0..d.clocks.len())
        .filter(|k| shape.gated_data || !is_gated(*k))
        .collect()
}

fn reads_reg(e: &Ex, k: usize) -> bool {
    match e {
        Ex::In(_) | Ex::Clock(_) => false,
        Ex::Reg(j) => *j == k,
        Ex::Not(a) => reads_reg(a, k),
        Ex::Two(_, a, b) => reads_reg(a, k) || reads_reg(b, k),
        Ex::Mux(of) => of.iter().any(|e| reads_reg(e, k)),
    }
}

/// The logic of a made clock: a divider, a choice between two clocks, a gate without a latch, or anything.
fn made_clock(r: &mut R, regs: usize, clocks: &[usize]) -> Ex {
    let clock = |r: &mut R| Box::new(Ex::Clock(clocks[r.below(clocks.len())]));
    let reg = |r: &mut R| Ex::Reg(r.below(regs));
    match r.below(8) {
        0..=2 => reg(r),
        3..=4 => {
            let sel = if r.pct(70) { reg(r) } else { Ex::In(0) };
            let other = if r.pct(60) { *clock(r) } else { reg(r) };
            Ex::Mux(Box::new([sel, *clock(r), other]))
        }
        5 => Ex::Two(Op::And, clock(r), Box::new(reg(r))),
        6 => Ex::Two(Op::Or, clock(r), Box::new(reg(r))),
        _ => ex(r, 1, regs, clocks),
    }
}

fn gold(r: &mut R, shape: Shape) -> Design {
    let regs = 2 + r.below(2);
    let mut d = Design {
        clocks: vec![From::Port(0), From::Port(1)],
        flops: Vec::new(),
        outs: Vec::new(),
    };
    for _ in 0..=r.below(3) {
        let on = r.below(d.clocks.len());
        let gates = d
            .clocks
            .iter()
            .filter(|c| matches!(c, From::Clock(_, _, Some(_))));
        let gate = (gates.count() < 2 && r.pct(75)).then(|| {
            // An enable seldom reads a clock.
            let read = match r.below(8) {
                0 => vec![0, 1],
                1 if shape.gated_data => (0..d.clocks.len()).collect(),
                _ => vec![],
            };
            ex(r, 1, regs, &read)
        });
        d.clocks.push(From::Clock(on, r.pct(40), gate));
    }
    let first_made = d.clocks.len();
    if shape.made {
        for _ in 0..=r.below(2) {
            let logic = made_clock(r, regs, &readable(&d, shape));
            d.clocks.push(From::Made(logic));
        }
        // A gate or an inverter on one of them.
        if r.pct(30) {
            let on = first_made + r.below(d.clocks.len() - first_made);
            let gate = r.pct(60).then(|| ex(r, 1, regs, &[]));
            d.clocks.push(From::Clock(on, r.pct(50), gate));
        }
    }
    let read = readable(&d, shape);
    for k in 0..regs {
        // The registers that a made clock comes from are on ports for the most part, and divide.
        let makes = d.clocks[first_made..]
            .iter()
            .any(|c| matches!(c, From::Made(e) if reads_reg(e, k)));
        if makes && r.pct(80) {
            let own = Ex::Reg(k);
            let d_of = match r.below(4) {
                0 => Ex::In(0),
                1 => ex(r, 1, regs, &[]),
                _ => Ex::Not(Box::new(own)),
            };
            d.flops.push(Flop {
                clock: r.below(2),
                falls: r.pct(30),
                d: d_of,
                init: r.pct(30),
                reset: r.pct(20),
            });
            continue;
        }
        let made = d.clocks.len() - first_made;
        let clock = if made > 0 && r.pct(65) {
            first_made + r.below(made)
        } else {
            r.below(d.clocks.len())
        };
        d.flops.push(Flop {
            clock,
            falls: r.pct(40),
            d: ex(r, 2, regs, &read),
            init: r.pct(30),
            reset: r.pct(30),
        });
    }
    for _ in 0..2 {
        d.outs.push(ex(r, 2, regs, &read));
    }
    d.outs.push(Ex::Reg(r.below(regs)));
    d
}

/// Puts `to` in place of each read of clock `k` in `e`.
fn swap(e: &mut Ex, k: usize, to: &Ex) {
    match e {
        Ex::Clock(j) if *j == k => *e = to.clone(),
        Ex::In(_) | Ex::Reg(_) | Ex::Clock(_) => {}
        Ex::Not(a) => swap(a, k, to),
        Ex::Two(_, a, b) => [a, b].into_iter().for_each(|e| swap(e, k, to)),
        Ex::Mux(of) => of.iter_mut().for_each(|e| swap(e, k, to)),
    }
}

/// Puts an error at a gate into `d`, or another way to write it that is right in some places.
fn gate_error(r: &mut R, mut d: Design, kind: usize, shape: Shape) -> (Design, &'static str) {
    let regs = d.flops.len();
    let k = r.below(regs);
    let what = match kind {
        4 | 5 => {
            let is_gate = |k: &usize| matches!(d.clocks[*k], From::Clock(_, _, Some(_)));
            let gates: Vec<usize> = (0..d.clocks.len()).filter(is_gate).collect();
            if gates.is_empty() {
                return (d, "none");
            }
            let g = gates[r.below(gates.len())];
            let other = ex(r, 1, regs, &[]);
            if let From::Clock(_, inverted, Some(e)) = &mut d.clocks[g] {
                if r.pct(30) {
                    *inverted ^= true;
                } else {
                    *e = other;
                }
            }
            "gate"
        }
        6 | 7 => {
            // The closing edge of a gate in place of the enable that its latch holds: an enable in front of the data.
            let f = d.flops[k].clone();
            let From::Clock(on, inverted, Some(e)) = d.clocks[f.clock].clone() else {
                return (d, "none");
            };
            let own = Ex::Reg(k);
            let f = &mut d.flops[k];
            f.d = Ex::Mux(Box::new([e, f.d.clone(), own]));
            f.falls ^= inverted;
            f.clock = on;
            "enable"
        }
        8 | 9 if shape.gated_data => {
            // The clock and a flop that has the enable, in place of the gate where logic reads it.
            let is_gate = |k: &usize| matches!(d.clocks[*k], From::Clock(_, _, Some(_)));
            let gates: Vec<usize> = (0..d.clocks.len()).filter(is_gate).collect();
            let Some(g) = gates.first().copied() else {
                return (d, "none");
            };
            let From::Clock(on, inverted, Some(e)) = d.clocks[g].clone() else {
                return (d, "none");
            };
            d.flops.push(Flop {
                clock: on,
                falls: inverted,
                d: e,
                init: false,
                reset: false,
            });
            let mut clk = Box::new(Ex::Clock(on));
            if inverted {
                clk = Box::new(Ex::Not(clk));
            }
            let level = Ex::Two(Op::And, clk, Box::new(Ex::Reg(regs)));
            let all = d
                .outs
                .iter_mut()
                .chain(d.flops.iter_mut().map(|f| &mut f.d));
            all.for_each(|e| swap(e, g, &level));
            "flop"
        }
        _ => "none",
    };
    (d, what)
}

/// Puts an error at a made clock into `d`, or another way to write it.
fn made_error(r: &mut R, mut d: Design, kind: usize) -> (Design, &'static str) {
    let is_made = |k: &usize| matches!(d.clocks[*k], From::Made(_));
    let all: Vec<usize> = (0..d.clocks.len()).filter(is_made).collect();
    let k = all[r.below(all.len())];
    let From::Made(logic) = d.clocks[k].clone() else {
        return (d, "none");
    };
    let regs = d.flops.len();
    let what = match kind {
        0 => {
            // The clocks of a choice change places, or the clock its phase.
            d.clocks[k] = From::Made(match logic {
                Ex::Mux(of) => {
                    let [s, a, b] = *of;
                    Ex::Mux(Box::new([s, b, a]))
                }
                e => Ex::Not(Box::new(e)),
            });
            "select or phase"
        }
        1 => {
            // The registers on it move to another clock.
            let to = r.below(d.clocks.len());
            for f in d.flops.iter_mut().filter(|f| f.clock == k) {
                f.clock = to;
            }
            "merged"
        }
        2 | 3 => {
            // An enable on the clock of the divider in place of its output.
            let Ex::Reg(q) = logic else {
                return (d, "none");
            };
            let by = d.flops[q].clone();
            let next = by.d.clone();
            for (j, f) in d.flops.iter_mut().enumerate().filter(|(_, f)| f.clock == k) {
                let is = |falls: bool| {
                    let (now, then) = (Box::new(Ex::Reg(q)), Box::new(next.clone()));
                    let (low, high) = if falls { (then, now) } else { (now, then) };
                    Ex::Two(Op::And, high, Box::new(Ex::Not(low)))
                };
                f.d = Ex::Mux(Box::new([is(f.falls), f.d.clone(), Ex::Reg(j)]));
                (f.clock, f.falls) = (by.clock, by.falls);
            }
            "enable for a clock"
        }
        4 => {
            // A copy of the clock for one register, or its inverse.
            let inverse = r.pct(50);
            let e = if inverse {
                Ex::Not(Box::new(logic))
            } else {
                logic
            };
            d.clocks.push(From::Made(e));
            let last = d.clocks.len() - 1;
            if let Some(f) = d.flops.iter_mut().find(|f| f.clock == k) {
                f.clock = last;
                f.falls ^= inverse;
            }
            "copy"
        }
        5 => {
            // A register that has the level of the clock in place of its logic.
            d.flops.push(Flop {
                clock: r.below(2),
                falls: false,
                d: logic,
                init: false,
                reset: false,
            });
            d.clocks[k] = From::Made(Ex::Reg(regs));
            "register for logic"
        }
        _ => "none",
    };
    (d, what)
}

/// Another way to write the same design, and with some chance an error.
fn implement(r: &mut R, gold: &Design, shape: Shape) -> (Design, &'static str) {
    let mut d = gold.clone();
    let read = readable(&d, shape);
    let regs = d.flops.len();
    // A register on the inverse of a clock, at the other edge.
    for k in 0..d.flops.len() {
        if r.pct(20) {
            d.clocks.push(From::Clock(d.flops[k].clock, true, None));
            let f = &mut d.flops[k];
            (f.clock, f.falls) = (d.clocks.len() - 1, !f.falls);
        }
    }
    if shape.made && r.pct(60) {
        let kind = r.below(9);
        return made_error(r, d, kind);
    }
    let k = r.below(regs);
    let what = match r.below(12) {
        0 => {
            d.flops[k].falls ^= true;
            "edge"
        }
        1 => {
            d.flops[k].clock = r.below(d.clocks.len());
            "clock"
        }
        2 => {
            d.flops[k].d = ex(r, 2, regs, &read);
            "data"
        }
        3 => {
            let o = r.below(d.outs.len());
            d.outs[o] = ex(r, 2, regs, &read);
            "output"
        }
        kind @ 4..=9 => return gate_error(r, d, kind, shape),
        _ => "none",
    };
    (d, what)
}

/// A model as it is written, with the signals of the inputs after the ports, the registers and the clocks.
struct Writer {
    m: Module,
    inputs: Vec<SigId>,
    regs: Vec<SigId>,
    clocks: Vec<SigId>,
}

fn bit(v: bool) -> Bits4 {
    Bits4::repeat(if v { Bit4::One } else { Bit4::Zero }, 1)
}

impl Writer {
    fn new(d: &Design) -> Writer {
        let mut w = Writer {
            m: Module {
                name: "top".to_owned(),
                ports: vec![],
                sigs: vec![],
                nodes: vec![],
                regs: vec![],
                latches: vec![],
                clock_gates: vec![],
                insts: vec![],
            },
            inputs: vec![],
            regs: vec![],
            clocks: vec![],
        };
        let mut all = PORTS.iter().chain(&INPUTS).map(|n| {
            let s = w.sig();
            w.port(n, Dir::In, s);
            s
        });
        let ports: Vec<SigId> = all.by_ref().take(PORTS.len()).collect();
        let inputs = all.collect();
        w.inputs = inputs;
        w.regs = d.flops.iter().map(|_| w.sig()).collect();
        w.clocks = { d.clocks.iter() }
            .map(|c| match c {
                From::Port(p) => ports[*p],
                From::Clock(..) | From::Made(_) => w.sig(),
            })
            .collect();
        w
    }

    fn sig(&mut self) -> SigId {
        self.m.sigs.push(Sig {
            width: 1,
            name: None,
        });
        SigId(self.m.sigs.len() as u32 - 1)
    }

    fn port(&mut self, name: &str, dir: Dir, sig: SigId) {
        let name = DeclName::parse(name).unwrap();
        self.m.ports.push(Port { name, dir, sig });
    }

    fn node(&mut self, op: Op, args: Vec<SigId>) -> SigId {
        let out = self.sig();
        self.m.nodes.push(Node { op, args, out });
        out
    }

    fn put(&mut self, e: &Ex) -> SigId {
        let form = SelectForm::Cond;
        let (op, args) = match e {
            Ex::In(k) => return self.inputs[*k],
            Ex::Reg(k) => return self.regs[*k],
            Ex::Clock(k) => return self.clocks[*k],
            Ex::Not(a) => (Op::Not, vec![self.put(a)]),
            Ex::Two(op, a, b) => (op.clone(), vec![self.put(a), self.put(b)]),
            Ex::Mux(of) => (Op::Mux { form }, of.iter().map(|a| self.put(a)).collect()),
        };
        self.node(op, args)
    }

    /// Clock `k`: a gate is a node, or a latch with the name `latch` and an `and`.
    fn clock(&mut self, k: usize, from: &From, latch: Option<&str>) {
        if let From::Made(e) = from {
            let args = vec![self.put(e)];
            let (op, out) = (Op::Concat, self.clocks[k]);
            return self.m.nodes.push(Node { op, args, out });
        }
        let From::Clock(on, inverted, gate) = from else {
            return;
        };
        let (mut clk, out) = (self.clocks[*on], self.clocks[k]);
        if *inverted {
            clk = self.node(Op::Not, vec![clk]);
        }
        let Some(e) = gate else {
            let args = vec![clk];
            let op = Op::Concat;
            return self.m.nodes.push(Node { op, args, out });
        };
        let en = self.put(e);
        let Some(latch) = latch else {
            let te = self.node(Op::Const(bit(false)), vec![]);
            let gclk = out;
            return self.m.clock_gates.push(ClockGate { clk, en, te, gclk });
        };
        let q = self.sig();
        self.m.latches.push(Latch {
            name: RegName::parse(latch).unwrap(),
            en: clk,
            en_level: Level::Low,
            d: en,
            q,
        });
        let (op, args) = (Op::And, vec![clk, q]);
        self.m.nodes.push(Node { op, args, out });
    }

    fn flop(&mut self, k: usize, f: &Flop) {
        let d = self.put(&f.d);
        let zero = self.node(Op::Const(bit(false)), vec![]);
        self.m.regs.push(Reg {
            name: RegName::parse(&format!("r{k}")).unwrap(),
            clk: self.clocks[f.clock],
            edge: if f.falls { Edge::Neg } else { Edge::Pos },
            d,
            en: None,
            sync_rst: None,
            async_rst: f.reset.then_some((self.inputs[2], Level::High, zero)),
            init: Some(bit(f.init)),
            q: self.regs[k],
        });
    }
}

/// Writes a design as a model. The seed decides how a gate is written, and without `named` no latch has a name
/// of its own.
fn write(d: &Design, r: &mut R, named: bool) -> Model {
    let mut w = Writer::new(d);
    for (k, c) in d.clocks.iter().enumerate() {
        let own = format!("l{k}");
        let is_gate = matches!(c, From::Clock(_, _, Some(_)));
        let latch = (is_gate && r.pct(50)).then_some(if named { own.as_str() } else { "IQ" });
        w.clock(k, c, latch);
        if named && matches!(c, From::Made(_)) {
            let s = w.clocks[k];
            w.m.sigs[s.index()].name = Some(DeclName::parse(&format!("k{k}")).unwrap());
        }
    }
    for (k, f) in d.flops.iter().enumerate() {
        w.flop(k, f);
    }
    for (k, o) in d.outs.iter().enumerate() {
        let s = w.put(o);
        // A port on a clock net compares waves, so the bit is made from it.
        let s = w.node(Op::RedOr, vec![s]);
        w.port(&format!("y{k}"), Dir::Out, s);
    }
    model(vec![w.m])
}

/// The state of a design at rest: the registers, what the latch of each clock holds and the level that each made clock had
/// at its last edge, a bit each.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
struct Rest {
    regs: u32,
    held: u32,
    made: u32,
    /// Nothing happened yet: the made clocks have no level.
    fresh: bool,
}

/// What a moment looks like for the readers.
#[derive(Clone, Copy)]
struct View {
    levels: u32,
    inputs: u32,
    at: Rest,
}

/// When the processes on a made clock run whose edge the registers of a moment give.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Order {
    /// All before the other registers have their new values.
    Old,
    /// All after it.
    New,
    /// Each way that there is, for each clock on its own.
    Any,
}

struct Sim<'a>(&'a Design);

fn has(v: u32, k: usize) -> bool {
    v >> k & 1 == 1
}

fn set(v: &mut u32, k: usize, to: bool) {
    *v = *v & !(1 << k) | u32::from(to) << k;
}

/// The rounds of a moment at most. A design that goes on changes for ever.
const ROUNDS: u32 = 10;

impl Sim<'_> {
    fn ex(&self, e: &Ex, v: View) -> bool {
        match e {
            Ex::In(k) => has(v.inputs, *k),
            Ex::Reg(k) => has(v.at.regs, *k),
            Ex::Clock(k) => self.level(*k, v),
            Ex::Not(a) => !self.ex(a, v),
            Ex::Two(op, a, b) => {
                let (a, b) = (self.ex(a, v), self.ex(b, v));
                match op {
                    Op::And => a && b,
                    Op::Or => a || b,
                    _ => a != b,
                }
            }
            Ex::Mux(of) => self.ex(&of[if self.ex(&of[0], v) { 1 } else { 2 }], v),
        }
    }

    /// The level that logic reads of a clock net.
    fn level(&self, k: usize, v: View) -> bool {
        match &self.0.clocks[k] {
            From::Port(p) => has(v.levels, *p),
            From::Made(e) => self.ex(e, v),
            From::Clock(on, inverted, gate) => {
                let clk = self.level(*on, v) != *inverted;
                clk && (gate.is_none() || has(v.at.held, k))
            }
        }
    }

    /// The level of a clock net for what it clocks: a made clock has the one of its last edge.
    fn net(&self, k: usize, v: View) -> bool {
        match &self.0.clocks[k] {
            From::Port(p) => has(v.levels, *p),
            From::Made(_) => has(v.at.made, k),
            From::Clock(on, inverted, gate) => {
                let clk = self.net(*on, v) != *inverted;
                clk && (gate.is_none() || has(v.at.held, k))
            }
        }
    }

    /// The gates with their enables, and the level of the clock of each.
    fn gates(&self) -> impl Iterator<Item = (usize, &Ex)> {
        let all = self.0.clocks.iter().enumerate();
        all.filter_map(|(k, c)| match c {
            From::Clock(_, _, Some(e)) => Some((k, e)),
            _ => None,
        })
    }

    fn gate_clock(&self, k: usize, v: View) -> bool {
        match &self.0.clocks[k] {
            From::Clock(on, inverted, _) => self.net(*on, v) != *inverted,
            From::Port(_) | From::Made(_) => false,
        }
    }

    /// The levels that the logic of the made clocks gives.
    fn made(&self, v: View) -> u32 {
        let mut out = 0;
        for (k, c) in self.0.clocks.iter().enumerate() {
            if let From::Made(e) = c {
                set(&mut out, k, self.ex(e, v));
            }
        }
        out
    }

    fn has_made(&self) -> bool {
        self.0.clocks.iter().any(|c| matches!(c, From::Made(_)))
    }

    /// Lets the open latches follow and the resets act until nothing changes.
    fn follow(&self, mut v: View) -> Rest {
        for _ in 0..16 {
            let before = v.at;
            for (k, e) in self.gates() {
                if !self.gate_clock(k, v) {
                    let e = self.ex(e, v);
                    set(&mut v.at.held, k, e);
                }
            }
            for (k, f) in self.0.flops.iter().enumerate() {
                if f.reset && has(v.inputs, 2) {
                    set(&mut v.at.regs, k, false);
                }
            }
            if v.at == before {
                break;
            }
        }
        v.at
    }

    fn outs(&self, v: View) -> u32 {
        let outs = self.0.outs.iter().zip(0..);
        outs.map(|(o, k)| u32::from(self.ex(o, v)) << k).sum()
    }

    /// The clock nets go from `before` to `now`, and all that they clock reads `read`. A latch whose clock rises stops with
    /// the enable that its readers see at this moment, and what is behind it rises with it. Gives the state
    /// after it: that of `now` with what the clocked registers take.
    fn clocked(&self, before: View, mut now: View, mut read: View) -> Rest {
        for (k, e) in self.gates() {
            if !self.gate_clock(k, before) && self.gate_clock(k, now) {
                let e = self.ex(e, read);
                set(&mut now.at.held, k, e);
                set(&mut read.at.held, k, e);
            }
        }
        let mut regs = now.at.regs;
        for (k, f) in self.0.flops.iter().enumerate() {
            let (a, b) = (self.net(f.clock, before), self.net(f.clock, now));
            if a != b && b != f.falls {
                // The process looks at its reset first, so an active one keeps the register clear.
                let is_clear = f.reset && has(now.inputs, 2);
                set(&mut regs, k, !is_clear && self.ex(&f.d, read));
            }
        }
        now.at.regs = regs;
        now.at
    }

    /// The states after the edges of the made clocks that the state `now` gives. `old` is what the registers of the
    /// moment before it read.
    fn react(&self, old: Option<View>, now: View, order: Order, rounds: u32) -> Option<Vec<Rest>> {
        if rounds == 0 {
            return None;
        }
        let (mut now, mut old) = (now, old);
        let regs = now.at.regs;
        let before_reset = now;
        now.at = self.follow(now);
        if now.at.regs != regs {
            // A reset is the cause: a process can run before the others are clear.
            old = Some(before_reset);
        }
        let ready = self.made(now);
        let changes = ready ^ now.at.made;
        if changes == 0 {
            return Some(vec![now.at]);
        }
        let with = |v: View, of: u32| {
            let made = v.at.made ^ of;
            let at = Rest { made, ..v.at };
            View { at, ..v }
        };
        let mut out = Vec::new();
        if let Some(read) = old.filter(|_| order != Order::New) {
            let mut of = changes;
            while of != 0 {
                let at = self.clocked(now, with(now, of), read);
                out.extend(self.react(old, View { at, ..now }, order, rounds - 1)?);
                if order == Order::Old {
                    return Some(out);
                }
                of = (of - 1) & changes;
            }
        }
        let at = self.clocked(now, with(now, changes), now);
        out.extend(self.react(Some(now), View { at, ..now }, order, rounds - 1)?);
        Some(out)
    }

    /// The states after the inputs became those of `v`. The first time a made clock may have an edge from x: with `begins`.
    fn inputs(&self, mut v: View, order: Order, begins: bool) -> Option<Vec<Rest>> {
        if !v.at.fresh {
            return self.react(None, v, order, ROUNDS);
        }
        v.at.fresh = false;
        for _ in 0..4 {
            v.at.made = self.made(v);
            v.at = self.follow(v);
        }
        let mut out = Vec::new();
        let made = self.made(v);
        for (k, _) in { self.0.clocks.iter() }
            .enumerate()
            .filter(|c| matches!(c.1, From::Made(_)))
        {
            set(&mut v.at.made, k, has(made, k) != begins);
        }
        out.extend(self.react(None, v, order, ROUNDS)?);
        Some(out)
    }

    /// The states after the ports `toggles` change at one moment. A reader gets the level from after it for the ports in
    /// `late`.
    fn edge(&self, v: View, (toggles, late): (u32, u32), order: Order) -> Option<Vec<Rest>> {
        let after = v.levels ^ toggles;
        let read = View {
            levels: v.levels ^ (toggles & late),
            ..v
        };
        // The latches of the gates on the ports, then the made clocks that read the levels.
        let mut now = View { levels: after, ..v };
        let mut seen = read;
        for (k, e) in self.gates() {
            if !self.gate_clock(k, v) && self.gate_clock(k, now) {
                let e = self.ex(e, seen);
                set(&mut now.at.held, k, e);
                set(&mut seen.at.held, k, e);
            }
        }
        now.at.made = self.made(now);
        let at = self.clocked(v, now, seen);
        self.react(Some(seen), View { at, ..now }, order, ROUNDS)
    }

    /// The states at the start: a latch that is closed holds anything.
    fn starts(&self) -> BTreeSet<Rest> {
        let flops = self.0.flops.iter().zip(0..);
        let regs = flops.map(|(f, k)| u32::from(f.init) << k).sum();
        let n = self.0.clocks.len();
        let gates = self.gates().fold(0u32, |m, (k, _)| m | 1 << k);
        (0..1 << n)
            .map(|held: u32| Rest {
                regs,
                held: held & gates,
                made: 0,
                fresh: true,
            })
            .collect()
    }
}

/// For each output whether some run of the netlist has no run of gold with the same values of it. With `same` gold
/// reads the clocks as the netlist does and runs the processes on made clocks in the same order, else as it likes. `None`
/// when there are too many states, or a design that never settles.
fn differs(gold: &Design, imp: &Design, same: bool) -> Option<Vec<bool>> {
    let (g, i) = (Sim(gold), Sim(imp));
    let all_inputs = 1u32 << INPUTS.len();
    let one = [(Order::New, false)];
    let four = [Order::New, Order::Old].map(|o| [false, true].map(|b| (o, b)));
    let orders = |is_start: bool| -> Vec<(Order, bool)> {
        if g.has_made() || i.has_made() {
            let all = four.into_iter().flatten();
            all.filter(|(_, b)| is_start || !b).collect()
        } else {
            one.to_vec()
        }
    };
    let of_gold = |own: (Order, bool)| -> Vec<(Order, bool)> {
        if same {
            vec![own]
        } else {
            vec![(Order::Any, false), (Order::Any, true)]
        }
    };
    let mut out = Vec::new();
    for k in 0..gold.outs.len() {
        // The levels, the state of the netlist and the states of gold that agree so far.
        type Place = (u32, Rest, Vec<Rest>);
        let mut seen: BTreeSet<Place> = BTreeSet::new();
        let mut work: Vec<Place> = Vec::new();
        for levels in 0..1 << PORTS.len() {
            let of: Vec<Rest> = g.starts().into_iter().collect();
            work.extend(i.starts().into_iter().map(|at| (levels, at, of.clone())));
        }
        let mut wrong = false;
        'run: while let Some(place) = work.pop() {
            if !seen.insert(place.clone()) {
                continue;
            }
            if seen.len() > 6000 {
                return None;
            }
            let (levels, at, of) = place;
            for inputs in 0..all_inputs {
                let view = |at: Rest| View { levels, inputs, at };
                let agree = |levels: u32, at: Rest, of: Vec<Rest>| {
                    let view = |at: Rest| View { levels, inputs, at };
                    let y = has(i.outs(view(at)), k);
                    let of = of.into_iter().filter(|s| has(g.outs(view(*s)), k) == y);
                    of.collect::<BTreeSet<Rest>>()
                        .into_iter()
                        .collect::<Vec<Rest>>()
                };
                // The states of the netlist and those of gold after a change of the inputs.
                let mut settled: Vec<(Rest, Vec<Rest>)> = Vec::new();
                for own in orders(at.fresh) {
                    let theirs = of_gold(own);
                    let mut next = Vec::new();
                    for s in &of {
                        for (order, begins) in &theirs {
                            next.extend(g.inputs(view(*s), *order, *begins)?);
                        }
                    }
                    for at in i.inputs(view(at), own.0, own.1)? {
                        settled.push((at, agree(levels, at, next.clone())));
                    }
                }
                settled.sort();
                settled.dedup();
                for (at, of) in settled {
                    if of.is_empty() {
                        wrong = true;
                        break 'run;
                    }
                    work.push((levels, at, of.clone()));
                    for toggles in 1..1u32 << PORTS.len() {
                        for late in (0..1u32 << PORTS.len()).filter(|l| l & !toggles == 0) {
                            let after = levels ^ toggles;
                            let lates: Vec<u32> = (0..1u32 << PORTS.len())
                                .filter(|l| if same { *l == late } else { l & !toggles == 0 })
                                .collect();
                            for own in orders(false) {
                                let order = if same { own.0 } else { Order::Any };
                                let mut next = Vec::new();
                                for l in &lates {
                                    for s in &of {
                                        next.extend(g.edge(view(*s), (toggles, *l), order)?);
                                    }
                                }
                                for at in i.edge(view(at), (toggles, late), own.0)? {
                                    let of = agree(after, at, next.clone());
                                    if of.is_empty() {
                                        wrong = true;
                                        break 'run;
                                    }
                                    work.push((after, at, of));
                                }
                            }
                        }
                    }
                }
            }
        }
        out.push(wrong);
    }
    Some(out)
}

fn spec() -> MiterSpec {
    let port = |p: &&str| ClockPort {
        port: (*p).to_owned(),
        pos: true,
        neg: true,
    };
    MiterSpec {
        clock: ClockSpec::Several(PORTS.iter().map(port).collect()),
        resets: vec![],
        // Every register has an initial value, and the simulation compares from the start on.
        reset_steps: 0,
        start_pairs: vec![],
        constants: vec![],
        ignored_outputs: vec![],
        clock_pairs: None,
    }
}

/// What the cases were.
#[derive(Default, Debug)]
struct Seen {
    refused: BTreeMap<String, u32>,
    large: u32,
    decided: u32,
    /// The bits that are proved, and those that differ in some run, by the error of the netlist.
    bits: BTreeMap<&'static str, [u32; 3]>,
    /// The cases without a difference in which all bits are proved, and the others of them.
    whole: [u32; 2],
    /// The bits that a run shows to differ for every reading, and those with a difference that no run shows.
    shown: u32,
    hidden: u32,
    levels: u32,
    held: u32,
    /// The cases with made clocks of the two designs that are one.
    made: u32,
}

/// One case with the rules `rules`. An error says what the check says and the simulation does not.
fn case(seed: u64, shape: Shape, rules: Rules, n: &mut Seen) -> Result<(), String> {
    let mut rng = R(seed);
    let r = &mut rng;
    let g = gold(r, shape);
    let (i, what) = implement(r, &g, shape);
    let named = r.pct(50);
    let (gm, im) = (write(&g, r, true), write(&i, r, named));
    let sp = spec();
    let found = match check_models(&gm, &im, &sp, &rules, seed, &[]) {
        Ok(f) => f,
        Err(d) => {
            let code = d[0].code().as_str().to_owned();
            *n.refused.entry(code).or_default() += 1;
            return Ok(());
        }
    };
    let step = one_step(&gm, &im, &sp, &rules, &BTreeSet::new()).unwrap();
    n.levels += u32::from(!step.levels.is_empty());
    n.held += u32::from(step.gold.len() > g.flops.len());
    let (Some(same), Some(any)) = (differs(&g, &i, true), differs(&g, &i, false)) else {
        n.large += 1;
        return Ok(());
    };
    n.decided += 1;
    let bad = |k: usize, why: &str| {
        let table = &found.table;
        Err(format!(
            "seed {seed} ({what}): bit {k} {why}\n{g:?}\n{i:?}\n{table}"
        ))
    };
    let count = n.bits.entry(what).or_default();
    for k in 0..same.len() {
        // What differs whatever gold reads differs for the same readings too.
        assert!(!any[k] || same[k], "seed {seed}: bit {k}");
        count[0] += u32::from(found.proved[k]);
        count[1] += u32::from(same[k]);
        count[2] += u32::from(any[k]);
        if found.proved[k] && same[k] {
            return bad(k, "is proved, and a run differs");
        }
    }
    if !same.contains(&true) {
        n.whole[usize::from(found.proved.contains(&false))] += 1;
    }
    let accepted = found.files.check(&found.files.certificate, &found.proved);
    if let Err(why) = accepted {
        return bad(0, &format!("has a certificate that is refused: {why}"));
    }
    n.made += u32::from(step.made.iter().any(|m| m.is_paired));
    let sp = MiterSpec {
        clock_pairs: found.clock_pairs.clone(),
        ..sp
    };
    let mut m = build(&gm, &im, &sp, &rules).unwrap();
    if shape.one_reading {
        m.races.clear();
    }
    let mut shown = vec![false; same.len()];
    let on_miter = found.shown_on(&m, 0);
    for k in { found.confirmed(&m).into_iter().flatten() }.chain(on_miter) {
        if !any[k] {
            return bad(k, "is shown to differ, and gold can agree");
        }
        shown[k] = true;
    }
    n.shown += shown.iter().filter(|s| **s).count() as u32;
    n.hidden += u32::from((0..any.len()).any(|k| any[k] && !shown[k]));
    Ok(())
}

fn cases(shape: Shape) -> Seen {
    let env = |name: &str, d: u64| std::env::var(name).map_or(d, |v| v.parse().unwrap());
    let (from, runs) = (env("SC_CONES_SEED", 1), env("SC_CONES_RUNS", 100));
    let mut n = Seen::default();
    for seed in from..from + runs {
        if let Err(why) = case(seed, shape, Rules::exact(), &mut n) {
            panic!("{why}");
        }
    }
    println!("{n:?}");
    let least = u32::try_from(runs / 100).unwrap();
    for (what, k) in [
        ("decided", n.decided / 50),
        ("with a level", n.levels / 5),
        ("with an enable that a latch holds", n.held / 5),
        ("proved in all bits", n.whole[0] / 10),
        ("shown to differ", n.shown / 4),
    ] {
        let least = if shape.made { least / 3 } else { least };
        assert!(k >= least, "too few cases {what}: {n:?}");
    }
    n
}

/// Whether the simulation finds a case in which the check with the seeded fault `fault` says something wrong.
fn is_seen(fault: Mutation, shape: Shape) -> bool {
    let rules = Rules::mutated(fault);
    let mut n = Seen::default();
    (1..400).any(|seed| case(seed, shape, rules, &mut n).is_err())
}

/// A rule that is wrong proves a wrong netlist, or takes a right one for a wrong one.
#[test]
fn a_wrong_rule_for_the_closing_edge_is_seen() {
    let shape = PLAIN;
    assert!(is_seen(Mutation::HeldEnableOfNow, shape));
}

/// As [`a_bit_proved_with_levels_and_held_enables_has_no_difference_at_any_edge`], with clocks that logic and registers make.
#[test]
fn a_bit_proved_with_made_clocks_has_no_difference_at_any_edge() {
    let n = cases(MADE);
    assert!(n.made > 0, "{n:?}");
}

/// The same for a gated clock that logic reads. The latch of its gate follows its enable until the edge.
#[test]
fn a_wrong_rule_for_a_gated_clock_as_data_is_seen() {
    let shape = GATED;
    assert!(is_seen(Mutation::GatedLevelReadsHeld, shape));
    assert!(is_seen(Mutation::GatedLevelReadsNext, shape));
}

/// A run that differs for one reading of a clock at its edge is no difference when gold can read the other level.
#[test]
fn a_run_with_one_reading_only_is_seen() {
    let shape = Shape {
        one_reading: true,
        ..PLAIN
    };
    let mut n = Seen::default();
    let mut wrong = (1..400).map(|seed| case(seed, shape, Rules::exact(), &mut n));
    let why = wrong.find_map(Result::err).unwrap();
    assert!(
        why.contains("is shown to differ, and gold can agree"),
        "{why}"
    );
}

/// As [`a_bit_proved_with_levels_and_held_enables_has_no_difference_at_any_edge`], with logic that reads gated clocks.
#[test]
fn a_bit_proved_with_gated_clocks_as_data_has_no_difference_at_any_edge() {
    cases(GATED);
}

/// `SC_CONES_RUNS` and `SC_CONES_SEED` as in `cones_random`.
#[test]
fn a_bit_proved_with_levels_and_held_enables_has_no_difference_at_any_edge() {
    cases(PLAIN);
}
