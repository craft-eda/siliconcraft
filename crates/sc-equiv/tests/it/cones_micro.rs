//! The check on random small modules whose clocks do more than clock registers, against a simulation of what happens at
//! each edge: registers on both edges of gated clocks, gates on inverses of gated clocks, and logic that reads clocks.
//!
//! The simulation ([`Sim`]) is written here and knows nothing of steps, events, enables of edges or what a latch
//! holds for one. It has nets with levels, latches that follow while they are open (IEEE 1800-2023
//! 9.2.2.3), and registers that run when the level of their clock net changes (9.4.2). It goes through every state that
//! the netlist reaches, with every input, every set of ports that change at one moment, and at each such
//! moment both levels that a reader of a clock can get: that from before and that from after it (4.8).
//!
//! - A proved bit has for each run of the netlist a run of gold with the same readings and the same values.
//! - A bit that a run shows to be different has a run of the netlist that no run of gold agrees with, whatever
//!   gold reads.

#![allow(
    clippy::unwrap_used,
    clippy::cast_possible_truncation,
    clippy::many_single_char_names,
    clippy::type_complexity,
    clippy::items_after_statements,
    clippy::too_many_lines,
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
    /// A seeded fault: a run counts as different for the one reading that it has.
    one_reading: bool,
}

const PLAIN: Shape = Shape {
    gated_data: false,
    one_reading: false,
};
const GATED: Shape = Shape {
    gated_data: true,
    one_reading: false,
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
                From::Port(_) => return false,
                From::Clock(_, _, Some(_)) => return true,
                From::Clock(j, _, None) => k = *j,
            }
        }
    };
    (0..d.clocks.len())
        .filter(|k| shape.gated_data || !is_gated(*k))
        .collect()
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
    let read = readable(&d, shape);
    for _ in 0..regs {
        d.flops.push(Flop {
            clock: r.below(d.clocks.len()),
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

/// Writes a design as a model. The seed decides how a gate is written.
fn write(d: &Design, r: &mut R, named: bool) -> Model {
    let mut m = Module {
        name: "top".to_owned(),
        ports: vec![],
        sigs: vec![],
        nodes: vec![],
        regs: vec![],
        latches: vec![],
        clock_gates: vec![],
        insts: vec![],
    };
    let sig = |m: &mut Module| {
        m.sigs.push(Sig {
            width: 1,
            name: None,
        });
        SigId(m.sigs.len() as u32 - 1)
    };
    let port = |m: &mut Module, name: &str, dir: Dir, sig: SigId| {
        let name = DeclName::parse(name).unwrap();
        m.ports.push(Port { name, dir, sig });
    };
    let mut inputs = Vec::new();
    for n in PORTS.iter().chain(&INPUTS) {
        let s = sig(&mut m);
        port(&mut m, n, Dir::In, s);
        inputs.push(s);
    }
    let (ports, inputs) = inputs.split_at(PORTS.len());
    let regs: Vec<SigId> = d.flops.iter().map(|_| sig(&mut m)).collect();
    let clocks: Vec<SigId> = { d.clocks.iter() }
        .map(|c| match c {
            From::Port(p) => ports[*p],
            From::Clock(..) => sig(&mut m),
        })
        .collect();
    let node = |m: &mut Module, op: Op, args: Vec<SigId>| {
        let out = sig(m);
        m.nodes.push(Node { op, args, out });
        out
    };
    struct At<'a> {
        inputs: &'a [SigId],
        regs: &'a [SigId],
        clocks: &'a [SigId],
    }
    fn put(m: &mut Module, e: &Ex, at: &At<'_>) -> SigId {
        let (op, args) = match e {
            Ex::In(k) => return at.inputs[*k],
            Ex::Reg(k) => return at.regs[*k],
            Ex::Clock(k) => return at.clocks[*k],
            Ex::Not(a) => (Op::Not, vec![put(m, a, at)]),
            Ex::Two(op, a, b) => (op.clone(), vec![put(m, a, at), put(m, b, at)]),
            Ex::Mux(of) => (
                Op::Mux {
                    form: SelectForm::Cond,
                },
                of.iter().map(|a| put(m, a, at)).collect(),
            ),
        };
        m.sigs.push(Sig {
            width: 1,
            name: None,
        });
        let out = SigId(m.sigs.len() as u32 - 1);
        m.nodes.push(Node { op, args, out });
        out
    }
    let at = At {
        inputs,
        regs: &regs,
        clocks: &clocks,
    };
    let bit = |v: bool| Bits4::repeat(if v { Bit4::One } else { Bit4::Zero }, 1);
    for (k, c) in d.clocks.iter().enumerate() {
        let From::Clock(on, inverted, gate) = c else {
            continue;
        };
        let mut clk = clocks[*on];
        if *inverted {
            clk = node(&mut m, Op::Not, vec![clk]);
        }
        let Some(e) = gate else {
            m.nodes.push(Node {
                op: Op::Concat,
                args: vec![clk],
                out: clocks[k],
            });
            continue;
        };
        let en = put(&mut m, e, &at);
        if r.pct(50) {
            let te = node(&mut m, Op::Const(bit(false)), vec![]);
            m.clock_gates.push(ClockGate {
                clk,
                en,
                te,
                gclk: clocks[k],
            });
        } else {
            let q = sig(&mut m);
            let name = if named {
                format!("l{k}")
            } else {
                "IQ".to_owned()
            };
            m.latches.push(Latch {
                name: RegName::parse(&name).unwrap(),
                en: clk,
                en_level: Level::Low,
                d: en,
                q,
            });
            m.nodes.push(Node {
                op: Op::And,
                args: vec![clk, q],
                out: clocks[k],
            });
        }
    }
    for (k, f) in d.flops.iter().enumerate() {
        let data = put(&mut m, &f.d, &at);
        let zero = node(&mut m, Op::Const(bit(false)), vec![]);
        m.regs.push(Reg {
            name: RegName::parse(&format!("r{k}")).unwrap(),
            clk: clocks[f.clock],
            edge: if f.falls { Edge::Neg } else { Edge::Pos },
            d: data,
            en: None,
            sync_rst: None,
            async_rst: f.reset.then_some((inputs[2], Level::High, zero)),
            init: Some(bit(f.init)),
            q: regs[k],
        });
    }
    for (k, o) in d.outs.iter().enumerate() {
        let s = put(&mut m, o, &at);
        // A port on a clock net compares waves, so the bit is made from it.
        let s = node(&mut m, Op::RedOr, vec![s]);
        port(&mut m, &format!("y{k}"), Dir::Out, s);
    }
    model(vec![m])
}

/// The state of a design at rest: the registers and what the latch of each clock holds, a bit each.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
struct Rest {
    regs: u32,
    held: u32,
}

/// What a moment looks like for the readers.
#[derive(Clone, Copy)]
struct View {
    levels: u32,
    inputs: u32,
    at: Rest,
}

struct Sim<'a>(&'a Design);

fn has(v: u32, k: usize) -> bool {
    v >> k & 1 == 1
}

fn set(v: &mut u32, k: usize, to: bool) {
    *v = *v & !(1 << k) | u32::from(to) << k;
}

impl Sim<'_> {
    fn ex(&self, e: &Ex, v: View) -> bool {
        match e {
            Ex::In(k) => has(v.inputs, *k),
            Ex::Reg(k) => has(v.at.regs, *k),
            Ex::Clock(k) => self.net(*k, v),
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

    /// The level of a clock net.
    fn net(&self, k: usize, v: View) -> bool {
        match &self.0.clocks[k] {
            From::Port(p) => has(v.levels, *p),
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
            From::Port(_) => false,
        }
    }

    /// Lets the open latches follow and the resets act until nothing changes.
    fn settle(&self, mut v: View) -> Rest {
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

    /// The ports `toggles` change at one moment. A reader gets the level from after it for the ports in `late`.
    fn edge(&self, v: View, (toggles, late): (u32, u32)) -> Rest {
        let after = v.levels ^ toggles;
        let read = View {
            levels: v.levels ^ (toggles & late),
            ..v
        };
        // A latch whose clock rises stops with the enable that its readers see at this moment. What is behind it
        // rises with it.
        let mut now = View { levels: after, ..v };
        let mut seen = read;
        for (k, e) in self.gates() {
            if !self.gate_clock(k, v) && self.gate_clock(k, now) {
                let e = self.ex(e, seen);
                set(&mut now.at.held, k, e);
                set(&mut seen.at.held, k, e);
            }
        }
        let mut regs = v.at.regs;
        for (k, f) in self.0.flops.iter().enumerate() {
            let (a, b) = (self.net(f.clock, v), self.net(f.clock, now));
            if a != b && b != f.falls {
                set(&mut regs, k, self.ex(&f.d, seen));
            }
        }
        now.at.regs = regs;
        self.settle(now)
    }

    /// The states at the start: a latch that is closed holds anything.
    fn starts(&self) -> BTreeSet<Rest> {
        let flops = self.0.flops.iter().zip(0..);
        let regs = flops.map(|(f, k)| u32::from(f.init) << k).sum();
        let n = self.0.clocks.len();
        (0..1 << n)
            .map(|held| Rest { regs, held })
            .map(|at| {
                let gates = self.gates().fold(0u32, |m, (k, _)| m | 1 << k);
                Rest {
                    held: at.held & gates,
                    ..at
                }
            })
            .collect()
    }
}

/// For each output whether some run of the netlist has no run of gold with the same values of it. With `same` gold
/// reads the clocks as the netlist does, else as it likes. `None` when there are too many states.
fn differs(gold: &Design, imp: &Design, same: bool) -> Option<Vec<bool>> {
    let (g, i) = (Sim(gold), Sim(imp));
    let all_inputs = 1u32 << INPUTS.len();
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
                let at = i.settle(view(at));
                let agree = |levels: u32, at: Rest, of: &mut dyn Iterator<Item = Rest>| {
                    let view = |at: Rest| View { levels, inputs, at };
                    let y = has(i.outs(view(at)), k);
                    let of = of.filter(|s| has(g.outs(view(*s)), k) == y);
                    of.collect::<BTreeSet<Rest>>()
                        .into_iter()
                        .collect::<Vec<Rest>>()
                };
                let of = agree(levels, at, &mut of.iter().map(|s| g.settle(view(*s))));
                if of.is_empty() {
                    wrong = true;
                    break 'run;
                }
                work.push((levels, at, of.clone()));
                for toggles in 1..1u32 << PORTS.len() {
                    for late in (0..1u32 << PORTS.len()).filter(|l| l & !toggles == 0) {
                        let after = levels ^ toggles;
                        let at = i.edge(view(at), (toggles, late));
                        let lates = (0..1u32 << PORTS.len())
                            .filter(|l| if same { *l == late } else { l & !toggles == 0 });
                        let mut next = lates
                            .flat_map(|l| of.iter().map(move |s| (l, *s)))
                            .map(|(l, s)| g.edge(view(s), (toggles, l)));
                        let of = agree(after, at, &mut next);
                        if of.is_empty() {
                            wrong = true;
                            break 'run;
                        }
                        work.push((after, at, of));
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
    let mut m = build(&gm, &im, &sp, &rules).unwrap();
    if shape.one_reading {
        m.races.clear();
    }
    let mut shown = vec![false; same.len()];
    for k in found.confirmed(&m).into_iter().flatten() {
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
