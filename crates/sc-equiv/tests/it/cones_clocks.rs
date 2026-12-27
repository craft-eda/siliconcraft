//! The check on random small modules with two clock ports and both edges, against the exact answer.
//!
//! The modules are those of `cones_random`, with each register on one of the edges and each cell
//! that is not modelled on one of the ports. The netlist can have a register on another clock or edge, a
//! gate on the wrong clock, a pair of registers of two clocks in one flop, or a synchronous reset for an
//! asynchronous one.
//!
//! The exact answer is made without the encoding of several clocks: each edge becomes a clock gate with an
//! input as its enable in a model with one clock ([`onto_one_clock`]), and [`runs`] goes through all sets of edges in
//! all states that a run reaches. The miter has to give the same answer for every bit, and then the checks
//! of `cones_random` hold the result, the certificate and spoiled certificates to it.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::single_match_else,
    clippy::cast_possible_truncation,
    reason = "small test designs"
)]

use std::collections::{BTreeMap, BTreeSet};

use sc_equiv::aig::aig::Node as ANode;
use sc_equiv::aig::{Aig, Init, Lit};
use sc_equiv::model::ir::{
    Bit4, Bits4, ClockGate, Dir, Edge, InstTarget, Level, Model, Node, Op, Port, Sig, SigId,
};
use sc_equiv::model::miter::{Miter, MiterSpec};
use sc_equiv::model::rules::Rules;
use sc_equiv::model::seq::{ClockPort, ClockSpec};
use sc_equiv::model::step::one_step;

use sc_equiv::cones::Fault;
use sc_equiv::cones::testing::check_models;

use crate::cones_random::{
    B, Case, Count, MUX, R, Starts, assert_both_sums, draw_clocks, model, one, pattern, run_inputs,
    sweep, word,
};

/// The clock ports of the modules.
pub const PORTS: [&str; 2] = ["clk", "ck2"];

/// A clock edge: the port and whether it is the falling one.
pub type Event = (usize, bool);

/// The clocks of the run: both ports with both edges.
pub fn both_ports() -> ClockSpec {
    let port = |p: &&str| ClockPort {
        port: (*p).to_owned(),
        pos: true,
        neg: true,
    };
    ClockSpec::Several(PORTS.iter().map(port).collect())
}

/// The signal of the clock port `p` of the top.
pub fn port_sig(m: &Model, p: usize) -> SigId {
    let mut ports = m.modules[0].ports.iter();
    ports
        .find(|x| x.name.to_string() == PORTS[p])
        .expect("a clock port")
        .sig
}

/// The port that `clk` of the top comes from, and the gates on the way, the last one first.
fn root(m: &Model, mut clk: SigId) -> (usize, Vec<usize>) {
    let mut gates = Vec::new();
    loop {
        if let Some(p) = (0..PORTS.len()).find(|p| port_sig(m, *p) == clk) {
            return (p, gates);
        }
        let k = m.modules[0].clock_gates.iter().position(|g| g.gclk == clk);
        let k = k.expect("a clock gate");
        gates.push(k);
        clk = m.modules[0].clock_gates[k].clk;
    }
}

/// Puts the registers and cells of a model with the one clock `clk` on edges of two clocks. The registers of
/// a gated clock are on a rising edge.
pub fn spread(r: &mut R, m: &mut Model) {
    let top = &mut m.modules[0];
    top.sigs.push(Sig {
        width: 1,
        name: None,
    });
    let second = SigId(top.sigs.len() as u32 - 1);
    top.ports.push(Port {
        name: sc_equiv::model::ir::DeclName::parse(PORTS[1]).unwrap(),
        dir: Dir::In,
        sig: second,
    });
    let clk = top.ports[0].sig;
    let of = [clk, second];
    let edges: &[Event] = match r.below(10) {
        0..=3 => &[(0, false), (1, false)],
        4 | 5 => &[(0, false), (0, true)],
        6 => &[(0, false), (1, true)],
        7 | 8 => &[(0, false), (1, false), (0, true)],
        _ => &[(1, false)],
    };
    for i in 0..top.regs.len() {
        let first = top.regs[i].clk;
        let mut at = first;
        let mut last = None;
        while at != clk && at != second {
            let k = top.clock_gates.iter().position(|g| g.gclk == at).unwrap();
            last = Some(k);
            at = top.clock_gates[k].clk;
        }
        let (port, falls) = edges[r.below(edges.len())];
        match last {
            Some(k) => top.clock_gates[k].clk = of[port],
            None => {
                top.regs[i].clk = of[port];
                top.regs[i].edge = if falls { Edge::Neg } else { Edge::Pos };
            }
        }
    }
    let mut child = None;
    for inst in &mut top.insts {
        let (port, falls) = edges[r.below(edges.len())];
        match &mut inst.target {
            InstTarget::Module(_) => {
                for c in inst.conns.iter_mut().filter(|c| c.port == "clk") {
                    c.sig = of[port];
                }
                child = Some(falls);
            }
            InstTarget::Cell(t) if r.below(100) < 60 => {
                t.clock_pins = std::sync::Arc::from(["ck".to_owned()]);
                inst.conns.push(sc_equiv::model::ir::Conn {
                    port: "ck".to_owned(),
                    dir: Dir::In,
                    sig: of[port],
                });
            }
            InstTarget::Cell(_) => {}
        }
    }
    if let (Some(true), Some(m)) = (child, m.modules.get_mut(1)) {
        m.regs.iter_mut().for_each(|r| r.edge = Edge::Neg);
    }
}

/// The edges that the registers of `m` are on, and the ports of the clock pins of its cells.
fn used(m: &Model) -> (BTreeSet<Event>, BTreeSet<usize>) {
    let falls = |e: Edge| e == Edge::Neg;
    let top = &m.modules[0];
    let regs = top.regs.iter().map(|r| (root(m, r.clk).0, falls(r.edge)));
    let mut events: BTreeSet<Event> = regs.collect();
    let mut pins = BTreeSet::new();
    for i in &top.insts {
        for c in &i.conns {
            match &i.target {
                InstTarget::Module(_) if c.port == "clk" => {
                    let port = root(m, c.sig).0;
                    events.extend(m.modules[1].regs.iter().map(|r| (port, falls(r.edge))));
                }
                InstTarget::Cell(t) if t.clock_pins.contains(&c.port) => {
                    pins.insert(root(m, c.sig).0);
                }
                InstTarget::Module(_) | InstTarget::Cell(_) => {}
            }
        }
    }
    (events, pins)
}

/// The events of a run on both models.
pub fn events(g: &Model, i: &Model) -> Vec<Event> {
    let ((mut all, mut pins), (more, other)) = (used(g), used(i));
    all.extend(more);
    pins.extend(other);
    for p in pins {
        if !all.contains(&(p, false)) && !all.contains(&(p, true)) {
            all.insert((p, false));
        }
    }
    all.into_iter().collect()
}

/// The model with one clock, in which event `k` of `events` is a clock gate with the input `t<k>` as its
/// enable. A register without an edge holds then, and its asynchronous reset acts all the same.
fn onto_one_clock(m: &Model, events: &[Event]) -> Model {
    let mut out = m.clone();
    let clk = port_sig(m, 0);
    let roots: Vec<(usize, Vec<usize>)> =
        m.modules[0].regs.iter().map(|r| root(m, r.clk)).collect();
    let child: Vec<Option<usize>> = { m.modules[0].insts.iter() }
        .map(|i| {
            let c = i.conns.iter().find(|c| c.port == "clk")?;
            Some(root(m, c.sig).0)
        })
        .collect();
    let top = &mut out.modules[0];
    let sig = |sigs: &mut Vec<Sig>| {
        sigs.push(Sig {
            width: 1,
            name: None,
        });
        SigId(sigs.len() as u32 - 1)
    };
    let zero = sig(&mut top.sigs);
    top.nodes.push(Node {
        op: Op::Const(Bits4::new(vec![Bit4::Zero])),
        args: vec![],
        out: zero,
    });
    let mut gated: BTreeMap<Event, SigId> = BTreeMap::new();
    for (k, e) in events.iter().enumerate() {
        let (en, gclk) = (sig(&mut top.sigs), sig(&mut top.sigs));
        top.ports.push(Port {
            name: sc_equiv::model::ir::DeclName::parse(&format!("t{k}")).unwrap(),
            dir: Dir::In,
            sig: en,
        });
        top.clock_gates.push(ClockGate {
            clk,
            en,
            te: zero,
            gclk,
        });
        gated.insert(*e, gclk);
    }
    for (reg, (port, gates)) in top.regs.iter_mut().zip(roots) {
        let on = gated[&(port, reg.edge == Edge::Neg)];
        match gates.last() {
            Some(k) => top.clock_gates[*k].clk = on,
            None => reg.clk = on,
        }
        reg.edge = Edge::Pos;
    }
    let falls = m
        .modules
        .get(1)
        .is_some_and(|m| m.regs[0].edge == Edge::Neg);
    for (i, port) in top.insts.iter_mut().zip(child) {
        for c in &mut i.conns {
            if let Some(p) = port.filter(|_| c.port == "clk") {
                c.sig = gated[&(p, falls)];
            }
            if c.port == "ck" {
                c.sig = clk;
            }
        }
    }
    top.ports.retain(|p| p.name.to_string() != PORTS[1]);
    if let Some(m) = out.modules.get_mut(1) {
        m.regs.iter_mut().for_each(|r| r.edge = Edge::Pos);
    }
    out
}

/// The latches, the count of each event in four bits each and the level of each port.
type At = (u64, u32, u32);

/// Which bads of `model` and which targets of `cover` a run reaches in which the phase has each event `steps`
/// times, with the resets active, and the edges of one port alternate. `pins` says which bads count
/// in the phase too. With `always` each step has all events: nothing happens between two edges of one
/// clock without an asynchronous reset.
fn runs(
    aig: &Aig,
    (events, always): (&[Event], bool),
    spec: &MiterSpec,
    pins: &[bool],
) -> Vec<bool> {
    let latches = aig.latches();
    let at: BTreeMap<u32, usize> = latches.iter().map(|l| l.var).zip(0..).collect();
    let named = run_inputs(aig);
    let inputs: BTreeMap<u32, usize> = named.iter().map(|i| i.1).zip(0..).collect();
    let place = |name: &str| named.iter().position(|i| i.0 == name);
    let ticks: Vec<Option<usize>> = (0..events.len()).map(|k| place(&format!("t{k}"))).collect();
    let resets: Vec<(usize, bool)> = { spec.resets.iter() }
        .filter_map(|(n, l)| Some((place(n)?, *l == Level::High)))
        .collect();
    // The model has one clock, and the inputs of the events say what an edge of it does. So it has its
    // edge in every step.
    let own = place(&format!("posedge {}", PORTS[0]));
    let mut seen: BTreeSet<At> = BTreeSet::new();
    let mut stack: Vec<At> = Vec::new();
    let free: Vec<usize> = (0..latches.len())
        .filter(|k| latches[*k].init == Init::Free)
        .collect();
    let base: u64 = { latches.iter().enumerate() }
        .filter(|(_, l)| l.init == Init::One)
        .map(|(k, _)| 1u64 << k)
        .sum();
    for s in 0..1u64 << free.len() {
        let state = { free.iter().enumerate() }.fold(base, |a, (i, k)| a | (s >> i & 1) << k);
        for level in 0..1 << PORTS.len() {
            stack.push((state, 0, level));
            seen.insert((state, 0, level));
        }
    }
    let lanes = 1usize << inputs.len();
    let mut bad = vec![false; aig.bads().len()];
    while let Some((state, counts, levels)) = stack.pop() {
        let count = |k: usize| counts >> (4 * k) & 15;
        let phase = (0..events.len()).any(|k| count(k) < spec.reset_steps);
        for block in 0..lanes.div_ceil(64) {
            let v = sweep(aig, &mut |k| match at.get(&k) {
                Some(l) if state >> l & 1 == 1 => u64::MAX,
                Some(_) => 0,
                None => inputs.get(&k).map_or(0, |i| pattern(*i, block)),
            });
            let bads: Vec<u64> = aig.bads().iter().map(|(_, l)| word(&v, *l)).collect();
            let next: Vec<u64> = latches.iter().map(|l| word(&v, l.next)).collect();
            for lane in 0..lanes.min(64) {
                let given = |k: usize| pattern(k, block) >> lane & 1 == 1;
                // An input that nothing reads is not there: its event says nothing.
                let on = |k: usize| ticks[k].is_none_or(given);
                if own.is_some_and(|k| !given(k)) {
                    continue;
                }
                if phase && resets.iter().any(|(k, high)| given(*k) != *high) {
                    continue;
                }
                let mut to = (0u64, counts, levels);
                let mut fits = true;
                for (k, (port, falls)) in events.iter().enumerate() {
                    fits &= !always || on(k);
                    if !on(k) {
                        continue;
                    }
                    let both = events.contains(&(*port, !falls));
                    let level = levels >> port & 1 == 1;
                    fits &= !both || level == *falls;
                    if both {
                        to.2 ^= 1 << port;
                    }
                    if count(k) < spec.reset_steps {
                        to.1 += 1 << (4 * k);
                    }
                }
                if !fits {
                    continue;
                }
                for ((b, w), pin) in bad.iter_mut().zip(&bads).zip(pins) {
                    *b |= w >> lane & 1 == 1 && (!phase || *pin);
                }
                to.0 = { next.iter().enumerate() }.fold(0, |a, (k, w)| a | (w >> lane & 1) << k);
                if seen.insert(to) {
                    stack.push(to);
                }
            }
        }
    }
    bad
}

/// The exact answer: for each compared bit whether a run shows a difference, and whether one defines
/// it. `None` for models that are too large.
pub fn exact(
    (g, i): (&Model, &Model),
    spec: &MiterSpec,
    starts: &Starts,
) -> Option<(Vec<bool>, Vec<bool>)> {
    use sc_equiv::model::miter::BadKind;
    let events = events(g, i);
    let is_async = |m: &Model| {
        let mut regs = m.modules.iter().flat_map(|m| &m.regs);
        regs.any(|r| r.async_rst.is_some())
    };
    let always = events.len() == 1 && !is_async(g) && !is_async(i);
    let models = [g, i].map(|m| onto_one_clock(m, &events));
    let one = MiterSpec {
        clock: ClockSpec::One {
            port: PORTS[0].to_owned(),
            edge: Edge::Pos,
        },
        reset_steps: 0,
        ..spec.clone()
    };
    let m: Miter = starts.miter(&models[0], &models[1], &one, Rules::exact());
    let most = |a: &Aig| a.latches().len() <= 18 && run_inputs(a).len() <= 14;
    if !most(&m.model) || !most(&m.cover) {
        return None;
    }
    let pins: Vec<bool> = { m.outputs.iter() }
        .map(|o| o.kind == BadKind::CellInput)
        .collect();
    Some((
        runs(&m.model, (&events, always), spec, &pins),
        runs(&m.cover, (&events, always), spec, &pins),
    ))
}

/// What the cases of the test have.
#[derive(Default, Debug)]
pub struct Seen {
    pub cases: u32,
    pub one_event: u32,
    pub two_ports: u32,
    pub two_edges: u32,
    pub three_events: u32,
    pub cell_clock: u32,
    /// The netlists that are refused: a clock pin on another clock.
    pub other_pin: u32,
    pub gate: u32,
    /// The seeded errors, by what they are, and those with a reachable difference.
    pub errors: BTreeMap<&'static str, [u32; 2]>,
    /// The right netlists of each kind that are proved in all bits.
    pub right: u32,
    pub right_proved: u32,
    /// Those of them with a claim about the reset phase, and with a register that waits for an edge.
    pub right_reset: u32,
    pub right_waits: u32,
    /// With several events and a proof that rests on a fact.
    pub on_facts: u32,
}

/// `SC_CONES_RUNS` and `SC_CONES_SEED` as in `cones_random`.
#[test]
fn a_bit_proved_with_several_clocks_has_no_reachable_difference() {
    let env = |name: &str, d: u64| std::env::var(name).map_or(d, |v| v.parse().unwrap());
    let (from, runs) = (env("SC_CONES_SEED", 1), env("SC_CONES_RUNS", 150));
    let (mut n, mut seen) = (Count::default(), Seen::default());
    for seed in from..from + runs {
        let Some((case, errors)) = draw_clocks(seed, &mut n, &mut seen) else {
            continue;
        };
        let events = events(&case.gold, &case.imp);
        let before = n.decided;
        let proved = n.all_proved;
        let differ = n.differ;
        let (in_phase, waits) = (n.in_phase, n.waits);
        let on_facts = n.on_facts;
        one(seed, Some(case), &mut n);
        if n.decided == before {
            continue;
        }
        seen.cases += 1;
        let ports: BTreeSet<usize> = events.iter().map(|e| e.0).collect();
        seen.one_event += u32::from(events.len() == 1);
        seen.two_ports += u32::from(ports.len() == 2);
        seen.two_edges += u32::from(events.len() > ports.len());
        seen.three_events += u32::from(events.len() > 2);
        seen.on_facts += (n.on_facts - on_facts) * u32::from(events.len() > 1);
        for e in &errors {
            let c = seen.errors.entry(e).or_default();
            c[0] += 1;
            c[1] += n.differ - differ;
        }
        if n.differ == differ && events.len() > 1 {
            seen.right += 1;
            seen.right_proved += n.all_proved - proved;
            seen.right_reset += (n.in_phase - in_phase) * (n.all_proved - proved);
            seen.right_waits += (n.waits - waits) * (n.all_proved - proved);
        }
    }
    println!("{seen:?}\n{n:?}");
    assert_both_sums(&n, runs);
    let least = u32::try_from(runs / 100).unwrap();
    let error = |name: &str| seen.errors.get(name).copied().unwrap_or_default();
    for (what, k) in [
        ("with two clocks", seen.two_ports / 8),
        ("with both edges", seen.two_edges / 6),
        ("with three events", seen.three_events / 4),
        ("with one event", seen.one_event / 2),
        ("with a clock pin", seen.cell_clock / 5),
        ("with a gate in the netlist", seen.gate / 5),
        ("right and proved", seen.right_proved / 4),
        (
            "with a register on the other clock that differ",
            error("clock")[1],
        ),
        (
            "with a register on the other edge that differ",
            error("edge")[1],
        ),
        ("with a certificate that is spoiled", n.spoiled / 100),
    ] {
        assert!(k >= least, "too few runs {what}: {seen:?}\n{n:?}");
    }
    let many = u32::MAX * u32::from(runs < 5000);
    for (what, k) in [
        ("refused for a clock pin", seen.other_pin),
        (
            "with a gate on the wrong clock that differ",
            error("gate")[1],
        ),
        (
            "with a merged pair of two clocks that differ",
            error("merged")[1],
        ),
        ("with another reset that differ", error("reset")[1]),
        ("with a chosen value", n.chosen),
        ("with the entry of a flop", n.flop_entry),
        ("proved on a fact", seen.on_facts),
        ("right after an edge in the phase", seen.right_waits),
        ("right with a claim about the phase", seen.right_reset),
    ] {
        assert!(
            k.saturating_add(many) >= 1,
            "no run {what}: {seen:?}\n{n:?}"
        );
    }
}

/// The miter from reset gives the exact answer, for the starts of `starts`.
pub fn check_miter(
    seed: u64,
    models: (&Model, &Model),
    spec: &MiterSpec,
    starts: &Starts,
    (bad, cover): (&[bool], &[bool]),
) {
    if !matches!(spec.clock, ClockSpec::Several(_)) {
        return;
    }
    let Some((b, c)) = exact(models, spec, starts) else {
        return;
    };
    assert_eq!(b, bad, "seed {seed}: the miter shows other differences");
    assert_eq!(c, cover, "seed {seed}: the cover model defines other bits");
}

/// A module in which only the claim of a register about a step without the edge needs a fact. The fact stays in the
/// certificate, and the checker accepts it.
#[test]
fn a_fact_that_only_a_step_without_the_edge_needs_stays() {
    let (mut n, mut seen) = (Count::default(), Seen::default());
    let number = 21_025_653;
    let case = draw_clocks(number, &mut n, &mut seen).map(|c| c.0);
    assert!(case.is_some());
    one(number, case, &mut n);
}

/// A literal of the netlist side reads no edge of a clock but in the next value of a register.
#[test]
fn the_step_has_the_edges_in_the_next_values_only() {
    let (mut n, mut seen, mut several) = (Count::default(), Seen::default(), 0);
    for seed in 0..60 {
        let Some((case, _)) = draw_clocks(seed, &mut n, &mut seen) else {
            continue;
        };
        let Case {
            gold,
            imp,
            spec,
            rules,
            ..
        } = &case;
        let Ok(s) = one_step(gold, imp, spec, rules, &BTreeSet::new()) else {
            continue;
        };
        several += u32::from(!s.ticks.is_empty());
        let edges: BTreeSet<u32> = s.ticks.iter().map(|t| t.input.var()).collect();
        let reads = |l: Lit| {
            let mut stack = vec![l.var()];
            let mut seen = BTreeSet::new();
            let mut out = BTreeSet::new();
            while let Some(v) = stack.pop() {
                if edges.contains(&v) {
                    out.insert(v);
                }
                if let (true, Some(ANode::And(a, b))) = (seen.insert(v), s.aig.node(v)) {
                    stack.extend([a.var(), b.var()]);
                }
            }
            out
        };
        for c in &s.compares {
            for l in [c.gold, c.undefined, c.imp] {
                assert!(reads(l).is_empty(), "seed {seed}: {c:?}");
            }
        }
        for (g, on) in s.gold.iter().zip(&s.gold_ticks) {
            let own = s.ticks[*on as usize].input.var();
            for l in [g.next, g.undefined] {
                assert!(reads(l).iter().all(|v| *v == own), "seed {seed}: {g:?}");
            }
        }
    }
    assert!(several > 10);
}

/// Two registers on two clocks that load `s ? x : a`, and an implementation with a free value in place of
/// the x. The value for the x is a signal of the implementation, and the next value of the register there
/// reads the edge of its clock, which the checker allows no value to read.
#[test]
fn a_value_of_an_undefined_bit_reads_no_edge() {
    let side = |gold: bool| {
        let mut b = B::new("top");
        let clocks = PORTS.map(|p| b.input(p, 1));
        let [rst, a, s] = ["rst", "a", "s"].map(|n| b.input(n, 1));
        let zero = b.bit(Bit4::Zero);
        for (k, clk) in clocks.into_iter().enumerate() {
            let any = if gold {
                b.bit(Bit4::X)
            } else {
                b.node(Op::Free, &[], 1)
            };
            let load = b.node(MUX, &[s, any, a], 1);
            let next = b.node(MUX, &[rst, zero, load], 1);
            let q = b.sig(1);
            b.reg(&format!("q{k}"), clk, next, q);
            b.output(&format!("y{k}"), q);
        }
        model(vec![b.0])
    };
    let spec = MiterSpec {
        clock: both_ports(),
        resets: vec![("rst".to_owned(), Level::High)],
        reset_steps: 1,
        start_pairs: vec![],
        constants: vec![],
        ignored_outputs: vec![],
    };
    let faults = [Fault::OpenForFree];
    let f = check_models(
        &side(true),
        &side(false),
        &spec,
        &Rules::exact(),
        1,
        &faults,
    )
    .unwrap();
    assert_eq!(f.proved, [true, true], "{}", f.table);
    let stats = f.files.check(&f.files.certificate, &f.proved);
    assert!(stats.unwrap().chosen > 0);
}

/// The same with one clock and an asynchronous reset, so a step can have no edge and each claim about a register
/// has two halves. The checker has to accept the chosen values beside them and in the reset phase. The third
/// register has no reset.
#[test]
fn an_undefined_bit_has_a_value_with_an_asynchronous_reset() {
    let side = |gold: bool| {
        let mut b = B::new("top");
        let clk = b.input(PORTS[0], 1);
        let [rst, a, s] = ["rst", "a", "s"].map(|n| b.input(n, 1));
        let mut any = [0, 1].map(|_| {
            if gold {
                b.bit(Bit4::X)
            } else {
                b.node(Op::Free, &[], 1)
            }
        });
        if !gold {
            any.reverse();
        }
        let zero = b.konst(Bits4::from_u64(1, 0));
        let q = any.map(|_| b.sig(1));
        for k in 0..2 {
            let load = b.node(MUX, &[s, any[k], a], 1);
            b.reg(&format!("q{k}"), clk, load, q[k]).async_rst = Some((rst, Level::High, zero));
        }
        let (last, both) = (b.sig(1), b.node(Op::And, &q, 1));
        b.reg("last", clk, both, last);
        b.output("y", both);
        b.output("z", last);
        model(vec![b.0])
    };
    let spec = MiterSpec {
        clock: ClockSpec::One {
            port: PORTS[0].to_owned(),
            edge: Edge::Pos,
        },
        resets: vec![("rst".to_owned(), Level::High)],
        reset_steps: 2,
        start_pairs: vec![],
        constants: vec![],
        ignored_outputs: vec![],
    };
    let (gold, imp, rules) = (side(true), side(false), Rules::exact());
    let step = one_step(&gold, &imp, &spec, &rules, &BTreeSet::new()).unwrap();
    assert_eq!((step.halves.len(), step.ticks.len()), (6, 1));
    // The edge is no free value of the implementation.
    assert_eq!(step.free.len(), 2);
    assert!(!step.free.contains(&step.ticks[0].input));
    let f = check_models(&gold, &imp, &spec, &rules, 1, &[Fault::OpenForFree]).unwrap();
    assert_eq!(f.proved, [true, true], "{}", f.table);
    let stats = f.files.check(&f.files.certificate, &f.proved);
    assert_eq!(stats.unwrap().chosen, 2);
}
