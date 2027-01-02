//! The check on random small modules whose clocks go through vectors and inverters, to clock pins of cells and to an
//! output port, against the exact answer.
//!
//! A case is one of `cones_clocks` with more: a register can be on a gate of an inverted clock, and a clock
//! pin and an output port can show a clock behind a gate, an inverter or both ([`gate_more`]). Then the
//! clocks of gold and of the netlist are joined with each other and with data in vectors, with inverters around
//! them, and each reader takes its bit back ([`rewire`]). The exact answer is that of the models before this
//! step, where each clock has a signal of its own, and it is made without the rules under test: a clock
//! behind a gate at a pin or a port is data there (`cones_clocks::onto_one_clock`).

#![allow(
    clippy::unwrap_used,
    clippy::cast_possible_truncation,
    clippy::many_single_char_names,
    clippy::similar_names,
    reason = "small test designs"
)]

use std::collections::BTreeMap;

use fc_equiv::model::ir::{
    Bit4, Bits4, ClockGate, Conn, DeclName, Dir, Edge, InstTarget, Latch, Level, Model, Module,
    Node, Op, Port, RegName, Sig, SigId,
};
use fc_equiv::model::rules::{Mutation, Rules};
use fc_equiv::model::step::one_step;

use crate::cones_clocks::{SHOWN, Seen, port_sig};
use crate::cones_random::{Count, R, assert_both_sums, draw_with_clocks, is_clock_pin, one};

fn sig(top: &mut Module, width: u32) -> SigId {
    top.sigs.push(Sig { width, name: None });
    SigId(top.sigs.len() as u32 - 1)
}

fn node(top: &mut Module, op: Op, args: Vec<SigId>, width: u32) -> SigId {
    let out = sig(top, width);
    top.nodes.push(Node { op, args, out });
    out
}

/// Puts some registers on gates of an inverted clock, and clocks behind gates and inverters at the clock pins
/// of the cells and at an output port.
pub fn gate_more(r: &mut R, m: &mut Model) {
    let clocks = [0, 1].map(|p| port_sig(m, p));
    let top = &mut m.modules[0];
    // What can be an enable: a bit that is no clock and no net with several drivers.
    let inputs = { top.ports.iter() }.filter(|p| p.dir == Dir::In && !clocks.contains(&p.sig));
    let is_logic = |n: &&Node| !matches!(n.op, Op::Tristate { .. } | Op::Resolve | Op::Undriven);
    let nodes = top.nodes.iter().filter(is_logic).map(|n| n.out);
    let bits = inputs
        .map(|p| p.sig)
        .chain(nodes)
        .chain(top.regs.iter().map(|r| r.q));
    let bits: Vec<SigId> = bits.filter(|s| top.sigs[s.index()].width == 1).collect();
    let gate = |r: &mut R, top: &mut Module, clk: SigId| {
        let (en, te) = (bits[r.below(bits.len())], bits[r.below(bits.len())]);
        let zero = node(top, Op::Const(Bits4::repeat(Bit4::Zero, 1)), vec![], 1);
        let te = if r.pct(30) { te } else { zero };
        let gclk = sig(top, 1);
        top.clock_gates.push(ClockGate { clk, en, te, gclk });
        gclk
    };
    for k in 0..top.regs.len() {
        let clk = top.regs[k].clk;
        if top.regs[k].edge == Edge::Neg && clocks.contains(&clk) && r.pct(50) {
            let not = node(top, Op::Not, vec![clk], 1);
            let gclk = gate(r, top, not);
            (top.regs[k].clk, top.regs[k].edge) = (gclk, Edge::Pos);
        }
    }
    let any = |r: &mut R, top: &mut Module, mut clk: SigId| {
        if r.pct(30) {
            clk = node(top, Op::Not, vec![clk], 1);
        }
        if r.pct(70) {
            clk = gate(r, top, clk);
            if r.pct(20) {
                clk = gate(r, top, clk);
            }
        }
        if r.pct(30) {
            clk = node(top, Op::Not, vec![clk], 1);
        }
        clk
    };
    for i in 0..top.insts.len() {
        let is_cell = matches!(&top.insts[i].target, InstTarget::Cell(_));
        if let InstTarget::Cell(t) = &mut top.insts[i].target
            && t.clock_pins.is_empty()
            && r.pct(75)
        {
            t.clock_pins = std::sync::Arc::from(["ck".to_owned()]);
            top.insts[i].conns.push(Conn {
                port: "ck".to_owned(),
                dir: Dir::In,
                sig: clocks[r.below(2)],
            });
        }
        let pin = top.insts[i]
            .conns
            .iter()
            .position(|c| is_cell && c.port == "ck");
        if let Some(c) = pin {
            let clk = top.insts[i].conns[c].sig;
            top.insts[i].conns[c].sig = any(r, top, clk);
        }
    }
    if r.pct(60) {
        let clk = top.regs[0].clk;
        let own = clocks.contains(&clk).then_some(clk);
        let shown = any(r, top, own.unwrap_or(clocks[0]));
        top.ports.push(Port {
            name: DeclName::parse(SHOWN).unwrap(),
            dir: Dir::Out,
            sig: shown,
        });
    }
}

/// A reader of a clock in the top.
#[derive(Clone, Copy)]
enum Reader {
    Register(usize),
    Gate(usize),
    Conn(usize, usize),
    Port(usize),
}

fn at(top: &mut Module, of: Reader) -> &mut SigId {
    match of {
        Reader::Register(k) => &mut top.regs[k].clk,
        Reader::Gate(k) => &mut top.clock_gates[k].clk,
        Reader::Conn(i, c) => &mut top.insts[i].conns[c].sig,
        Reader::Port(k) => &mut top.ports[k].sig,
    }
}

/// The readers of the clocks: registers, gates, instances and the output port.
fn readers_of(top: &Module) -> Vec<Reader> {
    let mut readers: Vec<Reader> = (0..top.regs.len()).map(Reader::Register).collect();
    readers.extend((0..top.clock_gates.len()).map(Reader::Gate));
    for (i, inst) in top.insts.iter().enumerate() {
        let of = |port: &str| port == "clk" || port == "ck";
        let conns = inst.conns.iter().enumerate().filter(|(_, c)| of(&c.port));
        readers.extend(conns.map(|(c, _)| Reader::Conn(i, c)));
    }
    let ports = { top.ports.iter().enumerate() }.filter(|p| p.1.name.to_string() == SHOWN);
    readers.extend(ports.map(|(k, _)| Reader::Port(k)));
    readers
}

/// The bits of the vector: each clock that `readers` read (`true`), some of them twice, one of the ports and data.
fn draw_bits(
    r: &mut R,
    top: &mut Module,
    readers: &[Reader],
    clocks: [SigId; 2],
) -> Vec<(SigId, bool)> {
    let mut bits: Vec<(SigId, bool)> = Vec::new();
    for k in readers {
        let s = *at(top, *k);
        if !bits.contains(&(s, true)) || r.pct(20) {
            bits.push((s, true));
        }
    }
    bits.push((clocks[r.below(2)], true));
    let inputs = { top.ports.iter() }.filter(|p| p.dir == Dir::In && !clocks.contains(&p.sig));
    let data: Vec<SigId> = inputs
        .map(|p| p.sig)
        .chain(top.regs.iter().map(|r| r.q))
        .collect();
    for _ in 0..r.below(4) {
        bits.push((data[r.below(data.len())], false));
    }
    for k in (1..bits.len()).rev() {
        bits.swap(k, r.below(k + 1));
    }
    bits
}

/// A vector of clocks and data.
struct Joined {
    sig: SigId,
    /// The width of one of its copies, and how many it has.
    width: u32,
    copies: u32,
    /// For each clock the bits in the first copy that carry it, and whether inverted.
    places: BTreeMap<SigId, Vec<(u32, bool)>>,
    /// Data that is not inverted, with its lowest bit.
    data: Vec<(SigId, u32)>,
}

/// Joins `bits` from the lowest bit up, in two parts, sometimes inverted, repeated or extended.
fn join(r: &mut R, top: &mut Module, bits: &[(SigId, bool)]) -> Joined {
    let mut places: BTreeMap<SigId, Vec<(u32, bool)>> = BTreeMap::new();
    let cut = r.below(bits.len());
    let mut lo = 0;
    let mut parts = Vec::new();
    let mut whole: Vec<(SigId, u32)> = Vec::new();
    for half in [&bits[..cut], &bits[cut..]] {
        let from = lo;
        let mut args = Vec::new();
        let inverted = r.pct(40);
        for (s, is_clock) in half {
            let own = is_clock & r.pct(30);
            let w = top.sigs[s.index()].width;
            args.push(if own {
                node(top, Op::Not, vec![*s], 1)
            } else {
                *s
            });
            if *is_clock {
                places.entry(*s).or_default().push((lo, own != inverted));
            } else if !inverted {
                whole.push((*s, lo));
            }
            lo += w;
        }
        if args.is_empty() {
            continue;
        }
        args.reverse();
        let v = node(top, Op::Concat, args, lo - from);
        let not = inverted.then(|| node(top, Op::Not, vec![v], lo - from));
        parts.push(not.unwrap_or(v));
    }
    parts.reverse();
    let mut v = node(top, Op::Concat, parts, lo);
    let mut width = lo;
    if r.pct(30) {
        let signed = r.pct(50);
        width += 1 + r.below(2) as u32;
        v = node(top, Op::Ext { signed, width }, vec![v], width);
    }
    let copies = 1 + r.below(2) as u32;
    if copies > 1 {
        v = node(top, Op::Repl(copies), vec![v], copies * width);
    }
    Joined {
        sig: v,
        width,
        copies,
        places,
        data: whole,
    }
}

/// Gives each reader a bit of the vector that is its clock.
fn take_back(r: &mut R, top: &mut Module, readers: &[Reader], of: &Joined) {
    for k in readers {
        let places = &of.places[&*at(top, *k)];
        let (lo, inverted) = places[r.below(places.len())];
        let mut lo = lo + of.width * r.below(of.copies as usize) as u32;
        let mut from = of.sig;
        // Through a part-select of several bits in some.
        if r.pct(30) {
            let below = r.below(lo as usize + 1) as u32;
            let w = lo - below + 1;
            from = node(
                top,
                Op::Slice {
                    lo: below,
                    width: w,
                },
                vec![of.sig],
                w,
            );
            lo -= below;
        }
        let mut bit = node(top, Op::Slice { lo, width: 1 }, vec![from], 1);
        match *k {
            Reader::Register(i) if inverted => {
                let edge = &mut top.regs[i].edge;
                *edge = if *edge == Edge::Pos {
                    Edge::Neg
                } else {
                    Edge::Pos
                };
            }
            _ if inverted => {
                let op = if r.pct(50) { Op::Not } else { Op::LogNot };
                bit = node(top, op, vec![bit], 1);
            }
            _ => {}
        }
        *at(top, *k) = bit;
    }
}

/// Writes some gates as a latch and an `and`.
fn as_latches(r: &mut R, top: &mut Module) {
    for k in (0..top.clock_gates.len()).rev() {
        if !r.pct(40) {
            continue;
        }
        let g = top.clock_gates.remove(k);
        let d = node(top, Op::Or, vec![g.en, g.te], 1);
        let q = sig(top, 1);
        let not = r.pct(40);
        let (en, en_level) = if not {
            (node(top, Op::Not, vec![g.clk], 1), Level::High)
        } else {
            (g.clk, Level::Low)
        };
        top.latches.push(Latch {
            name: RegName::parse("en_q").unwrap(),
            en,
            en_level,
            d,
            q,
        });
        let op = if r.pct(50) { Op::And } else { Op::LogAnd };
        let args = if r.pct(50) {
            vec![g.clk, q]
        } else {
            vec![q, g.clk]
        };
        top.nodes.push(Node {
            op,
            args,
            out: g.gclk,
        });
    }
}

/// The same model with its clocks in vectors beside data and behind inverters, and some gates as a latch and an
/// `and`. Each reader of a clock takes a bit that is the same clock.
pub fn rewire(r: &mut R, m: &mut Model) {
    let clocks = [0, 1].map(|p| port_sig(m, p));
    let top = &mut m.modules[0];
    let readers = readers_of(top);
    let bits = draw_bits(r, top, &readers, clocks);
    let of = join(r, top, &bits);
    take_back(r, top, &readers, &of);
    // The data comes back out of the vector where a register loads it.
    for i in 0..top.regs.len() {
        let d = top.regs[i].d;
        let own = of.data.iter().find(|x| x.0 == d);
        if let Some((_, lo)) = own.filter(|_| r.pct(70)) {
            let width = top.sigs[d.index()].width;
            top.regs[i].d = node(top, Op::Slice { lo: *lo, width }, vec![of.sig], width);
        }
    }
    as_latches(r, top);
}

/// `SC_CONES_RUNS` and `SC_CONES_SEED` as in `cones_random`.
#[test]
fn a_bit_proved_with_clocks_in_vectors_has_no_reachable_difference() {
    let env = |name: &str, d: u64| std::env::var(name).map_or(d, |v| v.parse().unwrap());
    let (from, runs) = (env("SC_CONES_SEED", 1), env("SC_CONES_RUNS", 150));
    let (mut n, mut seen) = (Count::default(), Seen::default());
    let mut errors: BTreeMap<&str, [u32; 2]> = BTreeMap::new();
    // The cases with an enable at a pin and at a port, and those of them that differ and that are proved.
    let mut shown = [[0u32; 3]; 2];
    for seed in from..from + runs {
        let Some((case, wrong)) = draw_with_clocks(seed, true, &mut n, &mut seen) else {
            continue;
        };
        let (g, i) = (&case.gold, &case.imp);
        let s = one_step(
            g,
            i,
            &case.spec,
            &case.rules,
            &std::collections::BTreeSet::new(),
        );
        let compares = s.unwrap().compares;
        let is = [
            compares.iter().any(|c| is_clock_pin(&c.port)),
            compares
                .iter()
                .any(|c| c.port == SHOWN && !c.gold.is_const()),
        ];
        let (decided, proved, differ) = (n.decided, n.all_proved, n.differ);
        one(seed, Some(case), &mut n);
        if n.decided == decided {
            continue;
        }
        for (of, _) in shown.iter_mut().zip(is).filter(|x| x.1) {
            of[0] += 1;
            of[1] += n.differ - differ;
            of[2] += n.all_proved - proved;
        }
        for e in wrong {
            let c = errors.entry(e).or_default();
            c[0] += 1;
            c[1] += n.differ - differ;
        }
    }
    println!("{shown:?}\n{errors:?}\n{seen:?}\n{n:?}");
    assert_both_sums(&n, runs);
    let least = u32::try_from(runs / 100).unwrap();
    let error = |name: &str| errors.get(name).map_or(0, |e| e[1]);
    for (what, k) in [
        ("with a gated pin", shown[0][0] / 4),
        ("with a gated pin that differ", shown[0][1]),
        ("with a gated pin that are proved", shown[0][2]),
        ("with a gated clock at a port", shown[1][0] / 4),
        ("with a gated clock at a port that differ", shown[1][1]),
        ("with a gated clock at a port that are proved", shown[1][2]),
        ("refused for another clock", seen.other_pin),
        (
            "with a register on the other clock that differ",
            error("clock"),
        ),
        (
            "with a register on the other edge that differ",
            error("edge"),
        ),
    ] {
        assert!(
            k >= least,
            "too few runs {what}: {shown:?} {errors:?}\n{seen:?}\n{n:?}"
        );
    }
}

/// Each seeded fault of the rules of clocks shows in some module: the step of the models with vectors is refused, or
/// has other waves or another function than that of the models without.
#[test]
fn a_wrong_rule_for_clocks_in_vectors_is_seen() {
    for fault in [
        Mutation::ClockVectorSwapsBits,
        Mutation::ClockInverterDropped,
    ] {
        let (mut n, mut seen, mut found) = (Count::default(), Seen::default(), 0);
        for seed in 1..60 {
            let Some((case, _)) = draw_with_clocks(seed, true, &mut n, &mut seen) else {
                continue;
            };
            let step = |rules: &Rules| {
                let none = std::collections::BTreeSet::new();
                one_step(&case.gold, &case.imp, &case.spec, rules, &none)
            };
            let right = step(&Rules::exact()).unwrap();
            found += u32::from(step(&Rules::mutated(fault)).map_or(true, |s| {
                s.aig.num_ands() != right.aig.num_ands() || s.gold_ticks != right.gold_ticks
            }));
        }
        assert!(found > 20, "{fault:?}: {found}");
    }
}
