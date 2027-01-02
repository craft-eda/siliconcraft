//! An incremental update gives every value of a full recompute, bit for bit (needs
//! `SC_SKY130_HD`).
#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "test code: t is a timer, f a fresh one, d a design, k the knobs"
)]

use crate::Committed;
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::sync::{Arc, Mutex};

use crate::common;

use craft_core::geom::{Orient, Point, Rect};
use craft_core::id::{InstId, IoPinId, LibCellId, NetId, PinId};
use craft_db::{Db, LibSet, MasterRef, PlaceStatus, PortDir};
use craft_kernel::{Job, run_at};
use proptest::prelude::*;
use sc_timing::{El, PathFilter, Scenario, Timer, TimingKnobs, VertexId, WireKnobs};

const SC: Scenario = Scenario(0);

/// A splitmix64 stream, so the netlist and the edits are the same on every run.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: usize) -> usize {
        usize::try_from(self.next() % u64::try_from(n).unwrap()).unwrap()
    }
}

/// Combinational cells: name, input pins, output pin.
const GATES: [(&str, &[&str], &str); 7] = [
    ("sky130_fd_sc_hd__inv_1", &["A"], "Y"),
    ("sky130_fd_sc_hd__buf_1", &["A"], "X"),
    ("sky130_fd_sc_hd__nand2_1", &["A", "B"], "Y"),
    ("sky130_fd_sc_hd__nor2_1", &["A", "B"], "Y"),
    ("sky130_fd_sc_hd__and2_1", &["A", "B"], "X"),
    ("sky130_fd_sc_hd__xor2_1", &["A", "B"], "X"),
    ("sky130_fd_sc_hd__a21oi_1", &["A1", "A2", "B1"], "Y"),
];

/// The case analysis of [`hier_design`] with constants.
const CASE_SDC: &str = "set_case_analysis 0 [get_ports mode]\n\
                        set_case_analysis 1 [get_pins hc/B]\n";

const SDC: &str = "set_units -time ps -capacitance fF\n\
                   create_clock -name clk -period 2000 -waveform {0 1000} [get_ports clk]\n\
                   set_input_delay 100 -clock clk [get_ports in*]\n\
                   set_input_transition 30 [get_ports in*]\n\
                   set_output_delay 150 -clock clk [get_ports out*]\n\
                   set_load 10 [get_ports out*]\n";

/// The clock of the latches of the designs with latches: open from 100 to 1100, so data
/// launched at 0 by `clk` arrives after it opens and the latches borrow.
const LATCH_SDC: &str = "set_units -time ps -capacitance fF\n\
                         create_clock -name lclk -period 2000 -waveform {100 1100} [get_ports lclk]\n";

/// The clocks of the designs with every clock construct: a generated clock `gclk` on the port
/// `gclk` that clocks one flop in two, a generated clock `rdiv` on the output of the divider
/// flop `div` that clocks one flop in four and that gates read as data, and `lclk`
/// asynchronous to all three. The exceptions select registers by their clock
/// (`all_registers -clock`, `-rise_clock`), which the clock network gives when the timer is
/// built: a multicycle to the flops of `gclk`, a false path to those of `rdiv` and a false
/// hold path from the clock pins of the flops of `clk`.
const CLOCKS_SDC: &str = "set_units -time ps -capacitance fF\n\
                          create_generated_clock -name gclk -source [get_ports clk] -divide_by 2 \
                          [get_ports gclk]\n\
                          create_generated_clock -name rdiv -source [get_ports clk] -divide_by 2 \
                          [get_pins div/Q]\n\
                          set_clock_groups -asynchronous -group {clk gclk rdiv} -group lclk\n\
                          set_multicycle_path 2 -setup -to [all_registers -clock gclk -data_pins]\n\
                          set_false_path -to [all_registers -rise_clock rdiv -data_pins]\n\
                          set_false_path -hold -from \
                          [all_registers -clock clk -rise_clock clk -clock_pins]\n";

/// Exceptions of every kind: false paths with `-from` and two `-through`s, multicycles on
/// setup and hold, one from cells, and a maximum delay to output ports.
const EXC_SDC: &str = "set_units -time ps -capacitance fF\n\
                       set_false_path -from [get_ports in1*] -through [get_pins g1*/Y]\n\
                       set_false_path -through [get_pins g2*/X] -through [get_pins g3*/Y]\n\
                       set_multicycle_path 2 -setup -to [get_pins f1*9/D]\n\
                       set_multicycle_path 1 -hold -to [get_pins f1*9/D]\n\
                       set_multicycle_path 3 -setup -from [get_cells f2*9]\n\
                       set_max_delay 1500 -from [get_clocks clk] -to [get_ports out1*]\n";

/// The clock `clk` propagated: the flops read the slew of the clock net at their clock pins.
const PROP_SDC: &str = "set_propagated_clock [get_clocks clk]\n";

/// What a test design holds besides gates and flops on `clk`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Extra {
    /// Nothing.
    None,
    /// The clock `clk` propagated (`PROP_SDC`), no latch.
    Propagated,
    /// One cell in ten a latch on `lclk`.
    Latches,
    /// The latches, a generated clock on half of the flops, clock groups and a tie cell whose
    /// constant nets the gates may read (`CLOCKS_SDC`).
    Clocks,
    /// The latches and the exceptions of `EXC_SDC`.
    Exceptions,
    /// All of the above: the latches, the clock constructs of `Clocks` and the exceptions.
    All,
    /// The clock constructs and the exceptions of `All` with no latch cell (the clock `lclk`
    /// stays, with nothing to clock): no time borrowing, so a cone shows a whole effect.
    Mixed,
}

const INPUTS: usize = 200;
const OUTPUTS: usize = 100;
const SIDE: i32 = 2_000_000;

/// A design in a database and the records the edits pick from.
struct Design {
    db: Db,
    /// Every library cell instance.
    insts: Vec<InstId>,
    /// The input pins of the gates.
    inputs: Vec<PinId>,
    /// The nets a gate input may be connected to.
    nets: Vec<NetId>,
    /// The I/O pins of the ports.
    io: Vec<IoPinId>,
    /// The buffers that topology edits inserted and did not remove.
    buffers: Vec<InstId>,
    /// The buffers inserted so far, for their names.
    added: usize,
    /// The clock pins of the flops on `clk`.
    clock_pins: Vec<PinId>,
    /// The nets of the tie cell and of the generated clock `rdiv`, which no forced edit uses.
    special: Vec<NetId>,
}

/// A random layered netlist of `cells` library cells, one in ten a flop, from `seed`, in the
/// library set `libs`. Every gate reads nets made before it. All cells and I/O pins are placed.
fn design(cells: usize, seed: u64, libs: LibSet) -> Design {
    design_with(cells, seed, libs, Extra::None)
}

/// [`design`], and with `extra` the latches (one cell in ten a latch on the clock `lclk` of
/// `LATCH_SDC`) and the clock constructs of [`Extra::Clocks`].
#[allow(clippy::too_many_lines, reason = "one netlist, built in order")]
fn design_with(cells: usize, seed: u64, libs: LibSet, extra: Extra) -> Design {
    let latches = !matches!(extra, Extra::None | Extra::Propagated);
    let clocks = matches!(extra, Extra::Clocks | Extra::All | Extra::Mixed);
    let gate_ids: Vec<_> = GATES.iter().map(|g| libs.cell(g.0).unwrap()).collect();
    let flop = libs.cell("sky130_fd_sc_hd__dfxtp_1").unwrap();
    let latch = libs.cell("sky130_fd_sc_hd__dlxtp_1").unwrap();
    let tie = libs.cell("sky130_fd_sc_hd__conb_1").unwrap();
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(libs).unwrap();
    let top = t.add_module("top");
    t.set_top(Some(top)).unwrap();
    let mut rng = Rng(seed);
    let mut io = Vec::new();
    let port = |t: &mut craft_db::Txn<'_>, name: &str, dir: PortDir, net: NetId, at: Point| {
        let p = t.add_port(top, name, None, dir).unwrap();
        t.connect_port(p, Some(net)).unwrap();
        let pin = t.add_io_pin(p).unwrap();
        t.set_io_pin_shape(
            pin,
            None,
            Rect::new(Point { x: 0, y: 0 }, Point { x: 10, y: 10 }),
        )
        .unwrap();
        t.place_io_pin(pin, at, Orient::N, PlaceStatus::Placed)
            .unwrap();
        pin
    };
    let clk_net = t.add_net(craft_db::ROOT_SCOPE, "n_clk", top).unwrap();
    io.push(port(
        &mut t,
        "clk",
        PortDir::Input,
        clk_net,
        Point { x: 0, y: 0 },
    ));
    let lclk_net = if latches {
        let n = t.add_net(craft_db::ROOT_SCOPE, "n_lclk", top).unwrap();
        io.push(port(
            &mut t,
            "lclk",
            PortDir::Input,
            n,
            Point { x: 0, y: 10 },
        ));
        n
    } else {
        clk_net
    };
    let gclk_net = if clocks {
        let n = t.add_net(craft_db::ROOT_SCOPE, "n_gclk", top).unwrap();
        io.push(port(
            &mut t,
            "gclk",
            PortDir::Input,
            n,
            Point { x: 0, y: 20 },
        ));
        n
    } else {
        clk_net
    };
    // The clock of the flops: with a propagated clock behind three buffers, so that the clock
    // pins are above the sinks of the flop outputs in the levels.
    let flop_clock = if extra == Extra::Propagated {
        let mut prev = clk_net;
        for i in 0..3 {
            let inst = t
                .add_inst(
                    craft_db::ROOT_SCOPE,
                    &format!("cb{i}"),
                    top,
                    MasterRef::LibCell(gate_ids[1]),
                )
                .unwrap();
            let n = t
                .add_net(craft_db::ROOT_SCOPE, &format!("n_cb{i}"), top)
                .unwrap();
            for (p, net) in [("A", prev), ("X", n)] {
                let pin = t.add_pin(inst, p).unwrap();
                t.connect(pin, Some(net)).unwrap();
            }
            let x = 1_000 * (i + 1);
            t.place(inst, Point { x, y: 0 }, Orient::N, PlaceStatus::Placed)
                .unwrap();
            prev = n;
        }
        prev
    } else {
        clk_net
    };
    let mut nets = Vec::new();
    if clocks {
        // A tie cell whose constant outputs the gates may read.
        let inst = t
            .add_inst(craft_db::ROOT_SCOPE, "tie", top, MasterRef::LibCell(tie))
            .unwrap();
        for p in ["HI", "LO"] {
            let n = t
                .add_net(craft_db::ROOT_SCOPE, &format!("n_{p}"), top)
                .unwrap();
            let pin = t.add_pin(inst, p).unwrap();
            t.connect(pin, Some(n)).unwrap();
            nets.push(n);
        }
        t.place(inst, Point { x: 0, y: 0 }, Orient::N, PlaceStatus::Placed)
            .unwrap();
    }
    // A divider flop whose output is the generated clock `rdiv`; gates may read it as data.
    let rdiv_net = if clocks {
        let inst = t
            .add_inst(craft_db::ROOT_SCOPE, "div", top, MasterRef::LibCell(flop))
            .unwrap();
        let n = t.add_net(craft_db::ROOT_SCOPE, "n_rdiv", top).unwrap();
        for (p, net) in [("CLK", clk_net), ("D", nets[0]), ("Q", n)] {
            let pin = t.add_pin(inst, p).unwrap();
            t.connect(pin, Some(net)).unwrap();
        }
        t.place(inst, Point { x: 0, y: 0 }, Orient::N, PlaceStatus::Placed)
            .unwrap();
        nets.push(n);
        n
    } else {
        clk_net
    };
    for i in 0..INPUTS {
        let n = t
            .add_net(craft_db::ROOT_SCOPE, &format!("n_in{i}"), top)
            .unwrap();
        let y = i32::try_from(i).unwrap() * (SIDE / 200);
        io.push(port(
            &mut t,
            &format!("in{i}"),
            PortDir::Input,
            n,
            Point { x: 0, y },
        ));
        nets.push(n);
    }
    let (mut insts, mut inputs, mut clock_pins) = (Vec::new(), Vec::new(), Vec::new());
    // The nets that are no plain data: the tie outputs and the generated clock `rdiv`.
    let special = nets.clone();
    if extra == Extra::All {
        // The topology run patches edits in place; an edit near a constant builds again, so
        // no gate reads the tie outputs there (`incremental_equals_full_with_clock_constructs`
        // keeps them).
        nets.drain(..2);
    }
    for i in 0..cells {
        let out = t
            .add_net(craft_db::ROOT_SCOPE, &format!("n{i}"), top)
            .unwrap();
        let at = Point {
            x: i32::try_from(rng.below(2_000_000)).unwrap(),
            y: i32::try_from(rng.below(2_000_000)).unwrap(),
        };
        let inst = if latches && extra != Extra::Mixed && i % 10 == 4 {
            let inst = t
                .add_inst(
                    craft_db::ROOT_SCOPE,
                    &format!("l{i}"),
                    top,
                    MasterRef::LibCell(latch),
                )
                .unwrap();
            let d = nets[rng.below(nets.len())];
            for (p, n) in [("GATE", lclk_net), ("D", d), ("Q", out)] {
                let pin = t.add_pin(inst, p).unwrap();
                t.connect(pin, Some(n)).unwrap();
            }
            inst
        } else if i % 10 == 9 {
            let inst = t
                .add_inst(
                    craft_db::ROOT_SCOPE,
                    &format!("f{i}"),
                    top,
                    MasterRef::LibCell(flop),
                )
                .unwrap();
            let d = nets[rng.below(nets.len())];
            let ck = if clocks && i % 40 == 39 {
                rdiv_net
            } else if i % 20 == 19 {
                gclk_net
            } else {
                flop_clock
            };
            for (p, n) in [("CLK", ck), ("D", d), ("Q", out)] {
                let pin = t.add_pin(inst, p).unwrap();
                t.connect(pin, Some(n)).unwrap();
                if p == "CLK" && ck == flop_clock {
                    clock_pins.push(pin);
                }
            }
            inst
        } else {
            let k = rng.below(GATES.len());
            let inst = t
                .add_inst(
                    craft_db::ROOT_SCOPE,
                    &format!("g{i}"),
                    top,
                    MasterRef::LibCell(gate_ids[k]),
                )
                .unwrap();
            for p in GATES[k].1 {
                let n = nets[rng.below(nets.len())];
                let pin = t.add_pin(inst, p).unwrap();
                t.connect(pin, Some(n)).unwrap();
                inputs.push(pin);
            }
            let pin = t.add_pin(inst, GATES[k].2).unwrap();
            t.connect(pin, Some(out)).unwrap();
            inst
        };
        t.place(inst, at, Orient::N, PlaceStatus::Placed).unwrap();
        insts.push(inst);
        nets.push(out);
    }
    for i in 0..OUTPUTS {
        let n = nets[nets.len() - 1 - rng.below(nets.len() / 2)];
        let y = i32::try_from(i).unwrap() * (SIDE / 100);
        io.push(port(
            &mut t,
            &format!("out{i}"),
            PortDir::Output,
            n,
            Point { x: SIDE, y },
        ));
    }
    t.add_constraints("t.sdc", "default", common::sdc(SDC, "t.sdc"))
        .unwrap();
    if latches {
        t.add_constraints("l.sdc", "default", common::sdc(LATCH_SDC, "l.sdc"))
            .unwrap();
    }
    if extra == Extra::Propagated {
        t.add_constraints("p.sdc", "default", common::sdc(PROP_SDC, "p.sdc"))
            .unwrap();
    }
    if clocks {
        t.add_constraints("c.sdc", "default", common::sdc(CLOCKS_SDC, "c.sdc"))
            .unwrap();
    }
    if matches!(extra, Extra::Exceptions | Extra::All | Extra::Mixed) {
        t.add_constraints("x.sdc", "default", common::sdc(EXC_SDC, "x.sdc"))
            .unwrap();
    }
    let _ = t.commit("netlist");
    Design {
        db,
        insts,
        inputs,
        nets,
        io,
        buffers: Vec::new(),
        added: 0,
        clock_pins,
        special,
    }
}

/// The cells of the family of `c` (same function and pin map), `c` left out: the cells a
/// resize picks from. The footprint classes of the sky130 cells used here have one member
/// each, so a resize within a footprint would never happen.
fn same_family(libs: &LibSet, c: LibCellId) -> Vec<LibCellId> {
    let m = libs.master(c);
    if m.family.is_none() {
        return Vec::new();
    }
    (0..libs.cell_count())
        .map(LibCellId::new)
        .filter(|&o| o != c && libs.lib_of(o).0 == libs.lib_of(c).0)
        .filter(|&o| libs.master(o).family == m.family)
        .collect()
}

/// The orientations a move picks from.
const ORIENTS: [Orient; 8] = [
    Orient::N,
    Orient::S,
    Orient::E,
    Orient::W,
    Orient::FN,
    Orient::FS,
    Orient::FE,
    Orient::FW,
];

/// One edit, from three random numbers.
#[derive(Clone, Copy, Debug)]
struct Edit {
    kind: u8,
    a: u64,
    b: u64,
}

fn arb_edit() -> impl Strategy<Value = Edit> {
    (0_u8..10, any::<u64>(), any::<u64>()).prop_map(|(kind, a, b)| Edit { kind, a, b })
}

fn pick<T: Copy>(v: &[T], x: u64) -> T {
    v[usize::try_from(x % u64::try_from(v.len()).unwrap()).unwrap()]
}

/// Applies `e` to the design in one commit: a resize within the family (most), a move, a
/// connection or disconnection of a gate input, an I/O pin move or a constraint.
fn apply(d: &mut Design, e: Edit) {
    let snap = d.db.snapshot();
    let libs = snap.design.libs.clone().unwrap();
    let mut t = d.db.begin();
    match e.kind {
        0..=3 => {
            let inst = pick(&d.insts, e.a);
            let MasterRef::LibCell(c) = *snap.design.insts.master.get(inst.raw()) else {
                unreachable!()
            };
            let alts = same_family(&libs, c);
            if !alts.is_empty() {
                t.set_master(inst, MasterRef::LibCell(pick(&alts, e.b)))
                    .unwrap();
            }
        }
        4..=6 => {
            let inst = pick(&d.insts, e.a);
            let at = Point {
                x: i32::try_from(e.b % 2_000_000).unwrap(),
                y: i32::try_from((e.b >> 32) % 2_000_000).unwrap(),
            };
            t.place(inst, at, pick(&ORIENTS, e.b >> 48), PlaceStatus::Placed)
                .unwrap();
        }
        7 => {
            let pin = pick(&d.inputs, e.a);
            let net = (!e.b.is_multiple_of(4)).then(|| pick(&d.nets, e.b >> 2));
            t.connect(pin, net).unwrap();
        }
        8 => {
            let io = pick(&d.io, e.a);
            let at = Point {
                x: i32::try_from(e.b % 2_000_000).unwrap(),
                y: 0,
            };
            t.place_io_pin(io, at, Orient::N, PlaceStatus::Placed)
                .unwrap();
        }
        _ => {
            let sdc = format!(
                "set_units -time ps -capacitance fF\nset_input_delay {} -clock clk [get_ports in{}]\n",
                50 + e.b % 200,
                e.a % u64::try_from(INPUTS).unwrap()
            );
            t.add_constraints("e.sdc", "default", common::sdc(&sdc, "e.sdc"))
                .unwrap();
        }
    }
    let _ = t.commit("edit");
}

fn knobs(mode: &str) -> TimingKnobs {
    TimingKnobs {
        delay_calc: mode.to_owned(),
        wire: "steiner".to_owned(),
        paths_per_endpoint: 2,
        grain: 16,
        ..TimingKnobs::default()
    }
}

fn fresh(db: &Db, k: &TimingKnobs) -> Timer {
    let (mut t, _) = Timer::new(&db.snapshot(), k, &WireKnobs::default(), &Job::new(None)).unwrap();
    t.update_full(&Job::new(None)).unwrap();
    t
}

fn arr_bits(rows: &[(sc_timing::TagId, [[f64; 2]; 2])]) -> Vec<u64> {
    rows.iter()
        .flat_map(|(id, a)| {
            std::iter::once(u64::from(id.0)).chain(a.iter().flatten().map(|x| x.to_bits()))
        })
        .collect()
}

/// Every value a reader sees, as bits and text: per vertex its arrivals, required times and
/// slews by tag and the slacks; the worst and total negative slack; the summary; the worst
/// paths of each check and their text; the notes and the tags.
fn everything(t: &mut Timer) -> (Vec<u64>, String) {
    let mut bits = Vec::new();
    // The vertices in the order of a fresh build, whatever the layout of the graph.
    for v in t.graph().canonical().into_iter().map(VertexId) {
        bits.extend(arr_bits(&t.arrival(v, SC).unwrap()));
        bits.extend(arr_bits(&t.required(v, SC).unwrap()));
        bits.extend(t.slew(v, SC).unwrap().iter().flatten().map(|x| x.to_bits()));
        for el in El::ALL {
            match t.slack(v, SC, el).unwrap() {
                Some(s) => bits.extend(s.iter().map(|x| x.to_bits())),
                None => bits.push(u64::MAX),
            }
        }
    }
    let text = reports(t, &mut bits);
    (bits, text)
}

/// Every value as stored, as bits and text, once the timer has brought them up to date: for
/// each vertex in the order of a fresh build its level, tag slots, arrivals, required times
/// and slews, then what [`reports`] gives. The arrays hold what the readers of [`everything`]
/// read, and cost far less to compare.
fn state(t: &mut Timer) -> (Vec<u64>, String) {
    t.update(&Job::new(None)).unwrap();
    let order = t.graph().canonical();
    let levels: Vec<u32> = order
        .iter()
        .map(|&x| t.graph().vlevel[x as usize])
        .collect();
    let v = t.values(sc_timing::Scenario(0)).unwrap();
    let mut bits: Vec<u64> = Vec::new();
    for (&x, &l) in order.iter().zip(&levels) {
        let x = x as usize;
        let slots = v.slots(x);
        bits.extend([u64::from(l), slots.len() as u64]);
        for k in slots {
            bits.push(u64::from(v.tag_slots[k].0));
            for a in [&v.arrival, &v.required] {
                bits.extend(a[k * 4..k * 4 + 4].iter().map(|y| y.to_bits()));
            }
        }
        bits.extend(v.slew[x * 4..x * 4 + 4].iter().map(|y| y.to_bits()));
    }
    let text = reports(t, &mut bits);
    (bits, text)
}

/// The worst and total negative slack, the summary, the worst paths of each check and their
/// text, the notes and the tags.
fn reports(t: &mut Timer, bits: &mut Vec<u64>) -> String {
    let mut text = String::new();
    for el in El::ALL {
        let (w, tns) = t.wns_tns(SC, el).unwrap();
        bits.push(w.map_or(u64::MAX, f64::to_bits));
        bits.push(tns.to_bits());
        // The figures the sync keeps are those of a full read of every endpoint.
        let full = t.wns_tns_full(SC, el).unwrap();
        assert_eq!(
            (w.map(f64::to_bits), tns.to_bits()),
            (full.0.map(f64::to_bits), full.1.to_bits()),
            "kept WNS and TNS differ from a full read"
        );
        let kept = t.violating_endpoints(SC, el).unwrap();
        let full = t.violating_endpoints_full(SC, el).unwrap();
        assert!(
            kept.len() == full.len()
                && kept
                    .iter()
                    .zip(&full)
                    .all(|(a, b)| a.0 == b.0 && a.1.to_bits() == b.1.to_bits()),
            "kept violating endpoints differ from a full read"
        );
        bits.push(kept.len() as u64);
        bits.extend(kept.iter().map(|k| k.1.to_bits()));
        for k in &kept {
            let _ = writeln!(text, "violating {}", t.name(t.endpoints()[k.0].vertex));
        }
        let f = PathFilter {
            clock: None,
            endpoint: None,
            through: None,
            tag: None,
            el,
        };
        let opts = sc_timing::report::ReportOpts {
            digits: 6,
            fanout: true,
            cap: true,
            nets: true,
        };
        let paths = t.critical_paths(sc_timing::Scenario(0), 20, &f).unwrap();
        text += &sc_timing::report::text::paths_text(&paths, &opts);
        // The search through a pin of the worst path in the middle, to its endpoint, and the
        // walk through that pin to any endpoint.
        if let Some(p) = paths.first()
            && p.points.len() > 2
        {
            let through = p.points[p.points.len() / 2].vertex;
            for endpoint in [Some(p.endpoint), None] {
                let g = PathFilter {
                    through: Some(through),
                    endpoint,
                    ..f
                };
                let more = t.critical_paths(sc_timing::Scenario(0), 5, &g).unwrap();
                text += &sc_timing::report::text::paths_text(&more, &opts);
            }
        }
    }
    for r in t.summary(SC).unwrap() {
        bits.extend([r.wns.to_bits(), r.tns.to_bits(), u64::from(r.violators)]);
    }
    bits.push(u64::from(t.latch_rounds(sc_timing::Scenario(0)).unwrap()));
    let notes = format!("{:?}", t.notes().unwrap());
    let _ = writeln!(text, "{notes}\n{:?}", t.path_notes());
    let tags = t.tags(sc_timing::Scenario(0)).unwrap();
    for id in 0..tags.len() {
        let _ = writeln!(
            text,
            "{:?}",
            tags.get(sc_timing::TagId(u32::try_from(id).unwrap()))
        );
    }
    text
}

/// Asserts that `t` and the fresh timer `f` read the same, bit for bit.
fn assert_equal(t: &mut Timer, f: &mut Timer, what: &str) {
    let (a, b) = (everything(t), everything(f));
    assert!(a.0 == b.0, "{what}: values differ from a full recompute");
    assert_eq!(a.1, b.1, "{what}: paths, notes or tags differ");
}

/// Asserts that `t` and the fresh timer `f` hold the same values, bit for bit.
fn assert_same_state(t: &mut Timer, f: &mut Timer, what: &str) {
    let (a, b) = (state(t), state(f));
    assert!(a.0 == b.0, "{what}: values differ from a full recompute");
    assert_eq!(a.1, b.1, "{what}: paths, notes or tags differ");
}

/// Asserts that `t` and a fresh timer of `db` read the same, bit for bit.
fn assert_equal_full(t: &mut Timer, db: &Db, k: &TimingKnobs, what: &str) {
    assert_equal(t, &mut fresh(db, k), what);
}

/// A lazy query of one vertex: the arrival (which propagates forward to its level only) or
/// the slack (which also propagates backward down to its level), against a fresh timer. The
/// vertex is the same pin in both.
fn assert_query(t: &mut Timer, f: &mut Timer, x: u64) {
    let order = f.graph().canonical();
    let n = u64::try_from(order.len()).unwrap();
    let w = VertexId(order[usize::try_from(x % n).unwrap()]);
    let pin = f.graph().vertex_src[w.0 as usize];
    let v = VertexId(t.graph().vertex(pin).unwrap());
    if x & 1 == 0 {
        let (a, b) = (t.arrival(v, SC).unwrap(), f.arrival(w, SC).unwrap());
        assert_eq!(arr_bits(&a), arr_bits(&b), "arrival of {}", t.name(v));
        let (a, b) = (t.slew(v, SC).unwrap(), f.slew(w, SC).unwrap());
        assert_eq!(
            a.map(|r| r.map(f64::to_bits)),
            b.map(|r| r.map(f64::to_bits)),
            "slew of {}",
            t.name(v)
        );
    } else {
        for el in El::ALL {
            let (a, b) = (t.slack(v, SC, el).unwrap(), f.slack(w, SC, el).unwrap());
            assert_eq!(
                a.map(|s| s.map(f64::to_bits)),
                b.map(|s| s.map(f64::to_bits)),
                "slack of {}",
                t.name(v)
            );
        }
    }
}

/// The library set for a run: the sky130 cells.
fn libs() -> LibSet {
    common::sky130().clone()
}

/// The knobs of a drawn case: the delay mode and the wires.
#[derive(Clone, Copy)]
struct Setup {
    correlate: bool,
    wires: bool,
}

/// [`run_edits`] under the rules of the delay mode (correlate reads the waveforms, gain
/// the fitted planes).
fn run_models(
    cells: usize,
    edits: &[Edit],
    seed: u64,
    correlate: bool,
    wires: bool,
    every: usize,
    extra: Extra,
) {
    run_edits(cells, edits, seed, Setup { correlate, wires }, every, extra);
}

/// Runs `edits` on a design of `cells` cells from `seed`. After each edit the timer syncs and
/// answers one lazy query, which leaves the rest of the frontier pending for the next sync.
/// After every `every`th edit, and after the last, the query is compared with a fresh timer
/// and so is every stored value; at the end every value through the readers too.
fn run_edits(cells: usize, edits: &[Edit], seed: u64, setup: Setup, every: usize, extra: Extra) {
    // Without wires the loads of the nets set the delays; with them the wire model does.
    let k = TimingKnobs {
        wire: if setup.wires { "steiner" } else { "none" }.to_owned(),
        ..knobs(if setup.correlate { "correlate" } else { "gain" })
    };
    let mut d = design_with(cells, seed, libs(), extra);
    let (mut t, notes) = crate::from_db(&d.db, &k, &WireKnobs::default(), &Job::new(None)).unwrap();
    t.update(&Job::new(None)).unwrap();
    if extra == Extra::Clocks {
        // The constructs are there: a generated clock, groups and constant nets.
        assert_eq!(t.resolved().clocks[2].period, 4000.0);
        assert_eq!(t.resolved().clocks[3].period, 4000.0);
        let q = t.vertex("div/Q").unwrap();
        assert!(t.clock_net().is_member(q));
        assert_eq!(t.resolved().groups.len(), 1);
        // The registers of each clock: one flop in 40 on `gclk` and on `rdiv`, and the flops
        // on `clk` (the rest of the flops, and the divider).
        let ex = &t.resolved().exceptions;
        assert_eq!(ex.len(), 4, "{ex:?}");
        assert_eq!(ex[0].to.pins.len(), cells / 40);
        assert_eq!(ex[1].to.pins.len(), cells / 40);
        assert_eq!(ex[3].from.pins.len(), cells / 10 - cells / 20 + 1);
        // The two tie outputs, and the nets of the gates that read them and that they hold constant.
        assert!(t.graph().nets.tie.iter().filter(|&&x| x).count() >= 2);
        // The divider `rdiv` also drives the plain gates that drew its net, if any did: its clock
        // starts as data there, and no other clock does.
        let stops: Vec<&str> = notes
            .iter()
            .filter(|n| n.code().as_str() == "TIM0274")
            .map(|n| n.message.as_str())
            .collect();
        assert!(
            stops
                .iter()
                .all(|m| m.starts_with("clock `rdiv` stops at pin")),
            "{stops:?}"
        );
    }
    if extra == Extra::Exceptions {
        // The exceptions are there: two records for each false path, one for the rest.
        assert_eq!(t.resolved().exceptions.len(), 8);
        // And they split tags: states other than the empty one exist.
        assert!(t.tags(sc_timing::Scenario(0)).unwrap().states().len() > 1);
    }
    let latches = matches!(extra, Extra::Latches | Extra::Exceptions);
    // The latches borrow: the iteration has more than one round and some setup path starts at
    // a latch that borrowed.
    let rounds = t.latch_rounds(sc_timing::Scenario(0)).unwrap();
    if extra != Extra::Clocks {
        assert_eq!(latches, rounds > 1, "{rounds} rounds");
    }
    let f = PathFilter {
        clock: None,
        endpoint: None,
        through: None,
        tag: None,
        el: El::Late,
    };
    let borrowed = t
        .critical_paths(sc_timing::Scenario(0), 1_000, &f)
        .unwrap()
        .iter()
        .any(|p| p.launch.kind == sc_timing::path::StartKind::LatchBorrow);
    if extra != Extra::Clocks {
        assert_eq!(latches, borrowed);
    }
    for (i, &e) in edits.iter().enumerate() {
        apply(&mut d, e);
        t.sync_db(&d.db, &Job::new(None)).unwrap();
        if (i + 1) % every == 0 || i + 1 == edits.len() {
            let mut f = fresh(&d.db, &k);
            assert_query(&mut t, &mut f, e.a ^ e.b);
            assert_same_state(&mut t, &mut f, &format!("after edit {i} ({e:?})"));
        } else {
            lazy_query(&mut t, e.a ^ e.b);
        }
    }
    // And through the readers, vertex by vertex.
    assert_equal_full(&mut t, &d.db, &k, "after the last edit");
    // Most edits were local: only topology and constraint edits built again.
    let s = t.incr_stats();
    let local = edits.iter().filter(|e| e.kind <= 6 || e.kind == 8).count();
    assert!(
        usize::try_from(s.rebuilds).unwrap() <= edits.len() - local,
        "{s:?}"
    );
}

/// A lazy query of one vertex with nothing to compare: an arrival or a slack.
fn lazy_query(t: &mut Timer, x: u64) {
    let n = u64::try_from(t.graph().vertices()).unwrap();
    let v = VertexId(u32::try_from(x % n).unwrap());
    if x & 1 == 0 {
        let _ = t.arrival(v, SC).unwrap();
    } else {
        let _ = t.slack(v, SC, El::Late).unwrap();
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 8, ..ProptestConfig::default() })]

    /// Random edits on 2000 cells: the timer reads what a fresh timer reads.
    #[test]
    fn incremental_equals_full(
        edits in prop::collection::vec(arb_edit(), 30),
        seed in any::<u64>(),
        correlate in any::<bool>(),
        wires in any::<bool>(),
    ) {
        run_models(2_000, &edits, seed, correlate, wires, 5, Extra::None);
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 4, ..ProptestConfig::default() })]

    /// The same with one cell in ten a latch: after a change the time borrowing iteration
    /// runs again from no borrow, so the timer still reads what a fresh timer reads.
    #[test]
    fn incremental_equals_full_with_latches(
        edits in prop::collection::vec(arb_edit(), 30),
        seed in any::<u64>(),
        correlate in any::<bool>(),
        wires in any::<bool>(),
    ) {
        run_models(2_000, &edits, seed, correlate, wires, 5, Extra::Latches);
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 4, ..ProptestConfig::default() })]

    /// The same with a generated clock, clock groups and a tie cell (`Extra::Clocks`): these
    /// are made when the timer is built (a change of the constraints or of the netlist builds
    /// again, and a resize keeps the tie outputs, `same_shape`), and the checks between
    /// clocks of two groups are left out by the code of the full pass, so the timer still
    /// reads what a fresh timer reads.
    #[test]
    fn incremental_equals_full_with_clock_constructs(
        edits in prop::collection::vec(arb_edit(), 30),
        seed in any::<u64>(),
        correlate in any::<bool>(),
        wires in any::<bool>(),
    ) {
        run_models(2_000, &edits, seed, correlate, wires, 5, Extra::Clocks);
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 4, ..ProptestConfig::default() })]

    /// The same with the clock propagated (`Extra::Propagated`): the clock-to-output arcs read
    /// the slew of the clock pins from the clock pre-pass, and with the waveform model so does
    /// the shape of the sinks of the outputs.
    #[test]
    fn incremental_equals_full_with_a_propagated_clock(
        edits in prop::collection::vec(arb_edit(), 30),
        seed in any::<u64>(),
    ) {
        // The case where the clock slew matters: wires, correlate and both net models.
        run_models(2_000, &edits, seed, true, true, 5, Extra::Propagated);
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 4, ..ProptestConfig::default() })]

    /// The same with false paths, multicycles and a maximum delay (`Extra::Exceptions`): the
    /// exception states are part of the tags, so a local update that would change them runs a
    /// full update, and the checks apply the exceptions with the code of the full pass.
    #[test]
    fn incremental_equals_full_with_exceptions(
        edits in prop::collection::vec(arb_edit(), 30),
        seed in any::<u64>(),
        correlate in any::<bool>(),
        wires in any::<bool>(),
    ) {
        run_models(2_000, &edits, seed, correlate, wires, 5, Extra::Exceptions);
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 64, ..ProptestConfig::default() })]

    /// The long form: 64 cases of 50 edits on 5000 cells, compared after every edit.
    #[test]
    #[ignore = "long; run with --run-ignored"]
    fn incremental_equals_full_long(
        edits in prop::collection::vec(arb_edit(), 50),
        seed in any::<u64>(),
        correlate in any::<bool>(),
        wires in any::<bool>(),
    ) {
        run_models(5_000, &edits, seed, correlate, wires, 1, Extra::None);
    }
}

/// The edits of a fixed seed, as the property test draws them.
fn edits(seed: u64, n: usize) -> Vec<Edit> {
    let mut rng = Rng(seed);
    (0..n)
        .map(|_| Edit {
            kind: u8::try_from(rng.below(10)).unwrap(),
            a: rng.next(),
            b: rng.next(),
        })
        .collect()
}

/// Edits that keep the flat netlist and the constraints: resizes, moves and I/O pin moves.
fn local_edits(seed: u64, n: usize) -> Vec<Edit> {
    edits(seed, 4 * n)
        .into_iter()
        .filter(|e| e.kind <= 6 || e.kind == 8)
        .take(n)
        .collect()
}

/// What the read view gives after one update, as text and bits: the slack of every vertex and
/// endpoint for both checks, and the worst path of every endpoint with a slack, in the text
/// form of the reports.
fn view_dump(t: &mut Timer) -> (Vec<u64>, String) {
    let opts = sc_timing::report::ReportOpts {
        digits: 6,
        fanout: true,
        cap: true,
        nets: true,
    };
    let guard = t.timing_ready(sc_timing::Scenario(0)).unwrap();
    let v = guard.ready();
    let mut bits = Vec::new();
    let mut text = String::new();
    for el in El::ALL {
        for x in 0..v.graph().vertices() {
            match v.slack(VertexId(u32::try_from(x).unwrap()), el) {
                Some(s) => bits.extend(s.iter().map(|y| y.to_bits())),
                None => bits.push(u64::MAX),
            }
        }
        let slacks = v.endpoint_slacks(el);
        bits.extend(slacks.iter().flat_map(|&(i, s)| [i as u64, s.to_bits()]));
        let (w, tns) = v.wns_tns(el);
        bits.extend([w.map_or(u64::MAX, f64::to_bits), tns.to_bits()]);
        bits.extend(v.violating_endpoints(el).iter().map(|k| k.1.to_bits()));
        // The limit-0 form, the fixed-point figures and the tail of the ordered set agree with
        // the other readers.
        assert_eq!(v.endpoints_below(el, 0.0), v.violating_endpoints(el));
        let (fw, ftns) = v.wns_tns_fixed(el).unwrap();
        assert_eq!(
            fw,
            w.map(|x| sc_timing::path::TNS_SCALE.to_fixed(x).unwrap())
        );
        assert_eq!(
            sc_timing::path::TNS_SCALE.to_f64(ftns).to_bits(),
            tns.to_bits()
        );
        assert_eq!(v.timed_endpoints(el), v.endpoint_slacks(el).len());
        let all = v.endpoints_below(el, f64::MAX);
        assert_eq!(all.len(), slacks.len());
        assert!(all.windows(2).all(|p| p[0].1 <= p[1].1));
        // A pin vertex names a database pin and its net; a port has no database pin.
        for e in v.endpoints() {
            if let Some(p) = v.vertex_pin(e.vertex) {
                assert_eq!(v.pin_vertex(p), Some(e.vertex));
                assert!(v.vertex_net(e.vertex).is_some());
            }
        }
        let eis: Vec<usize> = slacks.iter().map(|s| s.0).collect();
        let walked = v.walks();
        let found = v.worst_paths(&eis, el).unwrap();
        // One walk per path asked for, and none for the slacks.
        assert_eq!(v.walks() - walked, eis.len() as u64);
        let paths: Vec<_> = found.into_iter().map(|p| p.unwrap()).collect();
        text += &sc_timing::report::text::paths_text(&paths, &opts);
    }
    (bits, text)
}

/// The same figures from the lazy readers: `endpoint_slacks`, `slack` and `critical_paths`
/// with the endpoint as filter.
fn lazy_dump(t: &mut Timer) -> (Vec<u64>, String) {
    let opts = sc_timing::report::ReportOpts {
        digits: 6,
        fanout: true,
        cap: true,
        nets: true,
    };
    let mut bits = Vec::new();
    let mut text = String::new();
    for el in El::ALL {
        for x in 0..t.graph().vertices() {
            match t
                .slack(VertexId(u32::try_from(x).unwrap()), SC, el)
                .unwrap()
            {
                Some(s) => bits.extend(s.iter().map(|y| y.to_bits())),
                None => bits.push(u64::MAX),
            }
        }
        let slacks = t.endpoint_slacks(SC, el).unwrap();
        bits.extend(slacks.iter().flat_map(|&(i, s)| [i as u64, s.to_bits()]));
        let (w, tns) = t.wns_tns_full(SC, el).unwrap();
        bits.extend([w.map_or(u64::MAX, f64::to_bits), tns.to_bits()]);
        bits.extend(
            t.violating_endpoints_full(SC, el)
                .unwrap()
                .iter()
                .map(|k| k.1.to_bits()),
        );
        let mut paths = Vec::new();
        for &(i, _) in &slacks {
            let f = PathFilter {
                clock: None,
                endpoint: Some(t.endpoints()[i].vertex),
                through: None,
                tag: None,
                el,
            };
            paths.extend(t.critical_paths(sc_timing::Scenario(0), 1, &f).unwrap());
        }
        text += &sc_timing::report::text::paths_text(&paths, &opts);
    }
    (bits, text)
}

/// The read view after one update equals the lazy readers bit for bit and byte for byte
/// (slacks of vertices and endpoints, setup and hold, the worst path of every endpoint), after
/// random edits, and is the same at 1, 8 and 16 threads.
#[test]
fn the_read_view_equals_the_lazy_readers_at_any_thread_count() {
    let k = knobs("correlate");
    let run = |threads: usize| {
        run_at(threads, || {
            let mut d = design(2_000, 20_261_108, libs());
            let (mut t, _) =
                crate::from_db(&d.db, &k, &WireKnobs::default(), &Job::new(None)).unwrap();
            let mut seen = Vec::new();
            for (i, e) in edits(41, 12).into_iter().enumerate() {
                apply(&mut d, e);
                t.sync_db(&d.db, &Job::new(None)).unwrap();
                if i % 4 == 3 {
                    let view = view_dump(&mut t);
                    let lazy = lazy_dump(&mut t);
                    assert!(view.0 == lazy.0, "slacks differ after edit {i}");
                    assert_eq!(view.1, lazy.1, "paths differ after edit {i}");
                    assert!(view.1.len() > 1_000, "{}", view.1.len());
                    seen.push(view);
                }
            }
            seen
        })
        .unwrap()
    };
    let one = run(1);
    for threads in [8, 16] {
        assert!(
            run(threads) == one,
            "{threads} threads differ from 1 thread"
        );
    }
}

/// A tight output delay, so that setup endpoints violate.
fn tighten(d: &mut Design, delay: u32) {
    let sdc = format!(
        "set_units -time ps -capacitance fF\nset_output_delay {delay} -clock clk [get_ports out*]\n"
    );
    let mut t = d.db.begin();
    t.add_constraints("tight.sdc", "default", common::sdc(&sdc, "tight.sdc"))
        .unwrap();
    let _ = t.commit("tighten");
}

/// After every edit of a fixed seed, with a lazy query between some of them, the figures the
/// sync keeps (worst slack, total negative slack, violating endpoints, setup and hold) equal
/// the full read of the same timer, bit for bit; and the work to keep them is the endpoints the
/// update wrote, a small part of the endpoints of the design.
#[test]
fn the_kept_figures_equal_a_full_read_and_cost_the_edit() {
    let k = knobs("correlate");
    let run = |cells: usize| -> (u64, u64, u64) {
        let mut d = design(cells, 20_261_109, libs());
        tighten(&mut d, 1_900);
        let (mut t, _) = crate::from_db(&d.db, &k, &WireKnobs::default(), &Job::new(None)).unwrap();
        let check = |t: &mut Timer, what: &str| {
            for el in El::ALL {
                let a = t.wns_tns(SC, el).unwrap();
                let b = t.wns_tns_full(SC, el).unwrap();
                assert_eq!(
                    (a.0.map(f64::to_bits), a.1.to_bits()),
                    (b.0.map(f64::to_bits), b.1.to_bits()),
                    "{what} {el:?}"
                );
                let (a, b) = (
                    t.violating_endpoints(SC, el).unwrap(),
                    t.violating_endpoints_full(SC, el).unwrap(),
                );
                assert!(
                    a.len() == b.len()
                        && a.iter()
                            .zip(&b)
                            .all(|(x, y)| x.0 == y.0 && x.1.to_bits() == y.1.to_bits()),
                    "{what}: violating endpoints"
                );
            }
        };
        check(&mut t, "first build");
        let ends = t.endpoints().len() as u64;
        assert_eq!(
            t.incr_stats().figures,
            ends,
            "the first read builds the figures"
        );
        assert!(
            !t.violating_endpoints(SC, El::Late).unwrap().is_empty(),
            "the design has violators"
        );
        let (mut worst, mut total) = (0, 0);
        for (i, e) in local_edits(77, 40).into_iter().enumerate() {
            apply(&mut d, e);
            let before = t.incr_stats();
            t.sync_db(&d.db, &Job::new(None)).unwrap();
            if i % 3 == 0 {
                lazy_query(&mut t, e.a ^ e.b);
            }
            check(&mut t, &format!("after edit {i} ({e:?})"));
            let after = t.incr_stats();
            let read = after.figures - before.figures;
            // The endpoints read again are among the vertices the update computed.
            let work = (after.forward - before.forward) + (after.backward - before.backward);
            assert!(
                read <= work,
                "edit {i}: {read} endpoints read, {work} vertices computed"
            );
            worst = worst.max(read);
            total += read;
        }
        assert_eq!(t.incr_stats().rebuilds, 0);
        // A constraint change builds the timer again, and the figures with it.
        tighten(&mut d, 1_500);
        t.sync_db(&d.db, &Job::new(None)).unwrap();
        check(&mut t, "after the constraint change");
        assert_eq!(t.incr_stats().rebuilds, 1);
        (ends, worst, total)
    };
    let (small_ends, small_worst, small_total) = run(2_000);
    let (ends, worst, total) = run(20_000);
    eprintln!(
        "endpoints {small_ends} -> {ends}: endpoints read over 40 edits {small_total} -> {total}, \
         worst edit {small_worst} -> {worst}"
    );
    // A full read would take every endpoint at each of the 40 edits.
    assert!(total * 50 < ends * 40, "total {total} of 40 x {ends}");
}

/// `n` independent copies of `in -> inv -> buf -> flop -> out` on one clock, with the output
/// delay tight enough that every copy violates setup. Returns the database and the buffers.
fn copies(n: usize) -> (Db, Vec<InstId>) {
    let libs = libs();
    let cell = |c: &str| MasterRef::LibCell(libs.cell(c).unwrap());
    let (inv, buf, dff) = (
        cell("sky130_fd_sc_hd__inv_1"),
        cell("sky130_fd_sc_hd__buf_1"),
        cell("sky130_fd_sc_hd__dfxtp_1"),
    );
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(libs.clone()).unwrap();
    let top = t.add_module("top");
    t.set_top(Some(top)).unwrap();
    let clk = t.add_net(craft_db::ROOT_SCOPE, "n_clk", top).unwrap();
    let p = t.add_port(top, "clk", None, PortDir::Input).unwrap();
    t.connect_port(p, Some(clk)).unwrap();
    let mut bufs = Vec::new();
    for i in 0..n {
        let nets: Vec<_> = ["i", "a", "b", "o"]
            .iter()
            .map(|x| {
                t.add_net(craft_db::ROOT_SCOPE, &format!("{x}{i}"), top)
                    .unwrap()
            })
            .collect();
        for (name, dir, k) in [("in", PortDir::Input, 0), ("out", PortDir::Output, 3)] {
            let p = t.add_port(top, &format!("{name}{i}"), None, dir).unwrap();
            t.connect_port(p, Some(nets[k])).unwrap();
        }
        for (name, master, pins) in [
            ("g1", inv, vec![("A", nets[0]), ("Y", nets[1])]),
            ("g2", buf, vec![("A", nets[1]), ("X", nets[2])]),
            ("f", dff, vec![("CLK", clk), ("D", nets[2]), ("Q", nets[3])]),
        ] {
            let inst = t
                .add_inst(craft_db::ROOT_SCOPE, &format!("{name}_{i}"), top, master)
                .unwrap();
            for (pin, net) in pins {
                let pin = t.add_pin(inst, pin).unwrap();
                t.connect(pin, Some(net)).unwrap();
            }
            t.place(inst, Point { x: 0, y: 0 }, Orient::N, PlaceStatus::Placed)
                .unwrap();
            if name == "g2" {
                bufs.push(inst);
            }
        }
    }
    t.add_constraints("t.sdc", "default", common::sdc(SDC, "t.sdc"))
        .unwrap();
    let _ = t.commit("copies");
    let sdc =
        "set_units -time ps -capacitance fF\nset_output_delay 1990 -clock clk [get_ports out*]\n";
    let mut t = db.begin();
    t.add_constraints("tight.sdc", "default", common::sdc(sdc, "tight.sdc"))
        .unwrap();
    let _ = t.commit("tight");
    (db, bufs)
}

/// Resizing one gate of one copy reads the same endpoints again whatever the size of the design:
/// the work of the kept figures follows the edit, not the endpoints.
#[test]
fn the_figures_cost_the_same_edit_on_a_ten_times_larger_design() {
    // No wire model: the ports of the copies have no location.
    let k = TimingKnobs {
        wire: "none".to_owned(),
        ..knobs("correlate")
    };
    let run = |n: usize| -> (u64, u64, u64) {
        let (mut db, bufs) = copies(n);
        let (mut t, _) = crate::from_db(&db, &k, &WireKnobs::default(), &Job::new(None)).unwrap();
        let (w0, _) = t.wns_tns(SC, El::Late).unwrap();
        assert!(w0.unwrap() < 0.0);
        assert_eq!(t.violating_endpoints(SC, El::Late).unwrap().len(), n);
        let libs = libs();
        let snap = db.snapshot();
        let MasterRef::LibCell(c) = *snap.design.insts.master.get(bufs[n / 2].raw()) else {
            unreachable!()
        };
        let big = same_family(&libs, c).into_iter().max().unwrap();
        let mut x = db.begin();
        x.set_master(bufs[n / 2], MasterRef::LibCell(big)).unwrap();
        let _ = x.commit("resize");
        t.sync_db(&db, &Job::new(None)).unwrap();
        let before = t.incr_stats();
        let kept = t.wns_tns(SC, El::Late).unwrap();
        let full = t.wns_tns_full(SC, El::Late).unwrap();
        assert_eq!(kept.0.map(f64::to_bits), full.0.map(f64::to_bits));
        assert_eq!(kept.1.to_bits(), full.1.to_bits());
        let a = t.incr_stats();
        (
            t.endpoints().len() as u64,
            a.figures - before.figures,
            (a.forward - before.forward) + (a.backward - before.backward),
        )
    };
    let (e1, f1, w1) = run(100);
    let (e2, f2, w2) = run(1_000);
    eprintln!("endpoints {e1} -> {e2}: figures read {f1} -> {f2}, vertices computed {w1} -> {w2}");
    assert!(e2 >= 10 * e1);
    assert!(f1 >= 1 && f1 == f2, "{f1} vs {f2}");
}

/// The kept figures after random edits of every kind (resizes, moves, connections, I/O pin and
/// constraint edits), with latches and with clock constructs, equal a full read of the same
/// timer (`reports` compares them at every check of the property tests too).
#[test]
fn the_kept_figures_equal_a_full_read_over_every_kind_of_edit() {
    for extra in [Extra::None, Extra::Latches, Extra::Clocks] {
        let k = knobs("correlate");
        let mut d = design_with(1_000, 20_261_110, libs(), extra);
        tighten(&mut d, 1_900);
        let (mut t, _) = crate::from_db(&d.db, &k, &WireKnobs::default(), &Job::new(None)).unwrap();
        for (i, e) in edits(78, 30).into_iter().enumerate() {
            apply(&mut d, e);
            t.sync_db(&d.db, &Job::new(None)).unwrap();
            if i % 2 == 0 {
                lazy_query(&mut t, e.a ^ e.b);
            }
            for el in El::ALL {
                let a = t.wns_tns(SC, el).unwrap();
                let b = t.wns_tns_full(SC, el).unwrap();
                assert_eq!(
                    (a.0.map(f64::to_bits), a.1.to_bits()),
                    (b.0.map(f64::to_bits), b.1.to_bits()),
                    "{extra:?} after edit {i} ({e:?})"
                );
                let (a, b) = (
                    t.violating_endpoints(SC, el).unwrap(),
                    t.violating_endpoints_full(SC, el).unwrap(),
                );
                assert!(
                    a.len() == b.len()
                        && a.iter()
                            .zip(&b)
                            .all(|(x, y)| x.0 == y.0 && x.1.to_bits() == y.1.to_bits()),
                    "{extra:?} after edit {i} ({e:?}): violating endpoints"
                );
            }
        }
    }
}

/// Undo and redo publish epochs of their own; a timer synced after each reads what a fresh
/// timer reads.
#[test]
fn undo_redo_equals_full() {
    let k = knobs("correlate");
    let mut d = design(2_000, 3, libs());
    let (mut t, _) = crate::from_db(&d.db, &k, &WireKnobs::default(), &Job::new(None)).unwrap();
    for e in local_edits(5, 12) {
        apply(&mut d, e);
    }
    t.sync_db(&d.db, &Job::new(None)).unwrap();
    assert_equal_full(&mut t, &d.db, &k, "after the edits");
    let mut rng = Rng(9);
    for step in 0..24 {
        if rng.below(3) == 0 {
            if d.db.redo().is_err() {
                d.db.undo().unwrap();
            }
        } else if d.db.undo().is_err() {
            d.db.redo().unwrap();
        }
        t.sync_db(&d.db, &Job::new(None)).unwrap();
        assert_equal_full(&mut t, &d.db, &k, &format!("after undo or redo {step}"));
    }
    let s = t.incr_stats();
    assert_eq!(s.rebuilds, 0, "{s:?}");
    assert!(s.forward > 0 && s.backward > 0, "{s:?}");
}

/// The measurement behind `timing.latch_iterations`: the rounds the time borrowing iteration
/// needs on random designs with one cell in ten a latch, by size and seed, in both delay
/// modes, without and with wires. Prints one line per design.
#[test]
#[ignore = "measurement; run with --run-ignored and --no-capture"]
fn measure_latch_rounds() {
    for cells in [2_000, 20_000] {
        for seed in 0..8 {
            for (mode, wire) in [("correlate", "none"), ("correlate", "steiner")] {
                let k = TimingKnobs {
                    wire: wire.to_owned(),
                    latch_iterations: 64,
                    ..knobs(mode)
                };
                let d = design_with(cells, seed, libs(), Extra::Latches);
                let mut t = fresh(&d.db, &k);
                println!(
                    "cells {cells} seed {seed} {mode} {wire}: {} rounds",
                    t.latch_rounds(sc_timing::Scenario(0)).unwrap()
                );
            }
        }
    }
}

/// Compaction renumbers the rows and starts the change log again, so the next sync builds the
/// timer again; the result is that of a fresh timer.
#[test]
fn compaction_forces_rebuild() {
    let k = knobs("correlate");
    let mut d = design(2_000, 4, libs());
    let (mut t, _) = crate::from_db(&d.db, &k, &WireKnobs::default(), &Job::new(None)).unwrap();
    t.update(&Job::new(None)).unwrap();
    // A dead instance, so that compaction renumbers.
    let inv = libs().cell("sky130_fd_sc_hd__inv_1").unwrap();
    let mut x = d.db.begin();
    let top = x.design().top.unwrap();
    let dead = x
        .add_inst(craft_db::ROOT_SCOPE, "dead", top, MasterRef::LibCell(inv))
        .unwrap();
    x.delete_inst(dead).unwrap();
    let _ = x.commit("dead");
    t.sync_db(&d.db, &Job::new(None)).unwrap();
    let before = t.incr_stats().rebuilds;
    d.db.compact().unwrap();
    apply(
        &mut d,
        Edit {
            kind: 4,
            a: 7,
            b: 99,
        },
    );
    t.sync_db(&d.db, &Job::new(None)).unwrap();
    assert_eq!(t.incr_stats().rebuilds, before + 1);
    assert_eq!(t.incr_stats().rebuilds_no_log, 1);
    assert_equal_full(&mut t, &d.db, &k, "after compaction");
}

/// A new constraint resolves again: the timer builds again and the new input delay shows in
/// the arrival of its port.
#[test]
fn constraint_change_rebuilds_resolution() {
    let k = knobs("correlate");
    let mut d = design(2_000, 6, libs());
    let (mut t, _) = crate::from_db(&d.db, &k, &WireKnobs::default(), &Job::new(None)).unwrap();
    let late_rise = |t: &mut Timer| {
        let v = t.vertex("in7").unwrap();
        t.arrival(v, SC).unwrap()[0].1[El::Late.idx()][0]
    };
    let before = late_rise(&mut t);
    let mut x = d.db.begin();
    let sdc = "set_units -time ps -capacitance fF\n\
               set_input_delay 400 -clock clk [get_ports in7]\n";
    x.add_constraints("e.sdc", "default", common::sdc(sdc, "e.sdc"))
        .unwrap();
    let _ = x.commit("delay");
    t.sync_db(&d.db, &Job::new(None)).unwrap();
    assert_eq!(t.incr_stats().rebuilds, 1);
    assert_eq!(t.incr_stats().rebuilds_constraints, 1);
    let after = late_rise(&mut t);
    // The later command sets the delay of the port: 400 ps in place of 100 ps.
    assert_eq!(after - before, 300.0, "{before} then {after}");
    assert_equal_full(&mut t, &d.db, &k, "after the constraint");
}

/// A design whose library set is a file, so that a checkpoint of it can be read back.
fn file_design(dir: &std::path::Path, seed: u64) -> Design {
    let path = dir.join("sky130.sclib");
    std::fs::write(&path, common::sky130_bytes()).unwrap();
    let libs = LibSet::load("tt", &[path.display().to_string()]).unwrap();
    design(2_000, seed, libs)
}

/// A timer that follows a database through a checkpoint and a reload reads what a timer that
/// followed the same edits in one session reads.
#[test]
fn resume_equals_continuous() {
    let dir = tempfile::tempdir().unwrap();
    let k = knobs("correlate");
    let all = edits(21, 30);
    let (a, b) = all.split_at(15);
    // In one session.
    let mut d = file_design(dir.path(), 8);
    let (mut cont, _) = crate::from_db(&d.db, &k, &WireKnobs::default(), &Job::new(None)).unwrap();
    for &e in &all {
        apply(&mut d, e);
        cont.sync_db(&d.db, &Job::new(None)).unwrap();
    }
    // Through a checkpoint.
    let mut r = file_design(dir.path(), 8);
    let (mut res, _) = crate::from_db(&r.db, &k, &WireKnobs::default(), &Job::new(None)).unwrap();
    for &e in a {
        apply(&mut r, e);
        res.sync_db(&r.db, &Job::new(None)).unwrap();
    }
    let ck = dir.path().join("ck");
    craft_db::checkpoint::write(
        &r.db,
        craft_db::checkpoint::CheckpointHash::root(b"resume"),
        "t",
        craft_api::fact::FactSet::new(),
        &ck,
    )
    .unwrap();
    let scratch = dir.path().join("scratch");
    std::fs::create_dir_all(&scratch).unwrap();
    let (db2, _) =
        craft_db::checkpoint::read(&ck, &scratch, &craft_db::SectionRegistry::core()).unwrap();
    r.db = db2;
    // Another database: the first sync builds again, the later ones are incremental.
    let before = res.incr_stats().rebuilds;
    res.sync_db(&r.db, &Job::new(None)).unwrap();
    assert_eq!(res.incr_stats().rebuilds, before + 1);
    for &e in b {
        apply(&mut r, e);
        res.sync_db(&r.db, &Job::new(None)).unwrap();
    }
    let (x, y) = (everything(&mut cont), everything(&mut res));
    assert!(x.0 == y.0, "values differ after resume");
    assert_eq!(x.1, y.1);
    assert_equal_full(&mut res, &r.db, &k, "after resume");
}

/// With `timing.check_full` every sync compares every value, arc delay, net load and wire model
/// with a full recompute: random edits of both kinds pass, local ones as local updates.
#[test]
fn check_full_agrees_over_random_edits() {
    let k = TimingKnobs {
        check_full: true,
        ..knobs("correlate")
    };
    let mut d = design(2_000, 15, libs());
    let (mut t, _) = crate::from_db(&d.db, &k, &WireKnobs::default(), &Job::new(None)).unwrap();
    t.update(&Job::new(None)).unwrap();
    let all = edits(16, 40);
    for &e in &all {
        apply(&mut d, e);
        t.sync_db(&d.db, &Job::new(None)).unwrap();
    }
    let s = t.incr_stats();
    let rebuilt = all.iter().filter(|e| e.kind == 7 || e.kind == 9).count();
    assert!(
        usize::try_from(s.rebuilds).unwrap() <= rebuilt && s.forward > 0 && s.backward > 0,
        "{s:?}"
    );
}

/// A resize of a gate with small cones computes a small part of the graph: the work units of
/// the sync and the update are under 5 percent of those of a full update.
#[test]
fn early_stop_limits_work() {
    let k = TimingKnobs {
        wire: "none".to_owned(),
        ..knobs("correlate")
    };
    let mut d = design(5_000, 12, libs());
    let (mut t, _) = crate::from_db(&d.db, &k, &WireKnobs::default(), &Job::new(None)).unwrap();
    let full = Job::new(None);
    t.update_full(&full).unwrap();
    // Of the gates with a family to resize within and an arrival at every pin, the one whose
    // pins have the smallest cones.
    let snap = d.db.snapshot();
    let libs = snap.design.libs.clone().unwrap();
    let cell = |i: InstId| match *snap.design.insts.master.get(i.raw()) {
        MasterRef::LibCell(c) => c,
        MasterRef::Module(_) => unreachable!(),
    };
    let vals = t.values(sc_timing::Scenario(0)).unwrap().clone();
    let pins = |i: InstId| -> Vec<VertexId> {
        snap.design
            .pins_of(i)
            .iter()
            .filter_map(|p| t.graph().vertex(sc_timing::source::SrcPin(p.raw())))
            .map(VertexId)
            .collect()
    };
    let timed = |v: &VertexId| !vals.slots(v.0 as usize).is_empty();
    let cones = |i: InstId| -> usize {
        pins(i)
            .into_iter()
            .map(|v| t.fanin_cone(v).len() + t.fanout_cone(v).len())
            .sum()
    };
    let inst = d
        .insts
        .iter()
        .copied()
        .filter(|&i| libs.master(cell(i)).seq.is_none() && !same_family(&libs, cell(i)).is_empty())
        .filter(|&i| pins(i).iter().all(timed))
        .filter(|&i| {
            // The output reaches an endpoint, so the resize moves a slack.
            pins(i).last().is_some_and(|&y| {
                t.fanout_cone(y)
                    .iter()
                    .any(|v| t.endpoints().iter().any(|e| e.vertex == *v))
            })
        })
        .min_by_key(|&i| cones(i))
        .unwrap();
    let mut x = d.db.begin();
    x.set_master(inst, MasterRef::LibCell(same_family(&libs, cell(inst))[0]))
        .unwrap();
    let _ = x.commit("resize");
    let job = Job::new(None);
    t.sync_db(&d.db, &job).unwrap();
    t.update(&job).unwrap();
    let (inc, all) = (job.progress().done, full.progress().done);
    let s = t.incr_stats();
    assert_eq!(s.rebuilds, 0, "{s:?}");
    // Values changed and moved backward, so the update did real work.
    assert!(
        inc > 0 && s.backward > 0 && s.stopped < s.forward + s.backward,
        "{s:?}"
    );
    assert!(
        inc * 20 < all,
        "{inc} work units against {all} for a full update: {s:?}"
    );
    assert_equal_full(&mut t, &d.db, &k, "after the resize");
}

/// A resize changes the slews of a few stages behind it and the arrivals of its whole fan-out
/// cone: the vertices behind the stages whose slew changed compute their arrivals alone from the
/// stored delays, and the values are those of a full update.
#[test]
fn arrivals_alone_reuse_the_stored_delays() {
    let k = TimingKnobs {
        wire: "none".to_owned(),
        ..knobs("correlate")
    };
    let mut d = design(5_000, 13, libs());
    let (mut t, _) = crate::from_db(&d.db, &k, &WireKnobs::default(), &Job::new(None)).unwrap();
    t.update(&Job::new(None)).unwrap();
    let snap = d.db.snapshot();
    let libs = snap.design.libs.clone().unwrap();
    let cell = |i: InstId| match *snap.design.insts.master.get(i.raw()) {
        MasterRef::LibCell(c) => c,
        MasterRef::Module(_) => unreachable!(),
    };
    // Of the gates with a family to resize within, the one with the largest fan-out cone.
    let (inst, cone) = d
        .insts
        .iter()
        .copied()
        .filter(|&i| libs.master(cell(i)).seq.is_none() && !same_family(&libs, cell(i)).is_empty())
        .map(|i| {
            let out = *snap.design.pins_of(i).last().unwrap();
            let v = t
                .graph()
                .vertex(sc_timing::source::SrcPin(out.raw()))
                .unwrap();
            (i, t.fanout_cone(VertexId(v)).len())
        })
        .max_by_key(|x| x.1)
        .unwrap();
    assert!(cone > 500, "{cone}");
    let mut x = d.db.begin();
    x.set_master(inst, MasterRef::LibCell(same_family(&libs, cell(inst))[0]))
        .unwrap();
    let _ = x.commit("resize");
    t.sync_db(&d.db, &Job::new(None)).unwrap();
    t.update(&Job::new(None)).unwrap();
    let s = t.incr_stats();
    assert_eq!(s.rebuilds, 0, "{s:?}");
    assert!(
        s.arrival_only > 0 && s.arrival_only < s.forward,
        "{s:?} in a cone of {cone}"
    );
    assert_equal_full(&mut t, &d.db, &k, "after the resize");
}

/// Without a wire model a move changes no value: the marked vertices compute the values they
/// had, and the propagation stops there instead of running through the fan-out cone.
#[test]
fn a_change_that_changes_nothing_stops_at_once() {
    let k = TimingKnobs {
        wire: "none".to_owned(),
        ..knobs("correlate")
    };
    let mut d = design(5_000, 13, libs());
    let (mut t, _) = crate::from_db(&d.db, &k, &WireKnobs::default(), &Job::new(None)).unwrap();
    t.update(&Job::new(None)).unwrap();
    // The gate with the largest fan-out cone.
    let snap = d.db.snapshot();
    let (inst, cone) = d
        .insts
        .iter()
        .map(|&i| {
            let out = *snap.design.pins_of(i).last().unwrap();
            let v = t
                .graph()
                .vertex(sc_timing::source::SrcPin(out.raw()))
                .unwrap();
            (i, t.fanout_cone(VertexId(v)).len())
        })
        .max_by_key(|x| x.1)
        .unwrap();
    assert!(cone > 500, "{cone}");
    let mut x = d.db.begin();
    x.place(inst, Point { x: 1, y: 1 }, Orient::N, PlaceStatus::Placed)
        .unwrap();
    let _ = x.commit("move");
    t.sync_db(&d.db, &Job::new(None)).unwrap();
    t.update(&Job::new(None)).unwrap();
    let s = t.incr_stats();
    assert!(
        s.forward > 0 && s.stopped == s.forward && s.backward == 0 && s.endpoints == 0,
        "{s:?}"
    );
    assert!(
        s.forward * 10 < u64::try_from(cone).unwrap(),
        "{s:?} against a cone of {cone}"
    );
    assert_equal_full(&mut t, &d.db, &k, "after the move");
}

/// A query propagates only as far as it needs: the arrival at an input port (level 0) after a
/// resize computes nothing, the slack of the resized gate's input computes the forward
/// frontier and the backward one down to that pin, and the rest waits for a full read.
#[test]
fn queries_propagate_only_as_far_as_they_need() {
    let k = knobs("correlate");
    let mut d = design(5_000, 14, libs());
    let (mut t, _) = crate::from_db(&d.db, &k, &WireKnobs::default(), &Job::new(None)).unwrap();
    t.update(&Job::new(None)).unwrap();
    let snap = d.db.snapshot();
    let libs = snap.design.libs.clone().unwrap();
    // A gate whose input is not at level 0, with a family to resize within.
    let (inst, pin) = d
        .insts
        .iter()
        .find_map(|&i| {
            let MasterRef::LibCell(c) = *snap.design.insts.master.get(i.raw()) else {
                return None;
            };
            let first = snap.design.pins_of(i)[0];
            let v = t.graph().vertex(sc_timing::source::SrcPin(first.raw()))?;
            (libs.master(c).seq.is_none()
                && !same_family(&libs, c).is_empty()
                && v >= t.graph().level_start[1])
                .then_some((i, VertexId(v)))
        })
        .unwrap();
    let MasterRef::LibCell(c) = *snap.design.insts.master.get(inst.raw()) else {
        unreachable!()
    };
    let mut x = d.db.begin();
    x.set_master(inst, MasterRef::LibCell(same_family(&libs, c)[0]))
        .unwrap();
    let _ = x.commit("resize");
    t.sync_db(&d.db, &Job::new(None)).unwrap();
    let port = t.vertex("in0").unwrap();
    assert!(port.0 < t.graph().level_start[1]);
    let _ = t.arrival(port, SC).unwrap();
    // Level 0 only: the ports that drive the nets of the gate's inputs.
    let first = t.incr_stats();
    assert!(
        first.backward == 0 && first.forward <= u64::from(t.graph().level_start[1]),
        "{first:?}"
    );
    let mut f = fresh(&d.db, &k);
    for el in El::ALL {
        assert_eq!(
            t.slack(pin, SC, el).unwrap().map(|s| s.map(f64::to_bits)),
            f.slack(pin, SC, el).unwrap().map(|s| s.map(f64::to_bits))
        );
    }
    let lazy = t.incr_stats();
    assert!(
        lazy.forward > first.forward && lazy.backward > 0,
        "{lazy:?}"
    );
    assert_equal(&mut t, &mut f, "after a full read");
    let all = t.incr_stats();
    assert!(all.backward > lazy.backward, "{lazy:?} then {all:?}");
}

/// The edits of the property test on the 20 000-cell design of the determinism tests (with I/O
/// pins and wires): what a timer reads after them does not depend on the thread count, and it
/// is what a fresh timer reads.
#[test]
fn incremental_bit_identical_1_8_16_on_20k() {
    let k = knobs("correlate");
    let run = |threads: usize| {
        run_at(threads, || {
            let mut d = design(20_000, 20_261_027, libs());
            let (mut t, _) =
                crate::from_db(&d.db, &k, &WireKnobs::default(), &Job::new(None)).unwrap();
            t.update(&Job::new(None)).unwrap();
            let mut f = fresh(&d.db, &k);
            for (i, e) in local_edits(31, 30).into_iter().enumerate() {
                apply(&mut d, e);
                t.sync_db(&d.db, &Job::new(None)).unwrap();
                if i % 10 == 9 {
                    f = fresh(&d.db, &k);
                    assert_query(&mut t, &mut f, e.a ^ e.b);
                }
            }
            // The last edit is the thirtieth, so `f` is of the final design.
            assert_equal(&mut t, &mut f, &format!("{threads} threads"));
            let s = t.incr_stats();
            assert!(s.forward > 0 && s.backward > 0, "{s:?}");
            everything(&mut t)
        })
        .unwrap()
    };
    let one = run(1);
    assert!(one.0.len() > 400_000, "{}", one.0.len());
    for threads in [8, 16] {
        assert!(
            run(threads) == one,
            "{threads} threads differ from 1 thread"
        );
    }
}

/// Gain mode, whatever the property tests above draw: after 40 edits of a fixed seed
/// (resizes, moves, connections, I/O pin moves and constraints) the timer reads what a fresh
/// timer reads, compared every fourth edit, without wires and with Steiner wires and the Ceff
/// model (whose solve calls the fit).
#[test]
fn gain_incremental_equals_full_after_edits() {
    for wires in [false, true] {
        run_edits(
            2_000,
            &edits(59, 40),
            59,
            Setup {
                correlate: false,
                wires,
            },
            4,
            Extra::None,
        );
    }
}

/// Correlate mode with Steiner wires: 30 local edits on 5000 cells give the
/// same bits at 1, 8 and 16 threads, and those of a fresh timer.
#[test]
fn correlate_incremental_bit_identical_1_8_16() {
    let k = knobs("correlate");
    assert_eq!(k.wire, "steiner");
    let run = |threads: usize| {
        run_at(threads, || {
            let mut d = design(5_000, 59, libs());
            let (mut t, _) =
                crate::from_db(&d.db, &k, &WireKnobs::default(), &Job::new(None)).unwrap();
            t.update(&Job::new(None)).unwrap();
            for e in local_edits(59, 30) {
                apply(&mut d, e);
                t.sync_db(&d.db, &Job::new(None)).unwrap();
            }
            let mut f = fresh(&d.db, &k);
            assert_equal(&mut t, &mut f, &format!("{threads} threads"));
            everything(&mut t)
        })
        .unwrap()
    };
    let one = run(1);
    assert!(one.0.len() > 100_000, "{}", one.0.len());
    for threads in [8, 16] {
        assert!(
            run(threads) == one,
            "{threads} threads differ from 1 thread"
        );
    }
}

/// A budget spent in the middle of a propagation loses no pending work: the next update
/// finishes it, and the values are those of a fresh timer.
#[test]
fn a_spent_budget_loses_no_pending_work() {
    let k = knobs("correlate");
    let mut d = design(2_000, 17, libs());
    let (mut t, _) = crate::from_db(&d.db, &k, &WireKnobs::default(), &Job::new(None)).unwrap();
    t.update(&Job::new(None)).unwrap();
    for e in local_edits(18, 10) {
        apply(&mut d, e);
    }
    t.sync_db(&d.db, &Job::new(None)).unwrap();
    let e = t.update(&Job::new(Some(3))).unwrap_err();
    assert_eq!(e.code().as_str(), "KRN0002");
    // More small budgets, each spent at some level, then one without a bound.
    for _ in 0..20 {
        if t.update(&Job::new(Some(3))).is_ok() {
            break;
        }
    }
    t.update(&Job::new(None)).unwrap();
    assert_equal_full(&mut t, &d.db, &k, "after spent budgets");
}

/// The stored values, read after a sync and a lazy query, are all of the new epoch.
#[test]
fn stored_values_after_a_lazy_read_are_of_the_new_epoch() {
    let k = knobs("correlate");
    let mut d = design(2_000, 19, libs());
    let (mut t, _) = crate::from_db(&d.db, &k, &WireKnobs::default(), &Job::new(None)).unwrap();
    t.update(&Job::new(None)).unwrap();
    for e in local_edits(20, 3) {
        apply(&mut d, e);
    }
    t.sync_db(&d.db, &Job::new(None)).unwrap();
    // Level 0 only.
    let _ = t.arrival(VertexId(0), SC).unwrap();
    let mut f = fresh(&d.db, &k);
    let bits = |t: &mut Timer| -> Vec<u64> {
        let v = t.values(sc_timing::Scenario(0)).unwrap();
        let mut b: Vec<u64> = v.tag_slots.iter().map(|x| u64::from(x.0)).collect();
        for a in [&v.arrival, &v.required, &v.slew] {
            b.extend(a.iter().map(|x| x.to_bits()));
        }
        b
    };
    assert!(bits(&mut t) == bits(&mut f), "values() mixes epochs");
    let notes = |t: &mut Timer| format!("{:?}", t.notes().unwrap());
    assert_eq!(notes(&mut t), notes(&mut f));
}

/// A source that gives some pins other locations than the design: placement moving cells
/// before it commits them.
struct Moved {
    inner: sc_timing::source::netlist::NetlistSource,
    at: Arc<Mutex<BTreeMap<u32, Point>>>,
}

impl sc_timing::TimingSource for Moved {
    fn input(
        &self,
        lib: &sc_timing::delay::PackedLib,
        job: &Job,
    ) -> Result<sc_timing::source::GraphInput, craft_api::diag::Diagnostic> {
        self.inner.input(lib, job)
    }

    fn objects(&self) -> &dyn sc_timing::source::ObjectIndex {
        self.inner.objects()
    }

    fn names(&self) -> &dyn sc_timing::source::Names {
        self.inner.names()
    }

    fn location(
        &self,
        pin: sc_timing::source::SrcPin,
        at: &sc_timing::para::Placed<'_>,
    ) -> Option<Point> {
        let moved = self.at.lock().unwrap().get(&pin.0).copied();
        moved.or_else(|| self.inner.location(pin, at))
    }
}

/// After cells move in a source that is not the netlist, `locations_changed` and an update
/// give what a fresh timer of that source gives, for less work than a full update.
#[test]
fn locations_changed_equals_a_fresh_timer() {
    use sc_timing::TimingSource as _;
    use sc_timing::source::netlist::NetlistSource;
    let k = knobs("correlate");
    let d = design(2_000, 21, libs());
    let snap = d.db.snapshot();
    let libs = snap.design.libs.clone().unwrap();
    let placed = craft_db::DesignPlacement::new(&snap);
    let mut para = sc_timing::Estimator::new();
    let at: Arc<Mutex<BTreeMap<u32, Point>>> = Arc::default();
    let make = |at: &Arc<Mutex<BTreeMap<u32, Point>>>, para: &mut sc_timing::Estimator| {
        let src = Moved {
            inner: NetlistSource::new(&snap).unwrap(),
            at: Arc::clone(at),
        };
        Timer::with_source(
            Box::new(src),
            &placed,
            para,
            &libs,
            &snap.design.constraints,
            &k,
            &WireKnobs::default(),
            None,
            &Job::new(None),
        )
        .unwrap()
        .0
    };
    let mut t = make(&at, &mut para);
    let before = state(&mut t);
    // Ten cells move 50 um to the right.
    let plain = NetlistSource::new(&snap).unwrap();
    for &i in d.insts.iter().take(10) {
        for p in snap.design.pins_of(i) {
            let pin = sc_timing::source::SrcPin(p.raw());
            let mut l = plain
                .location(pin, &sc_timing::para::Placed::of(&placed))
                .unwrap();
            l.x += 50_000;
            at.lock().unwrap().insert(pin.0, l);
        }
    }
    t.locations_changed(&placed, &mut para).unwrap();
    let job = Job::new(None);
    t.update(&job).unwrap();
    let mut f = make(&at, &mut sc_timing::Estimator::new());
    let full = Job::new(None);
    f.update_full(&full).unwrap();
    let after = state(&mut t);
    assert!(after != before, "the move changed nothing");
    assert!(after == state(&mut f), "differs from a fresh timer");
    assert!(
        job.progress().done < full.progress().done,
        "{} work units against {}",
        job.progress().done,
        full.progress().done
    );
}

/// What a topology edit does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Topology {
    /// A buffer in front of a gate input (its input on the net of the pin, its output on a
    /// new net that the pin moves to).
    Insert,
    /// [`Topology::Insert`] on a plain data net, which the timer always patches: any other
    /// insertion may pick a net that it builds again for.
    Plain,
    /// The removal of a buffer inserted before: the pins on its output move to the net of its
    /// input.
    Remove,
    /// An insertion, synced, then its undo: the rows of the buffer and its net go.
    InsertUndo,
    /// A removal, synced, then its undo: the buffer comes back to life.
    RemoveUndo,
    /// A buffer whose name a `-through` list of `EXC_SDC` matches (`g2*/X`), in front of a
    /// gate input on a plain data net: the exception changes, so the timer builds again.
    Through,
    /// A buffer in front of the clock pin of a flop on `clk`: the clock network changes, so
    /// the timer builds again.
    Clock,
}

/// Inserts the buffer `name` in front of `p` in the open transaction `t`. False when `p` is
/// on no net.
fn insert_in(t: &mut craft_db::Txn<'_>, name: &str, p: PinId, at: u64) -> Option<InstId> {
    let n = (*t.design().pins.net.get(p.raw()))?;
    let top = t.design().top.unwrap();
    let buf = libs().cell("sky130_fd_sc_hd__buf_1").unwrap();
    let inst = t
        .add_inst(craft_db::ROOT_SCOPE, name, top, MasterRef::LibCell(buf))
        .unwrap();
    let out = t
        .add_net(craft_db::ROOT_SCOPE, &format!("n_{name}"), top)
        .unwrap();
    let pa = t.add_pin(inst, "A").unwrap();
    t.connect(pa, Some(n)).unwrap();
    let px = t.add_pin(inst, "X").unwrap();
    t.connect(px, Some(out)).unwrap();
    t.connect(p, Some(out)).unwrap();
    let xy = Point {
        x: i32::try_from(at % 2_000_000).unwrap(),
        y: i32::try_from((at >> 32) % 2_000_000).unwrap(),
    };
    t.place(inst, xy, Orient::N, PlaceStatus::Placed).unwrap();
    Some(inst)
}

/// Removes buffer `inst` in the open transaction `t`, and its output net, as the recovery of
/// `opt.repair_design` does.
fn remove_in(t: &mut craft_db::Txn<'_>, inst: InstId) {
    let design = t.design().clone();
    let pins = design.pins_of(inst);
    let (pa, px) = (pins[0], pins[1]);
    let nin = *design.pins.net.get(pa.raw());
    let nout = *design.pins.net.get(px.raw());
    if let Some(nout) = nout {
        for &p in design.net_pins().row(nout.index()) {
            if p != px {
                t.connect(p, nin).unwrap();
            }
        }
    }
    t.delete_inst(inst).unwrap();
    if let Some(nout) = nout {
        t.delete_nets(&[nout]).unwrap();
    }
}

/// Whether the net on gate input `p` is a constant in the graph of `t`, tied or by
/// propagation: its net arc is disabled.
fn on_constant_net(t: &Timer, p: PinId) -> bool {
    let g = t.graph();
    g.vertex(sc_timing::source::SrcPin(p.raw()))
        .is_some_and(|v| {
            g.fanin
                .row(v as usize)
                .iter()
                .any(|a| g.arcs.disabled[a.0 as usize])
        })
}

/// Applies the topology edit `kind`, from two random numbers, in one commit. For the kinds
/// with an undo, `t` syncs after the commit and the undo follows it. Returns whether the
/// design changed.
fn apply_topology(d: &mut Design, t: &mut Timer, kind: Topology, a: u64, b: u64) -> bool {
    let k = d.added;
    match kind {
        Topology::Insert | Topology::Plain | Topology::InsertUndo | Topology::Through => {
            // A gate input on a net, for some kinds on a plain data net.
            let plain = matches!(kind, Topology::Plain | Topology::Through);
            let snap = d.db.snapshot();
            let on: Vec<PinId> = d
                .inputs
                .iter()
                .copied()
                .filter(|p| {
                    snap.design
                        .pins
                        .net
                        .get(p.raw())
                        .is_some_and(|n| !plain || !d.special.contains(&n))
                        // A net that constants make constant (a gate reading a tie cell) is
                        // built again by an edit, not patched.
                        && (!plain || !on_constant_net(t, *p))
                })
                .collect();
            let p = pick(&on, a);
            let name = if kind == Topology::Through {
                format!("g2buf{k}")
            } else {
                format!("buf{k}")
            };
            d.added += 1;
            let mut x = d.db.begin();
            let inst = insert_in(&mut x, &name, p, b);
            let _ = x.commit("insert");
            let Some(inst) = inst else {
                return false;
            };
            if kind == Topology::InsertUndo {
                t.sync_db(&d.db, &Job::new(None)).unwrap();
                d.db.undo().unwrap();
            } else {
                d.buffers.push(inst);
            }
            true
        }
        Topology::Clock => {
            let p = pick(&d.clock_pins, a);
            d.added += 1;
            let mut x = d.db.begin();
            let _ = insert_in(&mut x, &format!("cbuf{k}"), p, b);
            let _ = x.commit("clock buffer");
            true
        }
        Topology::Remove | Topology::RemoveUndo => {
            if d.buffers.is_empty() {
                return false;
            }
            let i = usize::try_from(a % u64::try_from(d.buffers.len()).unwrap()).unwrap();
            let inst = d.buffers[i];
            let mut x = d.db.begin();
            remove_in(&mut x, inst);
            let _ = x.commit("remove");
            if kind == Topology::RemoveUndo {
                t.sync_db(&d.db, &Job::new(None)).unwrap();
                d.db.undo().unwrap();
            } else {
                d.buffers.remove(i);
            }
            true
        }
    }
}

/// Edits with topology edits among them: kinds 10 and 11 insert a buffer, 12 removes one, 13
/// inserts one and undoes it, 14 removes one and undoes it.
fn arb_topology_edit() -> impl Strategy<Value = Edit> {
    (0_u8..15, any::<u64>(), any::<u64>()).prop_map(|(kind, a, b)| Edit { kind, a, b })
}

/// What a run of [`run_topology`] gives: every value through the readers, the statistics,
/// the topology edits made, and whether one was patched after the graph was renumbered
/// in place.
struct TopoRun {
    bits: Vec<u64>,
    text: String,
    stats: sc_timing::incr::IncrStats,
    topology_edits: u64,
    patched_after_overflow: bool,
    /// The renumberings in place that syncs made (not full updates).
    sync_renumbers: u64,
    /// The undo edits that changed the design.
    undos: u64,
}

/// Inserts buffers on plain data nets, one sync each, until the graph has an overflow or, with a
/// bound `rebuild` below the default, until a sync has renumbered (`renumbered` syncs did
/// before): a draw can place all its insertions in spare slots. Returns the number of edits.
fn force_overflow(d: &mut Design, t: &mut Timer, renumbered: u64, rebuild: f64, e: Edit) -> u64 {
    let low = rebuild < TimingKnobs::default().overflow_rebuild;
    let start = t.incr_stats().renumbers;
    let mut n = 0;
    while if low {
        renumbered + t.incr_stats().renumbers == start
    } else {
        t.graph().overflow_len() == 0
    } {
        assert!(n < 200, "no overflow after {n} insertions");
        assert!(apply_topology(d, t, Topology::Plain, e.a, e.b));
        t.sync_db(&d.db, &Job::new(None)).unwrap();
        n += 1;
    }
    n
}

/// Runs `edits` with topology edits on a design with every construct (`Extra::All`) and
/// the bound `rebuild` of the overflow, as `run_edits` does: a lazy query after each sync,
/// the graph and every value against a fresh timer after every fifth edit and at the end.
/// Edits 0, 1, 5 and 8 are forced to be buffer insertions, edit 10 one on a plain data net,
/// edit 2 a buffer that a `-through` list matches, edit 4 one on a clock net, edit 6 an
/// insertion with its undo and edit 7 a removal with its undo; after edit 8 more insertions
/// make an overflow if there is none ([`force_overflow`]), and a full update renumbers the graph. A connection that closes a loop is undone. With `check`, every sync runs `timing.check_full`.
fn run_topology(
    edits: &[Edit],
    seed: u64,
    correlate: bool,
    wires: bool,
    cells: usize,
    rebuild: f64,
    check: bool,
) -> TopoRun {
    let k = TimingKnobs {
        wire: if wires { "steiner" } else { "none" }.to_owned(),
        overflow_rebuild: rebuild,
        check_full: check,
        ..knobs(if correlate { "correlate" } else { "gain" })
    };
    let mut d = design_with(cells, seed, libs(), Extra::All);
    let (mut t, _) = crate::from_db(&d.db, &k, &WireKnobs::default(), &Job::new(None)).unwrap();
    t.update(&Job::new(None)).unwrap();
    assert!(t.tags(sc_timing::Scenario(0)).unwrap().states().len() > 1);
    let (mut topology_edits, mut patched_after_overflow, mut undos) = (0, false, 0);
    let mut sync_renumbers = 0;
    for (i, &e) in edits.iter().enumerate() {
        let kind = match (i, e.kind) {
            (2, _) => Some(Topology::Through),
            (4, _) => Some(Topology::Clock),
            (6, _) => Some(Topology::InsertUndo),
            (7, _) => Some(Topology::RemoveUndo),
            // An edit after the full update that is patched whatever the draw.
            (10, _) => Some(Topology::Plain),
            (0 | 1 | 5 | 8, _) | (_, 10 | 11) => Some(Topology::Insert),
            (_, 12) => Some(Topology::Remove),
            (_, 13) => Some(Topology::InsertUndo),
            (_, 14) => Some(Topology::RemoveUndo),
            _ => None,
        };
        let before = t.incr_stats();
        match kind {
            Some(kind) => {
                // The forced edits build again; the others count.
                let changed = apply_topology(&mut d, &mut t, kind, e.a, e.b);
                if changed && !matches!(kind, Topology::Through | Topology::Clock) {
                    topology_edits += 1;
                }
                if changed && matches!(kind, Topology::InsertUndo | Topology::RemoveUndo) {
                    undos += 1;
                }
            }
            None => apply(&mut d, e),
        }
        t.sync_db(&d.db, &Job::new(None)).unwrap();
        if kind.is_none() && t.graph().loops {
            // A connection closed a combinational loop. The timer builds a graph with a loop
            // again at every edit, so none of the edits after it would be patched.
            d.db.undo().unwrap();
            t.sync_db(&d.db, &Job::new(None)).unwrap();
            assert!(!t.graph().loops);
        }
        sync_renumbers += t.incr_stats().renumbers - before.renumbers;
        if i == 8 {
            let before = t.incr_stats().renumbers;
            topology_edits += force_overflow(&mut d, &mut t, sync_renumbers, rebuild, e);
            sync_renumbers += t.incr_stats().renumbers - before;
            // A full update renumbers a graph with overflow.
            t.update_full(&Job::new(None)).unwrap();
        }
        let after = t.incr_stats();
        if before.renumbers > 0 && after.topology > before.topology {
            patched_after_overflow = true;
        }
        if (i + 1) % 5 == 0 || i + 1 == edits.len() {
            let mut f = fresh(&d.db, &k);
            // The patched graph is the graph of a fresh build, in another layout.
            assert_eq!(t.graph_difference(&f), None, "after edit {i} ({e:?})");
            assert_query(&mut t, &mut f, e.a ^ e.b);
            assert_same_state(&mut t, &mut f, &format!("after edit {i} ({e:?})"));
        } else {
            lazy_query(&mut t, e.a ^ e.b);
        }
    }
    assert_equal_full(&mut t, &d.db, &k, "after the last edit");
    let (bits, text) = everything(&mut t);
    TopoRun {
        bits,
        text,
        stats: t.incr_stats(),
        topology_edits,
        patched_after_overflow,
        sync_renumbers,
        undos,
    }
}

/// The checks of `topology_edits_equal_full` for one set of edits on `cells` cells: with no
/// bound of the overflow, the default one, and one so low that every topology edit renumbers
/// in place (checked by `timing.check_full` only with `check_low`), each run at one thread; the
/// runs with the default and the lowest bound again at 8 and 16 threads.
fn check_topology(
    edits: &[Edit],
    seed: u64,
    correlate: bool,
    wires: bool,
    cells: usize,
    check_low: bool,
) -> Result<(), TestCaseError> {
    let default = TimingKnobs::default().overflow_rebuild;
    for (rebuild, check, threads_too) in [
        (1.0, true, false),
        (default, true, true),
        (0.0005, check_low, true),
    ] {
        let one = run_at(1, || {
            run_topology(edits, seed, correlate, wires, cells, rebuild, check)
        })
        .unwrap();
        let s = one.stats;
        prop_assert!(
            s.rebuilds_resolution + s.resolution_patched >= 1 && s.rebuilds_clock_network >= 1,
            "{s:?}"
        );
        // Both forced undos happened.
        prop_assert!(one.undos >= 2, "{} undos: {s:?}", one.undos);
        // A meaningful share of the topology edits is patched in place, whatever the bound
        // of the overflow.
        prop_assert!(
            4 * s.topology >= one.topology_edits,
            "{} of {}: {s:?}",
            s.topology,
            one.topology_edits
        );
        // An overflow renumbers in place, and edits after it are patched again.
        prop_assert!(s.renumbers >= 1, "{s:?}");
        prop_assert!(one.patched_after_overflow, "{s:?}");
        // With the lowest bound the syncs renumber in place themselves.
        if rebuild < default {
            prop_assert!(one.sync_renumbers >= 1, "{s:?}");
        }
        if !threads_too {
            continue;
        }
        for threads in [8, 16] {
            let other = run_at(threads, || {
                run_topology(edits, seed, correlate, wires, cells, rebuild, false)
            })
            .unwrap();
            prop_assert!(
                other.bits == one.bits,
                "{threads} threads differ from 1 thread"
            );
            prop_assert_eq!(&other.text, &one.text);
        }
    }
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 1, ..ProptestConfig::default() })]

    /// Buffer insertions and removals, their undos, a buffer that a `-through` list matches
    /// and one on a clock net among the edits of `incremental_equals_full`, on a design with
    /// latches, generated clocks, clock groups, a tie cell and exceptions, with the syncs
    /// checked by `timing.check_full`: the timer patches most of them into the graph, builds
    /// again for the exception and the clock net, and reads what a fresh timer reads, bit for
    /// bit, at 1, 8 and 16 threads with the default bound of the overflow. A full update in
    /// the middle renumbers the graph and the edits after it are patched again; with a bound
    /// so low that the overflow passes it, a sync renumbers in place. The forced edits make every
    /// assertion hold for any draw, so one case runs here.
    #[test]
    fn topology_edits_equal_full(
        edits in prop::collection::vec(arb_topology_edit(), 12),
        seed in any::<u64>(),
        correlate in any::<bool>(),
        wires in any::<bool>(),
    ) {
        check_topology(&edits, seed, correlate, wires, 400, true)?;
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 16, ..ProptestConfig::default() })]

    /// The long form: 16 cases of 30 edits on 2000 cells, `timing.check_full` on with all
    /// three bounds.
    #[test]
    #[ignore = "long; run with --run-ignored"]
    fn topology_edits_equal_full_long(
        edits in prop::collection::vec(arb_topology_edit(), 30),
        seed in any::<u64>(),
        correlate in any::<bool>(),
        wires in any::<bool>(),
    ) {
        check_topology(&edits, seed, correlate, wires, 2_000, true)?;
    }
}

/// The draw of issue #2243: its insertions before edit 8 all fit in spare slots, so the full
/// update finds an overflow only when the run forces one.
#[test]
fn topology_edits_that_fit_in_spare_slots_still_renumber() {
    let edits: Vec<Edit> = [
        (0, 14_866_376_879_674_047_079, 11_360_122_505_978_370_262),
        (2, 13_748_979_968_275_607_204, 18_087_239_394_756_003_568),
        (13, 2_911_764_007_671_814_415, 656_760_486_319_031_837),
        (13, 2_309_285_391_262_343_959, 14_083_635_645_984_485_998),
        (12, 4_051_694_816_147_760_403, 11_374_425_971_062_427_885),
        (9, 17_577_986_850_889_022_488, 12_557_614_517_324_834_071),
        (14, 3_059_455_378_529_543_800, 3_951_564_644_149_925_209),
        (2, 11_028_691_828_525_243_822, 5_912_474_577_791_354_689),
        (0, 18_037_122_328_620_062_180, 7_826_240_794_547_505_323),
        (12, 8_904_824_127_401_934_238, 3_364_705_821_594_407_944),
        (10, 6_669_434_268_631_153_028, 12_843_528_552_392_304_495),
        (8, 14_602_268_620_760_834_568, 10_386_311_609_307_658_938),
    ]
    .map(|(kind, a, b)| Edit { kind, a, b })
    .to_vec();
    check_topology(&edits, 16_951_015_994_636_425_676, false, false, 400, true).unwrap();
}

/// The setup slack by edge of every timed endpoint, by vertex.
fn setups(t: &mut Timer) -> BTreeMap<VertexId, [f64; 2]> {
    let eps: Vec<VertexId> = t
        .endpoints()
        .iter()
        .enumerate()
        .filter(|&(i, _)| t.is_constrained(i))
        .map(|(_, e)| e.vertex)
        .collect();
    eps.into_iter()
        .filter_map(|v| t.slack(v, SC, El::Late).unwrap().map(|s| (v, s)))
        .collect()
}

/// The change of each endpoint from `before` to `after` that is not zero, in the order of
/// `Graph::key`, as bits.
fn setup_changes(
    t: &Timer,
    before: &BTreeMap<VertexId, [f64; 2]>,
    after: &BTreeMap<VertexId, [f64; 2]>,
) -> Vec<(VertexId, [u64; 2])> {
    let none = [f64::INFINITY; 2];
    let mut out = Vec::new();
    for v in before
        .keys()
        .chain(after.keys())
        .collect::<std::collections::BTreeSet<_>>()
    {
        let (a, b) = (
            before.get(v).unwrap_or(&none),
            after.get(v).unwrap_or(&none),
        );
        let d: [f64; 2] = std::array::from_fn(|k| {
            if a[k].is_finite() || b[k].is_finite() {
                (b[k] - a[k]) + 0.0
            } else {
                0.0
            }
        });
        if d.iter().any(|x| x.to_bits() != 0) {
            out.push((*v, d.map(f64::to_bits)));
        }
    }
    out.sort_by_key(|&(v, _)| t.graph().key(v.0));
    out
}

fn delta_bits(d: &sc_timing::Delta) -> Vec<(VertexId, [u64; 2])> {
    d.endpoints
        .iter()
        .map(|&(v, x)| (v, x.map(f64::to_bits)))
        .collect()
}

/// The resize of `inst` to the cell with `_2` for its `_1`, if there is one.
fn bigger(d: &Design, libs: &LibSet, inst: InstId) -> Option<sc_timing::Move> {
    let MasterRef::LibCell(c) = *d.db.snapshot().design.insts.master.get(inst.raw()) else {
        return None;
    };
    let name = libs.master(c).name.clone();
    let base = name.strip_suffix("_1")?;
    let to = libs.cell(&format!("{base}_2"))?;
    Some(sc_timing::Move::Resize { inst, to })
}

/// The vertices behind a pin where a clock is data, that pin included.
fn behind_starts(t: &Timer) -> std::collections::BTreeSet<VertexId> {
    let g = t.graph();
    let mut out = std::collections::BTreeSet::new();
    let mut todo: Vec<VertexId> = t.clock_net().starts.iter().map(|s| s.0).collect();
    while let Some(v) = todo.pop() {
        if out.insert(v) {
            todo.extend(
                (g.fanout.row(v.0 as usize).iter()).map(|a| VertexId(g.arcs.to[a.0 as usize])),
            );
        }
    }
    out
}

/// Commits `mv`, a resize.
fn commit_resize(d: &mut Design, mv: &sc_timing::Move) {
    let sc_timing::Move::Resize { inst, to } = mv else {
        unreachable!()
    };
    let mut x = d.db.begin();
    x.set_master(*inst, MasterRef::LibCell(*to)).unwrap();
    let _ = x.commit("resize");
}

/// The cone of a resize equals the committed resize bit for bit on a design with generated
/// clocks, clock groups, a divider flop that gates read as data, a tie cell and exceptions of
/// every kind (false paths with `-through` lists, multicycles, a maximum delay), with Steiner
/// wires and the Ceff model: the frozen boundary values carry the tags with their exception
/// states, and the checks apply the exceptions and the clock relations as the update does.
#[test]
fn evaluate_matches_commit_with_exceptions_and_generated_clocks() {
    let k = knobs("correlate");
    let libs = libs();
    let mut d = design_with(1500, 61, libs.clone(), Extra::Mixed);
    let (mut t, _) = crate::from_db(&d.db, &k, &WireKnobs::default(), &Job::new(None)).unwrap();
    t.update(&Job::new(None)).unwrap();
    assert!(
        t.resolved().clocks.len() >= 4,
        "{} clocks",
        t.resolved().clocks.len()
    );
    let (mut compared, mut moved, mut refused, mut held) = (0, 0, 0, 0);
    let mut names = std::collections::BTreeSet::new();
    for inst in d.insts.clone().into_iter().step_by(3) {
        let Some(mv) = bigger(&d, &libs, inst) else {
            continue;
        };
        let before = setups(&mut t);
        let state_before = state(&mut t);
        let delta = match t.evaluate_db(&d.db, &mv, u32::MAX, &Job::new(None)) {
            Ok(delta) => delta,
            // A cell on the way of the divider clock to the gates that read it as data.
            Err(e) => {
                assert_eq!(e.code().as_str(), "TIM0615", "{mv:?}: {}", e.message);
                assert!(state(&mut t) == state_before, "{mv:?} changed the state");
                refused += 1;
                continue;
            }
        };
        assert!(state(&mut t) == state_before, "{mv:?} changed the state");
        assert!(!delta.truncated);
        commit_resize(&mut d, &mv);
        t.sync_db(&d.db, &Job::new(None)).unwrap();
        t.update(&Job::new(None)).unwrap();
        let after = setups(&mut t);
        let (mut cone, mut real) = (delta_bits(&delta), setup_changes(&t, &before, &after));
        if delta.clock_held {
            // A register that loads the net of the divider clock: what is behind a pin where the
            // clock is data is held.
            held += 1;
            let behind = behind_starts(&t);
            cone.retain(|e| !behind.contains(&e.0));
            real.retain(|e| !behind.contains(&e.0));
        }
        assert_eq!(cone, real, "{mv:?}");
        assert_eq!(t.incr_stats().rebuilds, 0);
        compared += 1;
        moved += usize::from(!delta.endpoints.is_empty());
        names.extend(delta.endpoints.iter().map(|&(v, _)| t.name(v)));
        if compared == 30 {
            break;
        }
    }
    assert!(
        compared >= 30 && moved >= 15,
        "{compared} compared, {moved} moved"
    );
    // The registers on the net of the divider clock are judged, with the clock as data held.
    assert_eq!((refused, held), (0, 1));
    // Endpoints of the generated clock `gclk` (every twentieth flop, which the multicycle
    // moves) and of the divider clock were reached.
    let flops = |f: &dyn Fn(u32) -> bool| {
        names.iter().any(|n| {
            n.strip_prefix('f')
                .and_then(|r| r.strip_suffix("/D"))
                .and_then(|r| r.parse::<u32>().ok())
                .is_some_and(f)
        })
    };
    assert!(flops(&|i| i % 20 == 19 && i % 40 != 39), "{names:?}");
    assert!(flops(&|i| i % 10 == 9 && i % 20 != 19), "{names:?}");
    // The statistic counted the commits and found no disagreement.
    let s = t.cone_stats();
    assert_eq!((s.evaluated, s.disagreed), (30, 0), "{s:?}");
}

/// The cone of a move on a design with latches: the time borrowing is not iterated, the
/// borrows of the update before are held, so the cone equals the commit unless a borrow
/// changes. The values around it stay as they were.
#[test]
fn evaluate_in_a_design_with_latches_leaves_the_state() {
    let k = knobs("correlate");
    let libs = libs();
    let d = design_with(1500, 63, libs.clone(), Extra::Latches);
    let (mut t, _) = crate::from_db(&d.db, &k, &WireKnobs::default(), &Job::new(None)).unwrap();
    t.update(&Job::new(None)).unwrap();
    assert!(
        t.latch_rounds(sc_timing::Scenario(0)).unwrap() > 1,
        "no latch borrows"
    );
    let before = state(&mut t);
    let (mut ok, mut held) = (0, 0);
    for inst in d.insts.iter().step_by(3) {
        let Some(mv) = bigger(&d, &libs, *inst) else {
            continue;
        };
        let delta = t
            .evaluate_db(&d.db, &mv, u32::MAX, &Job::new(None))
            .unwrap();
        ok += 1;
        held += usize::from(delta.truncated);
    }
    assert!(ok > 30);
    // A cone that reaches the data pin of a latch holds the departure of its output and says
    // it does not show the whole effect; one that reaches none is whole.
    assert!(
        held > 0 && held < ok,
        "{held} of {ok} cones hold a latch output"
    );
    assert!(state(&mut t) == before, "evaluate changed the state");
}

/// 30 moves (resizes and buffers, some with a cone cut short, some that do not apply) on the
/// 20 000-cell design give the same answers at 1, 8 and 16 threads, leave the state of the
/// timer as it was, and the whole resizes among them equal their commits.
#[test]
fn evaluate_bit_identical_1_8_16_on_20k() {
    let k = knobs("correlate");
    let run = |threads: usize| {
        run_at(threads, || {
            let mut d = design(20_000, 20_261_027, libs());
            let libs = libs();
            let (mut t, _) =
                crate::from_db(&d.db, &k, &WireKnobs::default(), &Job::new(None)).unwrap();
            t.update(&Job::new(None)).unwrap();
            let mut moves: Vec<sc_timing::Move> = d
                .insts
                .iter()
                .step_by(997)
                .filter_map(|&i| bigger(&d, &libs, i))
                .take(16)
                .collect();
            let buf = libs.cell("sky130_fd_sc_hd__buf_2").unwrap();
            let snap = d.db.snapshot();
            for (n, &p) in d.inputs.iter().step_by(1_499).take(14).enumerate() {
                let net = (*snap.design.pins.net.get(p.raw())).unwrap();
                moves.push(sc_timing::Move::Buffer {
                    net,
                    cell: buf,
                    sinks: vec![p],
                    at: Point {
                        x: 100_000 * i32::try_from(n + 1).unwrap(),
                        y: 400_000,
                    },
                });
            }
            assert!(moves.len() >= 24, "{} moves", moves.len());
            let before = state(&mut t);
            let mut out: Vec<u64> = Vec::new();
            let mut whole: Vec<sc_timing::Move> = Vec::new();
            for (n, mv) in moves.iter().enumerate() {
                // Every third move with its cone cut short.
                let limit = if n % 3 == 2 { 40 } else { u32::MAX };
                match t.evaluate_db(&d.db, mv, limit, &Job::new(None)) {
                    Ok(delta) => {
                        out.push(u64::from(delta.truncated));
                        for (v, x) in delta_bits(&delta) {
                            out.extend([u64::from(v.0), x[0], x[1]]);
                        }
                        out.extend([delta.wns.to_bits(), delta.tns.to_bits()]);
                        if limit == u32::MAX && matches!(mv, sc_timing::Move::Resize { .. }) {
                            whole.push(mv.clone());
                        }
                    }
                    Err(e) => out.extend(e.code().as_str().bytes().map(u64::from)),
                }
                out.push(u64::MAX);
            }
            assert!(
                state(&mut t) == before,
                "{threads} threads: the state changed"
            );
            assert!(out.len() > 100, "{}", out.len());
            // The whole resizes equal their commits, one at a time (each evaluated again on
            // the design the earlier commits left).
            assert!(whole.len() >= 5, "{} whole resizes", whole.len());
            for mv in whole.into_iter().take(5) {
                let a = setups(&mut t);
                let delta = t
                    .evaluate_db(&d.db, &mv, u32::MAX, &Job::new(None))
                    .unwrap();
                commit_resize(&mut d, &mv);
                t.sync_db(&d.db, &Job::new(None)).unwrap();
                t.update(&Job::new(None)).unwrap();
                let b = setups(&mut t);
                assert_eq!(delta_bits(&delta), setup_changes(&t, &a, &b), "{mv:?}");
            }
            out
        })
        .unwrap()
    };
    let one = run(1);
    for threads in [8, 16] {
        assert!(
            run(threads) == one,
            "{threads} threads differ from 1 thread"
        );
    }
}

/// A uniquified hierarchy for the topology edits across module boundaries: `top` with the
/// ports `clk`, `in0..` and `out0..`, four instances `u<k>` of the modules `sub<k>` and eight
/// gates. Each child has the inputs `ck`, `i0..i2` and the outputs `o0`, `o1`, and 24 cells
/// (one in six a flop on `ck`) that read its inputs and the outputs of the cells before them.
/// In `top` the inputs of each child read the input ports and the outputs of the children
/// before it. With `child_first` the nets of the children are made before those of `top`, so a
/// flat net across a boundary has a net of a child as its root; otherwise one of `top`. All
/// cells and I/O pins are placed. With `case`, constants too: each child has a tie cell `t0`
/// whose two nets its cells may read, `top` an input port `mode` held at 0 by case analysis
/// that the children and the gates of `top` may read, and an AND gate `hc` with a case value 1
/// on its input `B` ([`CASE_SDC`]); so values pass module boundaries and the cells.
#[allow(
    clippy::too_many_lines,
    reason = "the children, then the top, in order"
)]
fn hier_design(seed: u64, child_first: bool, case: bool) -> Db {
    const CHILDREN: usize = 4;
    const CHILD_GATES: usize = 24;
    const TOP_GATES: usize = 8;
    const INS: usize = 6;
    const OUTS: usize = 4;
    let libs = libs();
    let gate_ids: Vec<_> = GATES.iter().map(|g| libs.cell(g.0).unwrap()).collect();
    let flop = libs.cell("sky130_fd_sc_hd__dfxtp_1").unwrap();
    let tie = libs.cell("sky130_fd_sc_hd__conb_1").unwrap();
    let and2 = libs.cell("sky130_fd_sc_hd__and2_1").unwrap();
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(libs).unwrap();
    let top = t.add_module("top");
    t.set_top(Some(top)).unwrap();
    let mut rng = Rng(seed);
    let at = |rng: &mut Rng| Point {
        x: i32::try_from(rng.below(200_000)).unwrap(),
        y: i32::try_from(rng.below(200_000)).unwrap(),
    };
    let top_nets = |t: &mut craft_db::Txn<'_>| -> Vec<NetId> {
        (0..INS + CHILDREN * 2 + TOP_GATES)
            .map(|i| {
                t.add_net(craft_db::ROOT_SCOPE, &format!("t{i}"), top)
                    .unwrap()
            })
            .collect()
    };
    let mut tn = if child_first {
        Vec::new()
    } else {
        top_nets(&mut t)
    };
    // The children.
    let mut subs = Vec::new();
    for k in 0..CHILDREN {
        let m = t.add_module(&format!("sub{k}"));
        let port_net = |t: &mut craft_db::Txn<'_>, name: &str, dir: PortDir| {
            let n = t
                .add_net(craft_db::ROOT_SCOPE, &format!("{name}_n"), m)
                .unwrap();
            let p = t.add_port(m, name, None, dir).unwrap();
            t.connect_port(p, Some(n)).unwrap();
            n
        };
        let ck = port_net(&mut t, "ck", PortDir::Input);
        let mut pool: Vec<NetId> = (0..3)
            .map(|i| port_net(&mut t, &format!("i{i}"), PortDir::Input))
            .collect();
        if case {
            let i = t
                .add_inst(craft_db::ROOT_SCOPE, "t0", m, MasterRef::LibCell(tie))
                .unwrap();
            for p in ["HI", "LO"] {
                let n = t
                    .add_net(craft_db::ROOT_SCOPE, &format!("{p}_n"), m)
                    .unwrap();
                let pin = t.add_pin(i, p).unwrap();
                t.connect(pin, Some(n)).unwrap();
                pool.push(n);
            }
            t.place(i, at(&mut rng), Orient::N, PlaceStatus::Placed)
                .unwrap();
        }
        for g in 0..CHILD_GATES {
            let out = t
                .add_net(craft_db::ROOT_SCOPE, &format!("n{g}"), m)
                .unwrap();
            if rng.below(6) == 0 {
                let i = t
                    .add_inst(
                        craft_db::ROOT_SCOPE,
                        &format!("f{g}"),
                        m,
                        MasterRef::LibCell(flop),
                    )
                    .unwrap();
                let d = pool[rng.below(pool.len())];
                for (p, n) in [("CLK", ck), ("D", d), ("Q", out)] {
                    let pin = t.add_pin(i, p).unwrap();
                    t.connect(pin, Some(n)).unwrap();
                }
                t.place(i, at(&mut rng), Orient::N, PlaceStatus::Placed)
                    .unwrap();
            } else {
                let c = rng.below(GATES.len());
                let i = t
                    .add_inst(
                        craft_db::ROOT_SCOPE,
                        &format!("g{g}"),
                        m,
                        MasterRef::LibCell(gate_ids[c]),
                    )
                    .unwrap();
                for p in GATES[c].1 {
                    let pin = t.add_pin(i, p).unwrap();
                    t.connect(pin, Some(pool[rng.below(pool.len())])).unwrap();
                }
                let pin = t.add_pin(i, GATES[c].2).unwrap();
                t.connect(pin, Some(out)).unwrap();
                t.place(i, at(&mut rng), Orient::N, PlaceStatus::Placed)
                    .unwrap();
            }
            pool.push(out);
        }
        for o in 0..2 {
            let p = t
                .add_port(m, &format!("o{o}"), None, PortDir::Output)
                .unwrap();
            let n = pool[3 + rng.below(pool.len() - 3)];
            t.connect_port(p, Some(n)).unwrap();
        }
        subs.push(m);
    }
    if child_first {
        tn = top_nets(&mut t);
    }
    // The top: ports, the children, then the gates.
    let mut io_at = 0;
    let mut io_port = |t: &mut craft_db::Txn<'_>, name: &str, dir: PortDir, n: NetId| {
        let p = t.add_port(top, name, None, dir).unwrap();
        t.connect_port(p, Some(n)).unwrap();
        let pin = t.add_io_pin(p).unwrap();
        t.set_io_pin_shape(
            pin,
            None,
            Rect::new(Point { x: 0, y: 0 }, Point { x: 10, y: 10 }),
        )
        .unwrap();
        io_at += 1000;
        t.place_io_pin(
            pin,
            Point { x: 0, y: io_at },
            Orient::N,
            PlaceStatus::Placed,
        )
        .unwrap();
    };
    let clk = t.add_net(craft_db::ROOT_SCOPE, "clk_n", top).unwrap();
    io_port(&mut t, "clk", PortDir::Input, clk);
    for (i, &n) in tn.iter().take(INS).enumerate() {
        io_port(&mut t, &format!("in{i}"), PortDir::Input, n);
    }
    let mut pool: Vec<NetId> = tn[..INS].to_vec();
    if case {
        let n = t.add_net(craft_db::ROOT_SCOPE, "mode_n", top).unwrap();
        io_port(&mut t, "mode", PortDir::Input, n);
        pool.push(n);
    }
    let mut next = INS;
    for (k, &m) in subs.iter().enumerate() {
        let u = t
            .add_inst(
                craft_db::ROOT_SCOPE,
                &format!("u{k}"),
                top,
                MasterRef::Module(m),
            )
            .unwrap();
        let pin = t.add_pin(u, "ck").unwrap();
        t.connect(pin, Some(clk)).unwrap();
        for i in 0..3 {
            let pin = t.add_pin(u, &format!("i{i}")).unwrap();
            t.connect(pin, Some(pool[rng.below(pool.len())])).unwrap();
        }
        for o in 0..2 {
            let pin = t.add_pin(u, &format!("o{o}")).unwrap();
            t.connect(pin, Some(tn[next])).unwrap();
            pool.push(tn[next]);
            next += 1;
        }
    }
    for g in 0..TOP_GATES {
        let c = rng.below(GATES.len());
        let i = t
            .add_inst(
                craft_db::ROOT_SCOPE,
                &format!("h{g}"),
                top,
                MasterRef::LibCell(gate_ids[c]),
            )
            .unwrap();
        for p in GATES[c].1 {
            let pin = t.add_pin(i, p).unwrap();
            t.connect(pin, Some(pool[rng.below(pool.len())])).unwrap();
        }
        let pin = t.add_pin(i, GATES[c].2).unwrap();
        t.connect(pin, Some(tn[next])).unwrap();
        pool.push(tn[next]);
        next += 1;
        t.place(i, at(&mut rng), Orient::N, PlaceStatus::Placed)
            .unwrap();
    }
    if case {
        let i = t
            .add_inst(craft_db::ROOT_SCOPE, "hc", top, MasterRef::LibCell(and2))
            .unwrap();
        for p in ["A", "B"] {
            let pin = t.add_pin(i, p).unwrap();
            t.connect(pin, Some(pool[rng.below(pool.len())])).unwrap();
        }
        let n = t.add_net(craft_db::ROOT_SCOPE, "hc_n", top).unwrap();
        let pin = t.add_pin(i, "X").unwrap();
        t.connect(pin, Some(n)).unwrap();
        t.place(i, at(&mut rng), Orient::N, PlaceStatus::Placed)
            .unwrap();
        pool.push(n);
    }
    for o in 0..OUTS {
        let n = pool[INS + rng.below(pool.len() - INS)];
        io_port(&mut t, &format!("out{o}"), PortDir::Output, n);
    }
    t.add_constraints("h.sdc", "default", common::sdc(SDC, "h.sdc"))
        .unwrap();
    if case {
        t.add_constraints("case.sdc", "default", common::sdc(CASE_SDC, "case.sdc"))
            .unwrap();
    }
    let _ = t.commit("hierarchy");
    db
}

/// The sink pins of the design that a buffer may move, with their module: the data inputs of
/// gates and flops and the data inputs of module instances, on a net.
fn hier_sinks(db: &Db) -> Vec<(craft_core::id::ModuleId, PinId)> {
    let snap = db.snapshot();
    let d = &snap.design;
    let mut out = Vec::new();
    for p in 0..d.pins.len() {
        let pin = PinId::new(p);
        let inst = *d.pins.inst.get(p);
        let name = db.name(*d.pins.port.get(p));
        if !d.pins.is_alive(pin) || !d.insts.is_alive(inst) || d.pins.net.get(p).is_none() {
            continue;
        }
        let sink = match *d.insts.master.get(inst.raw()) {
            MasterRef::Module(_) => name.starts_with('i'),
            MasterRef::LibCell(c) => {
                let m = d.libs.as_ref().unwrap().master(c);
                *name != *"CLK"
                    && m.pins.iter().any(|mp| {
                        mp.name == *name && mp.direction == craft_db::library::PinDirection::Input
                    })
            }
        };
        if sink {
            out.push((*d.insts.parent.get(inst.raw()), pin));
        }
    }
    out
}

/// One edit of the hierarchy from two random numbers: 0 to 3 a buffer in front of one or two
/// sinks of a net (in the module of the net, so a buffer on a net of `top` in front of a module
/// input splits a flat net), 4 and 5 the removal of a buffer, 6 an undo, 7 a redo, 8 a module
/// input moved onto the net of an input port, 9 a buffer in `top` in front of a module input.
/// `depth` counts the commits an undo may take back
/// and those a redo may make again. Returns whether the design changed.
#[allow(clippy::too_many_lines, reason = "one arm per kind of edit")]
fn hier_edit(
    db: &mut Db,
    buffers: &mut Vec<InstId>,
    added: &mut usize,
    depth: &mut (usize, usize),
    e: Edit,
) -> bool {
    let mut rng = Rng(e.a);
    let kind = if e.kind == 9 { 9 } else { e.kind % 9 };
    if !(6..8).contains(&kind) {
        *depth = (depth.0 + 1, 0);
    }
    match kind {
        0..=3 | 9 => {
            let mut sinks = hier_sinks(db);
            if kind == 9 {
                let snap = db.snapshot();
                let d = &snap.design;
                sinks.retain(|&(m, p)| {
                    Some(m) == d.top
                        && matches!(
                            *d.insts.master.get(d.pins.inst.get(p.raw()).raw()),
                            MasterRef::Module(_)
                        )
                });
            }
            let (m, p) = sinks[rng.below(sinks.len())];
            let snap = db.snapshot();
            let d = &snap.design;
            let n = d.pins.net.get(p.raw()).unwrap();
            let mut moved = vec![p];
            if e.b & 1 == 1
                && let Some(&(_, q)) = sinks
                    .iter()
                    .find(|&&(mq, q)| mq == m && q != p && *d.pins.net.get(q.raw()) == Some(n))
            {
                moved.push(q);
            }
            let buf = libs().cell("sky130_fd_sc_hd__buf_1").unwrap();
            *added += 1;
            let mut x = db.begin();
            let b = x
                .add_inst(
                    craft_db::ROOT_SCOPE,
                    &format!("hb{added}"),
                    m,
                    MasterRef::LibCell(buf),
                )
                .unwrap();
            let out = x
                .add_net(craft_db::ROOT_SCOPE, &format!("hb{added}_x"), m)
                .unwrap();
            let a = x.add_pin(b, "A").unwrap();
            x.connect(a, Some(n)).unwrap();
            let y = x.add_pin(b, "X").unwrap();
            x.connect(y, Some(out)).unwrap();
            for q in moved {
                x.connect(q, Some(out)).unwrap();
            }
            let xy = Point {
                x: i32::try_from(e.b % 200_000).unwrap(),
                y: i32::try_from((e.b >> 32) % 200_000).unwrap(),
            };
            x.place(b, xy, Orient::N, PlaceStatus::Placed).unwrap();
            let _ = x.commit("buffer");
            buffers.push(b);
            true
        }
        4 | 5 => {
            let snap = db.snapshot();
            let d = &snap.design;
            let live: Vec<InstId> = buffers
                .iter()
                .copied()
                .filter(|&b| b.raw() < d.insts.len() && d.insts.is_alive(b))
                .collect();
            if live.is_empty() {
                depth.0 -= 1;
                return false;
            }
            let b = live[rng.below(live.len())];
            let pins = d.pins_of(b);
            let (pa, px) = (pins[0], pins[1]);
            let nin = *d.pins.net.get(pa.raw());
            let nout = *d.pins.net.get(px.raw());
            let mut x = db.begin();
            if let Some(nout) = nout {
                for &p in d.net_pins().row(nout.index()) {
                    if p != px {
                        x.connect(p, nin).unwrap();
                    }
                }
            }
            x.delete_inst(b).unwrap();
            // The output net goes too, as in the recovery of `opt.repair_design`.
            if let Some(nout) = nout {
                x.delete_nets(&[nout]).unwrap();
            }
            let _ = x.commit("remove");
            true
        }
        6 if depth.0 > 0 => {
            db.undo().unwrap();
            *depth = (depth.0 - 1, depth.1 + 1);
            true
        }
        7 if depth.1 > 0 => {
            db.redo().unwrap();
            *depth = (depth.0 + 1, depth.1 - 1);
            true
        }
        6 | 7 => false,
        _ => {
            let snap = db.snapshot();
            let d = &snap.design;
            let top = d.top.unwrap();
            let sinks: Vec<PinId> = hier_sinks(db)
                .into_iter()
                .filter(|&(m, p)| {
                    m == top
                        && matches!(
                            *d.insts.master.get(d.pins.inst.get(p.raw()).raw()),
                            MasterRef::Module(_)
                        )
                })
                .map(|x| x.1)
                .collect();
            let p = sinks[rng.below(sinks.len())];
            let ins: Vec<NetId> = (0..d.ports.len())
                .map(craft_core::id::PortId::new)
                .filter(|&q| {
                    *d.ports.module.get(q.raw()) == top
                        && db.name(*d.ports.name.get(q.raw())).starts_with("in")
                })
                .filter_map(|q| d.ports.net_of(q))
                .collect();
            let n = ins[rng.below(ins.len())];
            if *d.pins.net.get(p.raw()) == Some(n) {
                depth.0 -= 1;
                return false;
            }
            let mut x = db.begin();
            x.connect(p, Some(n)).unwrap();
            let _ = x.commit("move a module input");
            true
        }
    }
}

/// The rows of instances that are dead in the current design.
fn dead_cells(db: &Db) -> Vec<u32> {
    let snap = db.snapshot();
    let d = &snap.design;
    (0..d.insts.len())
        .filter(|&c| !d.insts.is_alive(InstId::new(c)))
        .collect()
}

/// What a run of [`run_hier`] gives: every value through the readers, the statistics and the
/// edits that changed the design.
struct HierRun {
    bits: Vec<u64>,
    text: String,
    stats: sc_timing::incr::IncrStats,
    edits: u64,
}

/// Runs `edits` on [`hier_design`]: a sync after each (checked by `timing.check_full` when
/// `check`), the graph and every value against a fresh timer after every fifth edit, and every
/// value through the readers at the end.
fn run_hier(
    edits: &[Edit],
    seed: u64,
    (child_first, case): (bool, bool),
    wires: bool,
    check: bool,
) -> HierRun {
    let k = TimingKnobs {
        wire: if wires { "steiner" } else { "none" }.to_owned(),
        check_full: check,
        // No renumbering by the overflow, so every rebuild would be one of the edit.
        overflow_rebuild: 1.0,
        ..knobs("correlate")
    };
    let mut db = hier_design(seed, child_first, case);
    let (mut t, _) = crate::from_db(&db, &k, &WireKnobs::default(), &Job::new(None)).unwrap();
    t.update(&Job::new(None)).unwrap();
    let (mut buffers, mut added, mut changed, mut depth) = (Vec::new(), 0, 0, (0, 0));
    let mut dead = dead_cells(&db);
    let mut before = t.incr_stats();
    for (i, &e) in edits.iter().enumerate() {
        // The first two edits cross a boundary: a module input moved, a buffer in front of one.
        let e = match i {
            0 => Edit { kind: 8, ..e },
            1 => Edit { kind: 9, ..e },
            _ => e,
        };
        if hier_edit(&mut db, &mut buffers, &mut added, &mut depth, e) {
            changed += 1;
        }
        t.sync_db(&db, &Job::new(None)).unwrap();
        let now = t.incr_stats();
        if now.rebuilds_topology > before.rebuilds_topology {
            // The one edit that is not patched: an undo brings back a cell that was dead when
            // the timer was built, so it has no cell index, and a cell with a higher index is
            // there; the indices keep the order of a fresh build, so the timer builds again.
            let d = &db.snapshot().design;
            let revived = |c: u32| d.insts.is_alive(InstId::new(c));
            assert!(
                dead.iter()
                    .any(|&c| revived(c) && (c + 1..d.insts.len()).any(revived)),
                "an unneeded rebuild on the topology rule after edit {i} ({e:?}): {now:?}"
            );
        }
        if now.rebuilds > before.rebuilds {
            dead = dead_cells(&db);
        }
        before = now;
        if (i + 1) % 5 == 0 || i + 1 == edits.len() {
            let mut f = fresh(&db, &k);
            assert_eq!(t.graph_difference(&f), None, "after edit {i} ({e:?})");
            assert_query(&mut t, &mut f, e.a ^ e.b);
            assert_same_state(&mut t, &mut f, &format!("after edit {i} ({e:?})"));
        } else {
            lazy_query(&mut t, e.a ^ e.b);
        }
    }
    assert_equal_full(&mut t, &db, &k, "after the last edit");
    let (bits, text) = everything(&mut t);
    HierRun {
        bits,
        text,
        stats: t.incr_stats(),
        edits: changed,
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 2, ..ProptestConfig::default() })]

    /// Buffers in the children and in `top` (in front of module inputs, which splits flat
    /// nets across the hierarchy), their removals, undos and redos, and module inputs moved
    /// onto other nets, on a uniquified hierarchy, each sync checked by `timing.check_full`:
    /// the timer patches them into the graph and reads what a fresh timer reads, bit for bit,
    /// at 1, 8 and 16 threads, whichever side of a boundary holds the root of a flat net. With
    /// constants (tie cells, a case value on a port and one on a pin), an edit that touches a
    /// constant builds again on the rule for constants and every other one is patched, but the
    /// undo that revives a cell the build found dead.
    #[test]
    fn hierarchy_edits_equal_full(
        edits in prop::collection::vec(
            (0_u8..9, any::<u64>(), any::<u64>()).prop_map(|(kind, a, b)| Edit { kind, a, b }),
            24,
        ),
        seed in any::<u64>(),
        wires in any::<bool>(),
    ) {
        for shape in [(true, false), (false, false), (true, true), (false, true)] {
            let one = run_at(1, || run_hier(&edits, seed, shape, wires, true)).unwrap();
            let s = one.stats;
            // No edit moves a clock pin or a port: every sync that changed the design is
            // patched, but for those that touch a constant and the undo of a removal of a cell
            // that was dead at the last build (`run_hier` checks each of the latter).
            prop_assert_eq!(s.rebuilds, s.rebuilds_constants + s.rebuilds_topology, "{:?}", s);
            prop_assert!(
                s.topology + s.rebuilds_constants + s.rebuilds_topology >= one.edits,
                "{} of {}: {:?}", s.topology, one.edits, s
            );
            prop_assert!(s.topology > 0, "{:?}", s);
            if !shape.1 {
                prop_assert_eq!(s.rebuilds, 0, "{:?}", s);
                prop_assert!(s.nets_rejoined > 0, "{:?}", s);
            }
            for threads in [8, 16] {
                let other = run_at(threads, || run_hier(&edits, seed, shape, wires, false))
                    .unwrap();
                prop_assert!(other.bits == one.bits, "{threads} threads differ from 1 thread");
                prop_assert_eq!(&other.text, &one.text);
            }
        }
    }
}

/// The partial update brings the forward frontier up to a level and the required times down to
/// another: with the whole frontier it reads the arrivals a fresh timer holds, bit for bit; with
/// part of it the values past the frontier are those of the earlier state, and the pass that ends
/// the partial mode makes the timer equal to a fresh one.
#[test]
fn a_partial_update_reads_what_a_full_one_does_and_ends_equal_to_it() {
    let k = knobs("correlate");
    let es = local_edits(20_261_122, 12);
    let mut d = design(200, 20_261_122, libs());
    let (mut t, _) = crate::from_db(&d.db, &k, &WireKnobs::default(), &Job::new(None)).unwrap();
    t.update(&Job::new(None)).unwrap();
    let mut differed = 0;
    for (i, &e) in es.iter().enumerate() {
        apply(&mut d, e);
        t.sync_db(&d.db, &Job::new(None)).unwrap();
        let mut f = fresh(&d.db, &k);
        let n = u32::try_from(t.graph().vertices()).unwrap();
        // The whole frontier and all the required times: every stored arrival is the full one.
        let all: Vec<sc_timing::VertexId> = (0..n)
            .map(sc_timing::VertexId)
            .filter(|v| t.graph().is_live(v.0))
            .collect();
        t.bring_partial(&all, &[], 0, 0, &Job::new(None)).unwrap();
        assert_eq!(
            stored_arrivals(&mut t, n),
            full_arrivals(&mut f, n),
            "edit {i}"
        );
        t.end_partial(&Job::new(None)).unwrap();
        assert_equal(&mut t, &mut f, &format!("after edit {i}"));
        // A part of the frontier: the timer ends equal to a fresh one all the same.
        apply(&mut d, es[(i + 3) % es.len()]);
        t.sync_db(&d.db, &Job::new(None)).unwrap();
        let low: Vec<sc_timing::VertexId> = (0..n)
            .map(sc_timing::VertexId)
            .filter(|v| t.graph().is_live(v.0) && t.graph().vlevel[v.0 as usize] <= 2)
            .collect();
        let high: Vec<sc_timing::VertexId> = (0..n)
            .map(sc_timing::VertexId)
            .filter(|v| t.graph().is_live(v.0) && t.graph().vlevel[v.0 as usize] == 4)
            .collect();
        t.bring_partial(&low, &high, 1, 2, &Job::new(None)).unwrap();
        let mut g = fresh(&d.db, &k);
        differed += usize::from(stored_arrivals(&mut t, n) != full_arrivals(&mut g, n));
        t.end_partial(&Job::new(None)).unwrap();
        assert_equal(&mut t, &mut g, &format!("after the partial update {i}"));
    }
    assert!(differed > 0, "no partial update left a stale value");
}

fn stored_arrivals(t: &mut Timer, n: u32) -> Vec<u64> {
    let mut bits = Vec::new();
    for v in 0..n {
        let v = sc_timing::VertexId(v);
        if t.graph().is_live(v.0) {
            bits.extend(arr_bits(&t.arrival_stored(v, SC).unwrap()));
        }
    }
    bits
}

fn full_arrivals(t: &mut Timer, n: u32) -> Vec<u64> {
    let mut bits = Vec::new();
    for v in 0..n {
        let v = sc_timing::VertexId(v);
        if t.graph().is_live(v.0) {
            bits.extend(arr_bits(&t.arrival(v, SC).unwrap()));
        }
    }
    bits
}

/// The timer of the repair steps, kept by the analysis manager across the end of a step.
mod timing {
    use super::*;
    use craft_db::DesignPlacement;
    use craft_kernel::{Analyses, Env};
    use sc_timing::drc::LimitMargin;
    use sc_timing::{Rules, Timing, TimingKey};

    /// The timer knobs of the tests: the wire model of the repair steps.
    struct Cfg {
        tk: TimingKnobs,
        wk: WireKnobs,
    }

    impl Cfg {
        fn new() -> Cfg {
            Cfg {
                tk: knobs("correlate"),
                wk: WireKnobs::default(),
            }
        }

        fn step() -> Rules {
            Rules {
                fanout_fallback: None,
                margin: LimitMargin::of_percent(0.0, 0.0),
            }
        }

        fn key(&self) -> TimingKey {
            TimingKey {
                tk: self.tk.clone(),
                wk: self.wk.clone(),
                bound: 11,
                per_call: false,
                self_check: false,
                unit: None,
            }
        }
    }

    /// One step of a command that reads the timer: leases it, reads it on the committed
    /// placement, gives it back. Returns what the reads show, as bits and text, and the notes
    /// the first call served. The timer has no pending frontier and is not in the partial mode
    /// when the request returns it, before any reader brings it up to date.
    fn read_full(
        an: &mut Analyses,
        env: &mut Env,
        db: &Db,
        c: &Cfg,
    ) -> (Vec<u64>, String, Vec<String>) {
        let mut l = an.lease::<Timing>(db, env, (), c.key()).unwrap();
        let snap = db.snapshot();
        let at = DesignPlacement::of(db.id(), &snap);
        let out = {
            let (t_view, notes) = l.placed(db, &at, Cfg::step(), &env.job).unwrap();
            let t = t_view.timer();
            assert!(!t.is_partial(), "the partial mode was not ended");
            assert!(!t.forward_pending(), "the forward frontier is pending");
            // `state` brings the values up to date before it reads them, which would hide a
            // value that the request left pending: nothing is pending before it.
            assert!(!t.values_pending(), "a value is pending");
            let (bits, text) = state(t);
            let notes = notes
                .iter()
                .map(|n| format!("{} {}", n.code().as_str(), n.message))
                .collect();
            (bits, text, notes)
        };
        an.give_back(db, l);
        out
    }

    fn read(an: &mut Analyses, env: &mut Env, db: &Db, c: &Cfg) -> (Vec<u64>, String) {
        let (a, b, _) = read_full(an, env, db, c);
        (a, b)
    }

    /// The notes of a fresh timer on the committed placement: those of its build and of its values.
    fn fresh_notes(db: &Db, c: &Cfg) -> Vec<String> {
        let snap = db.snapshot();
        let at = DesignPlacement::of(db.id(), &snap);
        let mut para = sc_timing::Estimator::bounded(11);
        let (mut t, mut notes) =
            Timer::from_db(db, &at, &mut para, &c.tk, &c.wk, &Job::new(None)).unwrap();
        t.update_full(&Job::new(None)).unwrap();
        notes.extend(t.notes().unwrap().iter().cloned());
        notes
            .iter()
            .map(|n| format!("{} {}", n.code().as_str(), n.message))
            .collect()
    }

    /// A step that edits the design and ends: the value stays, as it is.
    fn edit_and_end(an: &mut Analyses, d: &mut Design, es: &[Edit]) -> usize {
        for &e in es {
            apply(d, e);
        }
        an.end_of_step(&d.db, &|n| n == "timing").kept.len()
    }

    /// (1) A timer kept across the end of a step, after a random edit sequence, holds what a
    /// fresh timer on the same snapshot holds, bit for bit, and the next sync charges the
    /// same as a fresh timer's.
    #[test]
    fn a_kept_timer_equals_a_fresh_one_after_any_edits() {
        let c = Cfg::new();
        for seed in [3_u64, 11] {
            let mut d = design(800, seed, libs());
            let (mut an, mut env) = (Analyses::new(), Env::default());
            // The first step builds the timer.
            read(&mut an, &mut env, &d.db, &c);
            assert_eq!(an.stats()[0].1.builds, 1);
            for (round, es) in edits(seed, 24).chunks(4).enumerate() {
                assert_eq!(edit_and_end(&mut an, &mut d, es), 1);
                an.begin_step(&d.db);
                let got = read_full(&mut an, &mut env, &d.db, &c);
                let want = state(&mut fresh(&d.db, &c.tk));
                assert!(got.0 == want.0, "seed {seed} round {round}: values differ");
                assert_eq!(got.1, want.1, "seed {seed} round {round}: reports differ");
                // The notes are those of a fresh timer, also after edits.
                assert_eq!(
                    got.2,
                    fresh_notes(&d.db, &c),
                    "seed {seed} round {round}: notes differ"
                );
            }
            // Every request was served by the value: one build, no rebuild.
            let s = an.stats()[0].1;
            assert_eq!((s.builds, s.rebuilds), (1, 0), "{s:?}");
            assert!(s.syncs > 0, "{s:?}");
            // A request with no edit since is served as it is.
            read(&mut an, &mut env, &d.db, &c);
            assert_eq!(an.stats()[0].1.reused, 1);
            // Syncing is the meter's work, the budget of the step has none of it.
            assert_ne!(env.job.analysis_work(), vec![]);
            assert_eq!(env.job.progress().done, 0);
        }
    }

    /// (1) over buffer inserts and removals, with the steps of the session between them: the
    /// kept timer is synced before the change log of the database restarts (`prepare`, then
    /// `Db::start_step`), and then equals a fresh timer on the new snapshot, bit for bit.
    #[test]
    fn a_kept_timer_equals_a_fresh_one_over_buffer_edits_and_restarted_logs() {
        let c = Cfg::new();
        let mut d = design(800, 13, libs());
        let (mut an, mut env) = (Analyses::new(), Env::default());
        read(&mut an, &mut env, &d.db, &c);
        let mut unused = fresh(&d.db, &c.tk);
        let plan = [
            Topology::Insert,
            Topology::Insert,
            Topology::Remove,
            Topology::Insert,
            Topology::Remove,
            Topology::Insert,
        ];
        for (i, kind) in plan.into_iter().enumerate() {
            let k = i as u64 + 1;
            assert!(
                apply_topology(&mut d, &mut unused, kind, 17 * k, 29 * k),
                "step {i}: {kind:?} changed nothing"
            );
            assert_eq!(an.end_of_step(&d.db, &|n| n == "timing").kept.len(), 1);
            an.prepare(&d.db, &mut env, &|n| n == "timing");
            d.db.start_step();
            an.begin_step(&d.db);
            let got = read_full(&mut an, &mut env, &d.db, &c);
            let want = state(&mut fresh(&d.db, &c.tk));
            assert!(got.0 == want.0, "step {i} ({kind:?}): values differ");
            assert_eq!(got.1, want.1, "step {i} ({kind:?}): reports differ");
            assert_eq!(got.2, fresh_notes(&d.db, &c), "step {i}: notes differ");
        }
        let s = an.stats()[0].1;
        assert_eq!((s.builds, s.rebuilds), (1, 0), "{s:?}");
    }

    /// The edits of the next step cost the kept timer the work of a fresh timer synced to the
    /// same point: the internal frontier is the same, not only the values.
    #[test]
    fn the_next_sync_of_a_kept_timer_charges_what_a_fresh_one_does() {
        let c = Cfg::new();
        let mut d = design(800, 5, libs());
        let (mut an, mut env) = (Analyses::new(), Env::default());
        read(&mut an, &mut env, &d.db, &c);
        let es = edits(5, 12);
        edit_and_end(&mut an, &mut d, &es[..6]);
        an.begin_step(&d.db);
        read(&mut an, &mut env, &d.db, &c);
        // A fresh timer on the same snapshot, then the same edits for both.
        let mut para = sc_timing::Estimator::default();
        let snap = d.db.snapshot();
        let at = DesignPlacement::of(d.db.id(), &snap);
        let (mut g, _) =
            Timer::from_db(&d.db, &at, &mut para, &c.tk, &c.wk, &Job::new(None)).unwrap();
        g.update_full(&Job::new(None)).unwrap();
        for &e in &es[6..] {
            apply(&mut d, e);
        }
        let total = |env: &Env| env.job.analysis_work().iter().map(|w| w.1).sum::<u64>();
        let before = total(&env);
        let snap = d.db.snapshot();
        let at = DesignPlacement::of(d.db.id(), &snap);
        // The request syncs the kept value (the edits came between two steps), on the meter.
        let mut l = an.lease::<Timing>(&d.db, &mut env, (), c.key()).unwrap();
        l.placed(&d.db, &at, Cfg::step(), &env.job).unwrap();
        an.give_back(&d.db, l);
        let metered = total(&env) - before;
        // The fresh timer syncs the same edits and brings its values up to date, as the kept value does.
        let plain = Job::new(None);
        g.sync(&d.db, &at, &mut para, &plain).unwrap();
        g.update(&plain).unwrap();
        assert!(
            metered > 0 && plain.progress().done > 0,
            "{metered} {}",
            plain.progress().done
        );
        assert_eq!(metered, plain.progress().done);
        assert_eq!(env.job.progress().done, 0);
        // And both are the fresh timer on the new snapshot.
        assert_same_state(&mut g, &mut fresh(&d.db, &c.tk), "the fresh sync");
    }

    /// (2) The same at 1, 8 and 16 threads, each equal to a fresh build.
    #[test]
    fn a_kept_timer_is_the_same_at_any_thread_count() {
        let c = Cfg::new();
        for n in [1, 8, 16] {
            run_at(n, || {
                let mut d = design(800, 7, libs());
                let (mut an, mut env) = (Analyses::new(), Env::default());
                read(&mut an, &mut env, &d.db, &c);
                for es in edits(7, 12).chunks(4) {
                    edit_and_end(&mut an, &mut d, es);
                    an.begin_step(&d.db);
                    let got = read(&mut an, &mut env, &d.db, &c);
                    let want = state(&mut fresh(&d.db, &c.tk));
                    assert!(
                        got.0 == want.0,
                        "{n} threads: values differ from a fresh build"
                    );
                    assert_eq!(got.1, want.1, "{n} threads: reports differ");
                }
            })
            .unwrap();
        }
    }

    /// The partial mode of `rebuffer` (`bring_partial`, no `end_partial` in production)
    /// does not cross a step: the request that serves the value ends it and the value is the
    /// fresh one.
    #[test]
    fn a_timer_given_back_in_the_partial_mode_is_served_whole() {
        let c = Cfg::new();
        let mut d = design(800, 9, libs());
        let (mut an, mut env) = (Analyses::new(), Env::default());
        read(&mut an, &mut env, &d.db, &c);
        let es = edits(9, 16);
        for chunk in es.chunks(4) {
            for &e in chunk {
                apply(&mut d, e);
            }
            // A command that syncs the timer and brings only a stage of it up to date.
            let mut l = an.lease::<Timing>(&d.db, &mut env, (), c.key()).unwrap();
            let snap = d.db.snapshot();
            let at = DesignPlacement::of(d.db.id(), &snap);
            {
                let (t_view, _) = l.placed(&d.db, &at, Cfg::step(), &env.job).unwrap();
                let t = t_view.timer();
                let n = u32::try_from(t.graph().vertices()).unwrap();
                let low: Vec<VertexId> = (0..n)
                    .map(VertexId)
                    .filter(|v| t.graph().is_live(v.0) && t.graph().vlevel[v.0 as usize] <= 2)
                    .collect();
                let high: Vec<VertexId> = (0..n)
                    .map(VertexId)
                    .filter(|v| t.graph().is_live(v.0) && t.graph().vlevel[v.0 as usize] == 4)
                    .collect();
                t.bring_partial(&low, &high, 1, 2, &Job::new(None)).unwrap();
                assert!(t.is_partial());
            }
            an.give_back(&d.db, l);
            assert_eq!(an.end_of_step(&d.db, &|n| n == "timing").kept.len(), 1);
            an.begin_step(&d.db);
            let got = read(&mut an, &mut env, &d.db, &c);
            let want = state(&mut fresh(&d.db, &c.tk));
            assert!(got.0 == want.0, "the values differ from a fresh build");
            assert_eq!(got.1, want.1);
        }
    }

    /// Every charge of the timer goes to the meter: a budget that the work of a sync would
    /// exceed many times is not touched, whether the sync is the manager's or the holder's.
    #[test]
    fn no_work_of_the_timer_reaches_the_budget_of_the_step() {
        let c = Cfg::new();
        let mut d = design(800, 4, libs());
        let (mut an, mut env) = (Analyses::new(), Env::default());
        read(&mut an, &mut env, &d.db, &c);
        env.job = Job::new(Some(1));
        for es in edits(4, 12).chunks(4) {
            edit_and_end(&mut an, &mut d, es);
            an.begin_step(&d.db);
            // A holder that also reads through a job of its own, as the repair commands do.
            let mut l = an.lease::<Timing>(&d.db, &mut env, (), c.key()).unwrap();
            let snap = d.db.snapshot();
            let at = DesignPlacement::of(d.db.id(), &snap);
            let (t_view, _) = l.placed(&d.db, &at, Cfg::step(), &env.job).unwrap();
            let t = t_view.timer();
            t.forward_ready(&Timing::meter(&env.job)).unwrap();
            an.give_back(&d.db, l);
        }
        assert_eq!(env.job.progress().done, 0);
        assert!(env.job.analysis_work().iter().map(|w| w.1).sum::<u64>() > 1);
    }

    /// The comparison can fail: a timer that missed an edit differs from a fresh one, so the
    /// tests above are not satisfied by a value that was never synced.
    #[test]
    fn a_timer_that_missed_an_edit_differs_from_a_fresh_one() {
        let c = Cfg::new();
        let mut d = design(800, 3, libs());
        let (mut an, mut env) = (Analyses::new(), Env::default());
        let first = read(&mut an, &mut env, &d.db, &c);
        // Edits that move the design, with no sync of the kept value in between: the value in
        // the store is never offered to the next request through the manager.
        for &e in &edits(3, 40) {
            apply(&mut d, e);
        }
        let stale = first;
        let want = state(&mut fresh(&d.db, &c.tk));
        assert!(stale.0 != want.0, "the edits changed nothing");
    }

    /// A timer last read on a trial overlay cannot cross a step: it is dropped without a note,
    /// and the next request builds one.
    #[test]
    fn a_timer_last_read_off_the_committed_placement_does_not_cross() {
        let c = Cfg::new();
        let d = design(300, 2, libs());
        let (mut an, mut env) = (Analyses::new(), Env::default());
        let snap = d.db.snapshot();
        // A view of its own, not the committed placement of the database.
        let overlay = DesignPlacement::new(&snap);
        let mut l = an.lease::<Timing>(&d.db, &mut env, (), c.key()).unwrap();
        l.placed(&d.db, &overlay, Cfg::step(), &env.job).unwrap();
        an.give_back(&d.db, l);
        an.end_of_step(&d.db, &|n| n == "timing");
        // It cannot be synced to the committed placement: the sync before the next step drops it.
        an.prepare(&d.db, &mut env, &|n| n == "timing");
        assert!(an.is_empty());
    }
}

/// The extraction tables on two layers of a grid that holds every cell of the test designs.
fn table_field() -> std::sync::Arc<sc_grid::rates::RateField> {
    use sc_grid::rates::{LayerOcc, LayerRate, RateField};
    const RULES: &[u8] =
        include_bytes!("../../../craft-rcx-rules/data/sky130hd-rcx_patterns.rules");
    let (rules, _) = craft_rcx_rules::read(RULES, "rcx_patterns.rules").unwrap();
    let g = |w, p, h| craft_rcx_rules::MetalGeom {
        width_um: w,
        pitch_um: p,
        horizontal: h,
    };
    let e = craft_rcx_rules::Expect::new(
        &rules,
        &[
            g(0.17, 0.46, false),
            g(0.14, 0.34, true),
            g(0.14, 0.46, false),
            g(0.30, 0.68, true),
            g(0.30, 0.92, false),
            g(1.6, 3.4, true),
        ],
    );
    let edges: Vec<i32> = (0..12).map(|i| (i - 1) * 1_000_000).collect();
    let grid = sc_grid::tiles::TileGrid::from_edges(&edges, &edges).unwrap();
    let layer = |metal, r| LayerRate {
        metal,
        width_um: 0.14,
        r_kohm_per_um: r,
        via_up_kohm: 0.01,
        via_down_kohm: 0.02,
        via_c: sc_grid::rates::ViaCap::default(),
    };
    let tiles = grid.len();
    let occ: Vec<LayerOcc> = (0..2)
        .map(|_| LayerOcc {
            signal: (0..tiles)
                .map(|t| 1.0 + f32::from(u8::try_from(t % 5).unwrap()))
                .collect(),
            supply: vec![0.0; tiles],
            tracks: vec![10.0; tiles],
        })
        .collect();
    std::sync::Arc::new(RateField::build(
        &grid,
        &e,
        &[layer(2, 0.001), layer(3, 0.002)],
        &occ,
        &[],
    ))
}

/// The network of pins in a chain, in the order given: a node at each pin, a resistor of 0.002
/// kOhm per um and 0.01 kOhm between neighbours, a capacitance of 0.1 fF per um and 0.05 fF on
/// each node.
fn chain_net(items: &[(Option<craft_core::id::PinId>, Point)]) -> craft_db::RcNet {
    let mut rc = craft_db::RcNet::default();
    let mut last: Option<Point> = None;
    for (i, &(pin, at)) in items.iter().enumerate() {
        rc.nodes.push(craft_db::RcNode {
            pin,
            at,
            layer: None,
        });
        let um = last.map_or(0.0, |l| {
            (f64::from(l.x - at.x).abs() + f64::from(l.y - at.y).abs()) / 1000.0
        });
        rc.gnd.push(0.1 * um + 0.05);
        if i > 0 {
            let k = u32::try_from(i).unwrap();
            rc.res.push((k - 1, k, 0.002 * um + 0.01));
        }
        last = Some(at);
    }
    rc
}

/// A router of nets for the tests: the driver first, then the sinks by place and pin, in a
/// chain, so the net does not depend on the order of its sinks.
#[derive(Debug)]
struct ChainSource;

impl sc_timing::para::RouteSource for ChainSource {
    fn network(
        &self,
        _net: Option<craft_core::id::NetId>,
        pins: &[sc_timing::wire::NetPin],
    ) -> Option<std::sync::Arc<craft_db::RcNet>> {
        let mut order: Vec<usize> = (1..pins.len()).collect();
        order.sort_by_key(|&i| (pins[i].at.map(|p| (p.x, p.y)), pins[i].id));
        order.insert(0, 0);
        let mut items = Vec::new();
        for i in order {
            let p = &pins[i];
            items.push(((!p.port).then(|| craft_core::id::PinId::new(p.id)), p.at?));
        }
        Some(std::sync::Arc::new(chain_net(&items)))
    }
}

/// The networks of the nets of `d` whose pins are all cell pins, as a table holds them.
fn stored_chain_nets(d: &Design) -> Vec<Option<std::sync::Arc<craft_db::RcNet>>> {
    let snap = d.db.snapshot();
    let des = &snap.design;
    let rows = des.net_pins();
    (0..des.nets.len())
        .map(|n| {
            let mut items = Vec::new();
            for &p in rows.row(n as usize) {
                items.push((Some(p), des.pin_point(p).ok()?));
            }
            items.sort_by_key(|&(p, at)| (at.x, at.y, p));
            (items.len() >= 2).then(|| std::sync::Arc::new(chain_net(&items)))
        })
        .collect()
}

/// Every net takes its route from [`ChainSource`] (the table holds no network of its own).
fn chain_table() -> std::sync::Arc<sc_timing::para::TableWire> {
    std::sync::Arc::new(
        sc_timing::para::TableWire::new(table_field(), [0, 1], true, Vec::new())
            .with_source(std::sync::Arc::new(ChainSource)),
    )
}

/// A timer on the committed placement of `db` with the estimate of `table`, and its estimator.
fn table_timer(
    db: &Db,
    k: &TimingKnobs,
    table: &std::sync::Arc<sc_timing::para::TableWire>,
) -> (Timer, sc_timing::Estimator) {
    let snap = db.snapshot();
    let at = craft_db::DesignPlacement::of(db.id(), &snap);
    let mut p = sc_timing::Estimator::new();
    p.set_table(Some(std::sync::Arc::clone(table)));
    let (mut t, _) =
        Timer::from_db(db, &at, &mut p, k, &WireKnobs::default(), &Job::new(None)).unwrap();
    t.update(&Job::new(None)).unwrap();
    (t, p)
}

/// With the estimate from the tables (every net routed by a source, the trees priced by the
/// tiles where it fails) an incremental update equals a build from nothing, bit for bit, after
/// every kind of edit, and `check_patched` finds nothing.
#[test]
fn with_a_table_the_incremental_update_equals_a_fresh_timer() {
    let table = chain_table();
    let k = knobs("correlate");
    let mut d = design(150, 7, libs());
    let (mut t, mut p) = table_timer(&d.db, &k, &table);
    let list = edits(7, 25);
    for (i, &e) in list.iter().enumerate() {
        apply(&mut d, e);
        let snap = d.db.snapshot();
        let at = craft_db::DesignPlacement::of(d.db.id(), &snap);
        t.sync(&d.db, &at, &mut p, &Job::new(None)).unwrap();
        t.check_patched(&snap, &at, &p, &Job::new(None)).unwrap();
        if i % 5 == 4 || i + 1 == list.len() {
            let (mut f, _) = table_timer(&d.db, &k, &table);
            assert_same_state(&mut t, &mut f, &format!("after edit {i} ({e:?})"));
        }
    }
    let c = table.counts();
    assert!(
        c.routed.load(std::sync::atomic::Ordering::Relaxed) > 0,
        "the source served no net"
    );
}

/// The values of a timer with the table do not depend on the thread count.
#[test]
fn a_timer_with_a_table_gives_the_same_values_at_one_and_eight_threads() {
    let table = chain_table();
    let k = knobs("correlate");
    let run = |threads: usize| {
        craft_kernel::pool::run_at(threads, || {
            let d = design(200, 3, libs());
            let (mut t, _) = table_timer(&d.db, &k, &table);
            everything(&mut t).0
        })
        .unwrap()
    };
    assert_eq!(run(1), run(8));
}

/// The estimate changes the values: the same design with and without it differs, so the two
/// tests above would fail if the table were not read.
#[test]
fn a_table_changes_the_values_of_the_timer() {
    let table = chain_table();
    let k = knobs("correlate");
    let d = design(100, 5, libs());
    let (mut with, _) = table_timer(&d.db, &k, &table);
    let mut without = fresh(&d.db, &k);
    assert_ne!(everything(&mut with).0, everything(&mut without).0);
}

/// With networks stored for the nets of the design and a source for the others, an incremental
/// update equals a build from nothing after every kind of edit, `check_patched` finds nothing,
/// and the values are the same at one and eight threads. The edited nets leave their network
/// (their pins moved or changed) for the source; the others keep theirs.
#[test]
fn a_table_with_stored_networks_equals_a_fresh_build_after_edits() {
    let k = knobs("correlate");
    let mut d = design(150, 9, libs());
    let table = std::sync::Arc::new(
        sc_timing::para::TableWire::new(table_field(), [0, 1], true, stored_chain_nets(&d))
            .with_source(std::sync::Arc::new(ChainSource)),
    );
    let (mut t, mut p) = table_timer(&d.db, &k, &table);
    let list = edits(9, 25);
    for (i, &e) in list.iter().enumerate() {
        apply(&mut d, e);
        let snap = d.db.snapshot();
        let at = craft_db::DesignPlacement::of(d.db.id(), &snap);
        t.sync(&d.db, &at, &mut p, &Job::new(None)).unwrap();
        t.check_patched(&snap, &at, &p, &Job::new(None)).unwrap();
        if i % 5 == 4 || i + 1 == list.len() {
            let (mut f, _) = table_timer(&d.db, &k, &table);
            assert_same_state(&mut t, &mut f, &format!("after edit {i} ({e:?})"));
        }
    }
    let c = table.counts();
    let (stored, routed) = (
        c.network.load(std::sync::atomic::Ordering::Relaxed),
        c.routed.load(std::sync::atomic::Ordering::Relaxed),
    );
    assert!(stored > 0 && routed > 0, "stored {stored}, routed {routed}");
}

#[test]
fn a_table_with_stored_networks_gives_the_same_values_at_one_and_eight_threads() {
    let k = knobs("correlate");
    let run = |threads: usize| {
        craft_kernel::pool::run_at(threads, || {
            let d = design(200, 4, libs());
            let table = std::sync::Arc::new(
                sc_timing::para::TableWire::new(table_field(), [0, 1], true, stored_chain_nets(&d))
                    .with_source(std::sync::Arc::new(ChainSource)),
            );
            let (mut t, _) = table_timer(&d.db, &k, &table);
            everything(&mut t).0
        })
        .unwrap()
    };
    assert_eq!(run(1), run(8));
}

/// Commits a buffer `n` of `cell` at `at` in front of the sink pin `pin`.
fn commit_buffer(d: &mut Design, pin: PinId, cell: LibCellId, at: Point, n: usize) {
    let mut x = d.db.begin();
    let net = (*x.design().pins.net.get(pin.raw())).unwrap();
    let top = x.design().top.unwrap();
    let buf = x
        .add_inst(
            craft_db::ROOT_SCOPE,
            &format!("tb{n}"),
            top,
            MasterRef::LibCell(cell),
        )
        .unwrap();
    let out = x
        .add_net(craft_db::ROOT_SCOPE, &format!("tn{n}"), top)
        .unwrap();
    let pa = x.add_pin(buf, "A").unwrap();
    x.connect(pa, Some(net)).unwrap();
    let px = x.add_pin(buf, "X").unwrap();
    x.connect(px, Some(out)).unwrap();
    x.connect(pin, Some(out)).unwrap();
    x.place(
        buf,
        at,
        craft_core::geom::Orient::N,
        craft_db::PlaceStatus::Placed,
    )
    .unwrap();
    let _ = x.commit("buffer");
}

/// A buffer trial gives the slack changes of its commit bit for bit, endpoint by endpoint (by
/// pin name: a buffer renumbers the graph) when the table has a source for the nets of the
/// trial: the net the buffer splits and the net it makes are routed by the source in both, with
/// the same pins. Each trial starts from a design of its own.
#[test]
fn a_buffer_trial_equals_its_commit_with_a_table_that_has_a_source() {
    let k = knobs("correlate");
    let libs = libs();
    let buf = libs.cell("sky130_fd_sc_hd__buf_2").unwrap();
    let table = chain_table();
    let named = |t: &Timer, m: &BTreeMap<VertexId, [f64; 2]>| -> BTreeMap<String, [f64; 2]> {
        m.iter().map(|(v, x)| (t.name(*v), *x)).collect()
    };
    let mut compared = 0;
    for n in 0..10_usize {
        let mut d = design(400, 21, libs.clone());
        let (mut t, mut p) = table_timer(&d.db, &k, &table);
        let pin = d.inputs[(n * 37) % d.inputs.len()];
        let snap = d.db.snapshot();
        let Some(net) = *snap.design.pins.net.get(pin.raw()) else {
            continue;
        };
        let at = Point {
            x: 50_000 + 7_000 * i32::try_from(n).unwrap(),
            y: 60_000,
        };
        let mv = sc_timing::Move::Buffer {
            net,
            cell: buf,
            sinks: vec![pin],
            at,
        };
        let place = craft_db::DesignPlacement::of(d.db.id(), &snap);
        let before = setups(&mut t);
        let before = named(&t, &before);
        let Ok(delta) = t.evaluate(&mv, SC, u32::MAX, &place, &mut p, &Job::new(None)) else {
            continue;
        };
        let predicted: BTreeMap<String, [u64; 2]> = delta
            .endpoints
            .iter()
            .map(|&(v, x)| (t.name(v), x.map(f64::to_bits)))
            .collect();
        commit_buffer(&mut d, pin, buf, at, n);
        let snap = d.db.snapshot();
        let place = craft_db::DesignPlacement::of(d.db.id(), &snap);
        t.sync(&d.db, &place, &mut p, &Job::new(None)).unwrap();
        t.update(&Job::new(None)).unwrap();
        let after = setups(&mut t);
        let after = named(&t, &after);
        let mut got: BTreeMap<String, [u64; 2]> = BTreeMap::new();
        for name in before.keys().filter(|k| after.contains_key(*k)) {
            let (a, b) = (before[name], after[name]);
            let diff: [f64; 2] = std::array::from_fn(|k| {
                if a[k].is_finite() {
                    (b[k] - a[k]) + 0.0
                } else {
                    0.0
                }
            });
            if diff.iter().any(|x| x.to_bits() != 0) {
                got.insert(name.clone(), diff.map(f64::to_bits));
            }
        }
        assert_eq!(predicted, got, "trial {n}: {mv:?}");
        compared += 1;
    }
    assert!(compared >= 8, "{compared} trials");
}

/// A source of tables that hands out one table and counts the requests.
struct FixedSource {
    table: std::sync::Arc<sc_timing::para::TableWire>,
    calls: std::sync::atomic::AtomicUsize,
}

impl sc_timing::TableSource for FixedSource {
    fn table(
        &self,
        _: &craft_db::Snapshot,
        _: &TimingKnobs,
        _: &Job,
    ) -> Result<std::sync::Arc<sc_timing::para::TableWire>, craft_api::diag::Diagnostic> {
        self.calls
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Ok(std::sync::Arc::clone(&self.table))
    }
}

/// `timing.wire = table` takes the table from the source of the job, once for a timer, and the
/// values are those of a timer given the same table through its estimator.
#[test]
fn timing_wire_table_reads_the_source_of_the_job() {
    let table = chain_table();
    let mut k = knobs("correlate");
    "table".clone_into(&mut k.wire);
    let d = design(100, 5, libs());
    let source = std::sync::Arc::new(FixedSource {
        table: std::sync::Arc::clone(&table),
        calls: std::sync::atomic::AtomicUsize::new(0),
    });
    let job = Job::new(None);
    job.set_source(Some(std::sync::Arc::new(sc_timing::TableSources(
        source.clone(),
    ))));
    let snap = d.db.snapshot();
    let (mut t, _) = Timer::new(&snap, &k, &WireKnobs::default(), &job).unwrap();
    t.update_full(&job).unwrap();
    assert_eq!(source.calls.load(std::sync::atomic::Ordering::Relaxed), 1);
    assert_eq!(t.wire_name(), "steiner");
    let mut steiner = knobs("correlate");
    "steiner".clone_into(&mut steiner.wire);
    let (mut by_hand, _) = table_timer(&d.db, &steiner, &table);
    assert_eq!(everything(&mut t).0, everything(&mut by_hand).0);
    // A child job and a meter view of the job carry the source too.
    let child = job.child(None);
    Timer::new(&snap, &k, &WireKnobs::default(), &child).unwrap();
    Timer::new(&snap, &k, &WireKnobs::default(), &job.meter("timing")).unwrap();
    assert_eq!(source.calls.load(std::sync::atomic::Ordering::Relaxed), 3);
}

/// With no source on the job, `timing.wire = table` is `TIM0460`; an estimator that has a table
/// needs none; a design with no placement is `TIM0404` as for `steiner`.
#[test]
fn timing_wire_table_without_a_source_is_an_error() {
    let mut k = knobs("correlate");
    "table".clone_into(&mut k.wire);
    let d = design(60, 2, libs());
    let snap = d.db.snapshot();
    let e = Timer::new(&snap, &k, &WireKnobs::default(), &Job::new(None))
        .err()
        .unwrap();
    assert_eq!(e.code().as_str(), "TIM0460", "{e:?}");
    let table = chain_table();
    let mut p = sc_timing::Estimator::new();
    p.set_table(Some(table));
    let at = craft_db::DesignPlacement::of(d.db.id(), &snap);
    Timer::from_db(
        &d.db,
        &at,
        &mut p,
        &k,
        &WireKnobs::default(),
        &Job::new(None),
    )
    .unwrap();
}
