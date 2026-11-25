//! The shift simulation: patterns loaded, shifted and unloaded through the netlist, driven by
//! the `load_unload` procedure of the parsed STIL text.
//!
//! The netlist side is `sc_replay::Netlist` (the flat nets, instances, pins and ports of the
//! design) with a zero-delay evaluation of the library functions written here: values of the
//! nets are settled from the input ports, the constants and the state of the flops, and a clock
//! pulse updates the rising-edge flops and then the falling-edge flops from the settled values.
//! The expected values come from the parsed protocol only (the order of the cells and the `!`
//! marks), so the record, the STIL text and the netlist are checked against each other.

use std::collections::HashMap;

use sc_db::Design;
use sc_db::library::{FnVar, Function, PinUse};
use sc_replay::Netlist;
use sc_replay::netlist::NONE;
use sc_stil::testing::parse;
use sc_stil::{Block, Dir, Protocol, Value, Vector, groups, write};

use crate::common::World;
use crate::insert::{run, sflop_chain, shared_world};
use crate::stil::{PERIOD, proto_of, two_chains};
use sc_dft::InsertOpts;

fn eval(f: &Function, pin: &dyn Fn(u16) -> Option<bool>, state: bool) -> Option<bool> {
    let Function::TruthTable { vars, bits } = f else {
        panic!("the simulator reads truth tables only");
    };
    let mut row = 0u64;
    for (i, v) in vars.iter().enumerate() {
        let b = match v {
            FnVar::Pin(p) => pin(*p)?,
            FnVar::State(0) => state,
            FnVar::State(_) => panic!("one state variable only"),
        };
        row |= u64::from(b) << i;
    }
    Some(bits >> row & 1 == 1)
}

struct Sim<'a> {
    nl: Netlist<'a>,
    val: Vec<Option<bool>>,
    inputs: HashMap<String, bool>,
    state: Vec<bool>,
    by_name: HashMap<String, usize>,
}

impl<'a> Sim<'a> {
    fn new(design: &'a Design) -> Sim<'a> {
        let nl = Netlist::new(design).unwrap();
        assert!(nl.other.is_empty(), "no latches or clock gates here");
        let by_name = (0..nl.insts.len()).map(|k| (nl.inst_name(k), k)).collect();
        let n = nl.insts.len();
        let nets = nl.nets.len();
        Sim {
            nl,
            val: vec![None; nets],
            inputs: HashMap::new(),
            state: vec![false; n],
            by_name,
        }
    }

    fn is_flop(&self, k: usize) -> bool {
        sc_replay::netlist::is_flop(self.nl.master(k))
    }

    fn pin_val(&self, k: usize, p: u16) -> Option<bool> {
        let n = self.nl.pins(k)[usize::from(p)];
        if n == NONE {
            None
        } else {
            self.val[n as usize]
        }
    }

    /// The value at output pin `o` of flop `k`: the function of the state, or for a scan flop
    /// whose output has none, the scan out pin of its roles.
    fn flop_out(&self, k: usize, o: usize) -> Option<bool> {
        let m = self.nl.master(k);
        let st = self.state[k];
        if let Some(f) = &m.pins[o].function {
            return eval(f, &|p| self.pin_val(k, p), st);
        }
        let roles = m.seq.as_ref().and_then(|s| s.scan.as_ref());
        match roles {
            Some(r) if usize::from(r.scan_out) == o => Some(st ^ r.inverted),
            _ => panic!("output {} of {} has no function", m.pins[o].name, m.name),
        }
    }

    fn settle(&mut self) {
        loop {
            self.val.iter_mut().for_each(|v| *v = None);
            for p in &self.nl.ports {
                if p.input && p.net != NONE {
                    self.val[p.net as usize] = Some(*self.inputs.get(&p.name).unwrap_or(&false));
                }
            }
            for (pos, &row) in self.nl.nets.iter().enumerate() {
                let d = self.nl.design;
                match &**d.names.get(d.nets.name.get(row).raw()) {
                    "<const0>" => self.val[pos] = Some(false),
                    "<const1>" => self.val[pos] = Some(true),
                    _ => {}
                }
            }
            for k in 0..self.nl.insts.len() {
                if self.is_flop(k) {
                    for o in self.nl.outputs(k).collect::<Vec<_>>() {
                        let n = self.nl.pins(k)[o];
                        if n != NONE {
                            self.val[n as usize] = self.flop_out(k, o);
                        }
                    }
                }
            }
            let mut changed = true;
            while changed {
                changed = false;
                for k in 0..self.nl.insts.len() {
                    if self.nl.master(k).seq.is_some() {
                        continue;
                    }
                    for o in self.nl.outputs(k).collect::<Vec<_>>() {
                        let n = self.nl.pins(k)[o];
                        if n == NONE || self.val[n as usize].is_some() {
                            continue;
                        }
                        let Some(f) = &self.nl.master(k).pins[o].function else {
                            continue;
                        };
                        if let Some(b) = eval(f, &|p| self.pin_val(k, p), false) {
                            self.val[n as usize] = Some(b);
                            changed = true;
                        }
                    }
                }
            }
            // An active asynchronous clear or preset forces the state; settle again if it moved.
            let mut moved = false;
            for k in 0..self.nl.insts.len() {
                if !self.is_flop(k) {
                    continue;
                }
                let seq = self.nl.master(k).seq.as_ref().unwrap();
                let at = |f: &Option<Function>| {
                    f.as_ref()
                        .and_then(|f| eval(f, &|p| self.pin_val(k, p), false))
                        == Some(true)
                };
                let forced = if at(&seq.clear) {
                    Some(false)
                } else if at(&seq.preset) {
                    Some(true)
                } else {
                    None
                };
                if let Some(v) = forced
                    && self.state[k] != v
                {
                    self.state[k] = v;
                    moved = true;
                }
            }
            if !moved {
                return;
            }
        }
    }

    fn output(&self, name: &str) -> bool {
        let p = self
            .nl
            .ports
            .iter()
            .find(|p| !p.input && p.name == name)
            .unwrap_or_else(|| panic!("no output port {name}"));
        self.val[p.net as usize].unwrap_or_else(|| panic!("output {name} is not settled"))
    }

    fn clock_pin(&self, k: usize) -> usize {
        self.nl
            .master(k)
            .pins
            .iter()
            .position(|p| p.use_ == PinUse::Clock)
            .unwrap()
    }

    /// Pulses the clock ports `names`: rising-edge flops first, then falling-edge flops.
    fn pulse(&mut self, names: &[String]) {
        let mut nets: Vec<u32> = Vec::new();
        for n in names {
            nets.extend(self.nl.clock_nets(n).unwrap());
        }
        for rising in [true, false] {
            let mut next: Vec<(usize, bool)> = Vec::new();
            for k in 0..self.nl.insts.len() {
                if !self.is_flop(k) {
                    continue;
                }
                let cp = self.clock_pin(k);
                if !nets.contains(&self.nl.pins(k)[cp]) {
                    continue;
                }
                let seq = self.nl.master(k).seq.as_ref().unwrap();
                let on = |level: bool| {
                    eval(
                        seq.clocked_on.as_ref().unwrap(),
                        &|p| (usize::from(p) == cp).then_some(level),
                        false,
                    )
                    .unwrap()
                };
                let is_rising = match (on(false), on(true)) {
                    (false, true) => true,
                    (true, false) => false,
                    other => panic!("not an edge: {other:?}"),
                };
                if is_rising != rising {
                    continue;
                }
                let v = eval(
                    seq.next_state.as_ref().unwrap(),
                    &|p| self.pin_val(k, p),
                    self.state[k],
                )
                .expect("the next state is settled");
                next.push((k, v));
            }
            for (k, v) in next {
                self.state[k] = v;
            }
            self.settle();
        }
    }
}

/// A random bit generator with a fixed seed (splitmix64).
struct Rng(u64);

impl Rng {
    fn bit(&mut self) -> bool {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        (z ^ (z >> 31)) & 1 == 1
    }
}

struct Procs<'a> {
    p: &'a Protocol,
    groups: HashMap<&'static str, Vec<String>>,
}

impl Procs<'_> {
    fn expand(&self, target: &str) -> Vec<String> {
        self.groups
            .get(target)
            .cloned()
            .unwrap_or_else(|| vec![target.to_owned()])
    }

    fn dir(&self, name: &str) -> Dir {
        self.p.signals.iter().find(|s| s.name == name).unwrap().dir
    }

    fn assign(&self, sim: &mut Sim<'_>, a: &sc_stil::Assign) {
        for n in self.expand(&a.target) {
            match a.value {
                Value::Zero => {
                    sim.inputs.insert(n, false);
                }
                Value::One => {
                    sim.inputs.insert(n, true);
                }
                _ => panic!("a condition holds a level"),
            }
        }
    }

    /// One vector at shift cycle `t`: inputs applied, outputs read, clocks pulsed.
    fn vector(
        &self,
        sim: &mut Sim<'_>,
        v: &Vector,
        t: usize,
        si: &dyn Fn(usize, &str) -> bool,
        so: &mut dyn FnMut(usize, &str, bool),
    ) {
        let mut pulses = Vec::new();
        let mut reads = Vec::new();
        for a in &v.assigns {
            for n in self.expand(&a.target) {
                match a.value {
                    Value::Zero => {
                        sim.inputs.insert(n, false);
                    }
                    Value::One => {
                        sim.inputs.insert(n, true);
                    }
                    Value::Pulse => pulses.push(n),
                    Value::Scan => {
                        if self.dir(&n) == Dir::Out {
                            reads.push(n);
                        } else {
                            let b = si(t, &n);
                            sim.inputs.insert(n, b);
                        }
                    }
                }
            }
        }
        sim.settle();
        for n in reads {
            let b = sim.output(&n);
            so(t, &n, b);
        }
        if !pulses.is_empty() {
            sim.pulse(&pulses);
        }
    }

    fn exec(
        &self,
        sim: &mut Sim<'_>,
        b: &Block,
        repeat: usize,
        si: &dyn Fn(usize, &str) -> bool,
        so: &mut dyn FnMut(usize, &str, bool),
    ) {
        for a in &b.condition {
            self.assign(sim, a);
        }
        for v in &b.vectors {
            if v.shift {
                for t in 0..repeat {
                    self.vector(sim, v, t, si, so);
                }
            } else {
                self.vector(sim, v, 0, si, so);
            }
        }
    }
}

fn block<'a>(v: &'a [Block], name: &str) -> &'a Block {
    v.iter().find(|b| b.name == name).unwrap()
}

/// Loads `patterns` random patterns through the chains of the parsed protocol, checks every
/// cell, unloads and checks the scan out streams.
fn simulate(design: &Design, p: &Protocol, patterns: usize) -> Result<(), String> {
    let mut sim = Sim::new(design);
    let g: HashMap<&'static str, Vec<String>> = groups(p).into_iter().collect();
    let procs = Procs { p, groups: g };
    let longest = p.chains.iter().map(|c| c.cells.len()).max().unwrap_or(0);
    let none = |_: usize, _: &str| false;
    procs.exec(
        &mut sim,
        block(&p.macros, "test_setup"),
        1,
        &none,
        &mut |_, _, _| {},
    );
    // The inversion from the scan in to the state of cell `i` of chain `c`: the parity of the
    // `!` marks of the first `i + 1` cells.
    let marks: Vec<Vec<bool>> = p.chains.iter().map(marks).collect();
    let par = |c: usize, i: usize| marks[c][..=i].iter().fold(false, |a, &m| a ^ m);
    let mut rng = Rng(0x5EED_0000_0000_0001);
    for pat in 0..patterns {
        let data: Vec<Vec<bool>> = p
            .chains
            .iter()
            .map(|c| (0..c.cells.len()).map(|_| rng.bit()).collect())
            .collect();
        // The bit that enters chain `c` at cycle `t` ends in cell `longest - 1 - t`.
        let stream = |t: usize, sig: &str| -> bool {
            let Some(c) = p.chains.iter().position(|c| c.scan_in == sig) else {
                return false;
            };
            let n = p.chains[c].cells.len();
            if t + n < longest {
                return false;
            }
            let i = longest - 1 - t;
            data[c][i] ^ par(c, i)
        };
        let lu = block(&p.procedures, "load_unload");
        procs.exec(&mut sim, lu, longest, &stream, &mut |_, _, _| {});
        // Every cell holds its datum in its state.
        for (c, ch) in p.chains.iter().enumerate() {
            for (i, cell) in ch.cells.iter().enumerate() {
                let got = sim.state[sim.by_name[&cell.name]];
                if got != data[c][i] {
                    return Err(format!(
                        "pattern {pat}: after the load, cell {i} (`{}`) of chain `{}` holds {got}, expected {}",
                        cell.name, ch.name, data[c][i]
                    ));
                }
            }
        }
        // Unload with zeros in: the outputs at the strobes of the first `n` cycles.
        let mut out: HashMap<(usize, String), bool> = HashMap::new();
        procs.exec(&mut sim, lu, longest, &none, &mut |t, n, b| {
            out.insert((t, n.to_owned()), b);
        });
        for (c, ch) in p.chains.iter().enumerate() {
            let n = ch.cells.len();
            let inversion = scan_inversion(ch);
            for t in 0..n {
                // From the state of the cell to the scan out: the chain's inversion without the
                // part from the scan in to the cell.
                let want = data[c][n - 1 - t] ^ inversion ^ par(c, n - 1 - t);
                let got = out[&(t, ch.scan_out.clone())];
                if got != want {
                    return Err(format!(
                        "pattern {pat}: the scan out `{}` of chain `{}` shows {got} at cycle {t}, expected {want}",
                        ch.scan_out, ch.name
                    ));
                }
            }
        }
    }
    Ok(())
}

/// The `!` marks of a chain as the protocol says them: the mark on cell `j` is inverted data
/// between the cell before it (the scan in, for the first cell) and the cell: the inversion
/// behind the state of the cell before and the one in front of the state of the cell.
fn marks(ch: &sc_stil::ScanChain) -> Vec<bool> {
    (0..ch.cells.len())
        .map(|j| ch.cells[j].input_inverted ^ (j > 0 && ch.cells[j - 1].inverted))
        .collect()
}

/// `ScanInversion` of a chain: the inversion between its scan in and its scan out.
fn scan_inversion(ch: &sc_stil::ScanChain) -> bool {
    ch.cells
        .iter()
        .fold(false, |a, x| a ^ x.inverted ^ x.input_inverted)
}

/// Loads random scan data and compares the state of every cell in the netlist with what the
/// protocol says the cell holds: the scan in data with the marks applied cumulatively.
fn check_stored_state(design: &Design, p: &Protocol, patterns: usize) -> Result<(), String> {
    let mut sim = Sim::new(design);
    let procs = Procs {
        p,
        groups: groups(p).into_iter().collect(),
    };
    let longest = p.chains.iter().map(|c| c.cells.len()).max().unwrap_or(0);
    let none = |_: usize, _: &str| false;
    procs.exec(
        &mut sim,
        block(&p.macros, "test_setup"),
        1,
        &none,
        &mut |_, _, _| {},
    );
    let mut rng = Rng(0x5EED_0000_0000_0002);
    for pat in 0..patterns {
        let data: Vec<Vec<bool>> = p
            .chains
            .iter()
            .map(|c| (0..c.cells.len()).map(|_| rng.bit()).collect())
            .collect();
        // The bit that enters at cycle `t` is the datum of cell `longest - 1 - t`.
        let stream = |t: usize, sig: &str| -> bool {
            let c = p.chains.iter().position(|c| c.scan_in == sig).unwrap();
            let n = p.chains[c].cells.len();
            (t + n >= longest) && data[c][longest - 1 - t]
        };
        let lu = block(&p.procedures, "load_unload");
        procs.exec(&mut sim, lu, longest, &stream, &mut |_, _, _| {});
        for (c, ch) in p.chains.iter().enumerate() {
            let m = marks(ch);
            let mut flip = false;
            for (i, cell) in ch.cells.iter().enumerate() {
                flip ^= m[i];
                let want = data[c][i] ^ flip;
                let got = sim.state[sim.by_name[&cell.name]];
                if got != want {
                    return Err(format!(
                        "pattern {pat}: cell {i} (`{}`) of chain `{}` holds {got}, the protocol says {want}",
                        cell.name, ch.name
                    ));
                }
            }
        }
    }
    Ok(())
}

#[test]
fn the_marks_give_the_stored_state_of_every_cell() {
    let w = two_chains(1);
    let p = parsed(&w);
    let design = w.db.snapshot().design;
    check_stored_state(&design, &p, 50).unwrap();
    let mut w = World::new();
    sflop_chain(&mut w, &["sdfqn_1", "sdfqn_1", "sdfxtp_1", "sdfqn_1"]);
    run(&mut w, &InsertOpts::default(), 1).unwrap();
    let p = parsed(&w);
    let design = w.db.snapshot().design;
    check_stored_state(&design, &p, 50).unwrap();
    // A mark on the wrong cell is seen.
    let mut bad = p.clone();
    bad.chains[0].cells[1].inverted ^= true;
    assert!(check_stored_state(&design, &bad, 50).is_err());
}

fn parsed(w: &World) -> Protocol {
    parse(&write(&proto_of(w, PERIOD))).unwrap()
}

#[test]
fn shift_simulation_unloads_what_it_loaded() {
    let w = two_chains(1);
    let p = parsed(&w);
    assert_eq!(
        p.chains.iter().map(|c| c.cells.len()).collect::<Vec<_>>(),
        [3, 2]
    );
    let design = w.db.snapshot().design;
    simulate(&design, &p, 100).unwrap();
}

#[test]
fn the_simulation_notices_a_held_port_missing_from_test_setup() {
    let w = two_chains(1);
    let mut p = parsed(&w);
    p.macros[0].vectors[0]
        .assigns
        .retain(|a| a.target != "rst_n");
    let design = w.db.snapshot().design;
    let e = simulate(&design, &p, 100).unwrap_err();
    assert!(e.contains("after the load, cell"), "{e}");
}

#[test]
fn shift_simulation_through_inverting_cells() {
    let mut w = World::new();
    let f = sflop_chain(&mut w, &["sdfqn_1", "sdfqn_1", "sdfxtp_1", "sdfqn_1"]);
    assert_eq!(f.len(), 4);
    run(&mut w, &InsertOpts::default(), 1).unwrap();
    let p = parsed(&w);
    let marks: Vec<bool> = p.chains[0].cells.iter().map(|c| c.inverted).collect();
    assert_eq!(marks, [true, true, false, true]);
    let design = w.db.snapshot().design;
    simulate(&design, &p, 100).unwrap();
    // A wrong mark in the protocol is seen: the same netlist, one `!` flipped.
    for k in 0..4 {
        let mut bad = p.clone();
        bad.chains[0].cells[k].inverted ^= true;
        assert!(
            simulate(&design, &bad, 100).is_err(),
            "a flipped mark at cell {k} went unseen"
        );
    }
}

#[test]
fn shift_simulation_through_cells_that_invert_in_front_of_the_state() {
    // `dfqn_1` and `sdfhqn_1` store the complement of what they take; `sdfqn_1` stores what it
    // takes and shows the complement. The marks say where the data is inverted between states.
    let mut w = World::new();
    let cells = [
        "sdfhqn_1", "dfqn_1", "dfqn_1", "sdfxtp_1", "sdfqn_1", "dfqn_1", "dfxtp_1", "sdfhqn_1",
    ];
    sflop_chain(&mut w, &cells);
    run(&mut w, &InsertOpts::default(), 1).unwrap();
    let p = parsed(&w);
    assert_eq!(
        marks(&p.chains[0]),
        [true, true, true, false, false, false, false, true]
    );
    // Six cells invert.
    assert!(!scan_inversion(&p.chains[0]));
    let design = w.db.snapshot().design;
    simulate(&design, &p, 100).unwrap();
    check_stored_state(&design, &p, 50).unwrap();
    // The mark on the first cell: the inversion in front of its state.
    let mut bad = p.clone();
    bad.chains[0].cells[0].input_inverted ^= true;
    assert!(check_stored_state(&design, &bad, 50).is_err());
    assert!(simulate(&design, &bad, 100).is_err());
    for k in 0..cells.len() {
        let mut bad = p.clone();
        bad.chains[0].cells[k].inverted ^= true;
        assert!(
            check_stored_state(&design, &bad, 50).is_err() || k + 1 == cells.len(),
            "a flipped inversion at cell {k} went unseen"
        );
        assert!(
            simulate(&design, &bad, 100).is_err(),
            "a flipped inversion at cell {k} went unseen in the unload"
        );
    }
}

#[test]
fn shift_simulation_with_falling_edge_cells_first() {
    let mut w = World::new();
    w.nets(&["q0", "q1", "q2"]);
    w.sflop("f0", "sdfxtn_1", "clk", "d", "Q", "q0");
    w.sflop("f1", "sdfxtn_1", "clk", "d", "Q", "q1");
    w.sflop("f2", "sdfxtp_1", "clk", "d", "Q", "q2");
    let o = InsertOpts {
        mix: sc_dft::Mix::Edges,
        ..InsertOpts::default()
    };
    run(&mut w, &o, 1).unwrap();
    let p = parsed(&w);
    let names: Vec<&str> = p.chains[0].cells.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, ["f0", "f1", "f2"]);
    let design = w.db.snapshot().design;
    simulate(&design, &p, 100).unwrap();
}

#[test]
fn shift_simulation_with_a_shared_scan_enable_in_and_out() {
    let (mut w, o, _) = shared_world();
    run(&mut w, &o, 1).unwrap();
    let p = parsed(&w);
    // The tester drives the shared pin as scan enable and holds the test mode in test.
    let c = &p.chains[0];
    assert_eq!(
        (
            c.scan_in.as_str(),
            c.scan_out.as_str(),
            c.scan_enable.as_str()
        ),
        ("d", "dout", "en_pin")
    );
    let setup = &block(&p.macros, "test_setup").vectors[0].assigns;
    assert!(
        setup
            .iter()
            .any(|a| a.target == "test_mode" && a.value == Value::One),
        "{setup:?}"
    );
    assert!(
        setup
            .iter()
            .any(|a| a.target == "en_pin" && a.value == Value::Zero),
        "{setup:?}"
    );
    let design = w.db.snapshot().design;
    simulate(&design, &p, 100).unwrap();
    // Without the test mode held at 1 the gate keeps the scan enable at 0 and nothing shifts.
    let mut bad = p.clone();
    bad.macros[0].vectors[0]
        .assigns
        .retain(|a| a.target != "test_mode");
    assert!(simulate(&design, &bad, 100).is_err());
}
