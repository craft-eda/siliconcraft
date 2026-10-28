//! Full propagation is bit-identical at any thread count (needs `SC_SKY130_HD`).
#![allow(clippy::unwrap_used, reason = "test code")]

mod common;

use sc_core::geom::{Orient, Point};
use sc_db::{Db, MasterRef, PlaceStatus, PortDir, Snapshot};
use sc_kernel::{Job, run_at};
use sc_timing::{El, Scenario, Timer, TimingKnobs, VertexId, WireKnobs};

const SC: Scenario = Scenario(0);

/// A splitmix64 stream, so the netlist is the same on every run.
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

const SDC: &str = "set_units -time ps -capacitance fF\n\
                   create_clock -name clk -period 2000 -waveform {0 1000} [get_ports clk]\n\
                   set_input_delay 100 -clock clk [get_ports in*]\n\
                   set_input_transition 30 [get_ports in*]\n\
                   set_output_delay 150 -clock clk [get_ports out*]\n\
                   set_load 10 [get_ports out*]\n";

/// A random layered netlist of `cells` library cells, one in ten a flop, from `seed`. Every
/// gate reads nets made before it, so the combinational part is acyclic. All cells are placed
/// at random positions.
fn netlist(cells: usize, seed: u64) -> Snapshot {
    let libs = common::sky130().clone();
    let gate_ids: Vec<_> = GATES.iter().map(|g| libs.cell(g.0).unwrap()).collect();
    let flop = libs.cell("sky130_fd_sc_hd__dfxtp_1").unwrap();
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(libs).unwrap();
    let top = t.add_module("top");
    t.set_top(Some(top)).unwrap();
    let mut rng = Rng(seed);
    let clk_net = t.add_net("n_clk", top).unwrap();
    let clk = t.add_port(top, "clk", None, PortDir::Input).unwrap();
    t.connect_port(clk, Some(clk_net)).unwrap();
    let mut avail = Vec::new();
    for i in 0..200 {
        let n = t.add_net(&format!("n_in{i}"), top).unwrap();
        let p = t
            .add_port(top, &format!("in{i}"), None, PortDir::Input)
            .unwrap();
        t.connect_port(p, Some(n)).unwrap();
        avail.push(n);
    }
    for i in 0..cells {
        let out = t.add_net(&format!("n{i}"), top).unwrap();
        let at = Point {
            x: i32::try_from(rng.below(2_000_000)).unwrap(),
            y: i32::try_from(rng.below(2_000_000)).unwrap(),
        };
        let inst = if i % 10 == 9 {
            let inst = t
                .add_inst(&format!("f{i}"), top, MasterRef::LibCell(flop))
                .unwrap();
            let d = avail[rng.below(avail.len())];
            for (p, n) in [("CLK", clk_net), ("D", d), ("Q", out)] {
                let pin = t.add_pin(inst, p).unwrap();
                t.connect(pin, Some(n)).unwrap();
            }
            inst
        } else {
            let k = rng.below(GATES.len());
            let inst = t
                .add_inst(&format!("g{i}"), top, MasterRef::LibCell(gate_ids[k]))
                .unwrap();
            for p in GATES[k].1 {
                let n = avail[rng.below(avail.len())];
                let pin = t.add_pin(inst, p).unwrap();
                t.connect(pin, Some(n)).unwrap();
            }
            let pin = t.add_pin(inst, GATES[k].2).unwrap();
            t.connect(pin, Some(out)).unwrap();
            inst
        };
        t.place(inst, at, Orient::N, PlaceStatus::Placed).unwrap();
        avail.push(out);
    }
    for i in 0..100 {
        let n = avail[avail.len() - 1 - rng.below(avail.len() / 2)];
        let p = t
            .add_port(top, &format!("out{i}"), None, PortDir::Output)
            .unwrap();
        t.connect_port(p, Some(n)).unwrap();
    }
    t.add_constraints("t.sdc", common::sdc(SDC, "t.sdc"))
        .unwrap();
    let _ = t.commit("netlist");
    db.snapshot()
}

/// Every arrival, required time, slew and slack of the update, as bits, and the tags.
fn everything(snap: &Snapshot, knobs: &TimingKnobs) -> Vec<u64> {
    let (mut t, _) = Timer::new(snap, knobs, &WireKnobs::default(), &Job::new(None)).unwrap();
    t.update_full(&Job::new(None)).unwrap();
    let mut bits = Vec::new();
    for v in (0..t.graph().vertices()).map(|v| VertexId(u32::try_from(v).unwrap())) {
        for (id, a) in t.arrival(v, SC).unwrap() {
            bits.push(u64::from(id.0));
            bits.extend(a.iter().flatten().map(|x| x.to_bits()));
        }
        for (id, a) in t.required(v, SC).unwrap() {
            bits.push(u64::from(id.0));
            bits.extend(a.iter().flatten().map(|x| x.to_bits()));
        }
        bits.extend(t.slew(v, SC).unwrap().iter().flatten().map(|x| x.to_bits()));
        for el in El::ALL {
            match t.slack(v, SC, el).unwrap() {
                Some(s) => bits.extend(s.iter().map(|x| x.to_bits())),
                None => bits.push(u64::MAX),
            }
        }
    }
    let (w, tns) = t.wns_tns(SC, El::Late).unwrap();
    bits.push(w.unwrap().to_bits());
    bits.push(tns.to_bits());
    bits
}

/// 20 000 cells, 1, 8 and 16 threads, estimate and correlate mode.
#[test]
fn full_update_bit_identical_1_8_16() {
    let snap = netlist(20_000, 20_261_027);
    for mode in ["estimate", "correlate"] {
        let knobs = TimingKnobs {
            delay_calc: mode.to_owned(),
            ..TimingKnobs::default()
        };
        let one = run_at(1, || everything(&snap, &knobs)).unwrap();
        // The run is not empty: many vertices with several values each.
        assert!(one.len() > 400_000, "{}", one.len());
        for threads in [8, 16] {
            let again = run_at(threads, || everything(&snap, &knobs)).unwrap();
            assert!(
                again == one,
                "{mode}: {threads} threads differ from 1 thread"
            );
        }
    }
}

/// The IDs of the tags and the slots they take do not depend on the thread count, with the
/// grain cut small so that many chunks run.
#[test]
fn tag_ids_independent_of_threads() {
    let snap = netlist(3_000, 7);
    let knobs = TimingKnobs {
        grain: 3,
        ..TimingKnobs::default()
    };
    let one = run_at(1, || everything(&snap, &knobs)).unwrap();
    for threads in [8, 16] {
        let again = run_at(threads, || everything(&snap, &knobs)).unwrap();
        assert!(again == one, "{threads} threads differ from 1 thread");
    }
    // And the grain does not change a value.
    let wide = TimingKnobs {
        grain: 100_000,
        ..TimingKnobs::default()
    };
    let wide_run = run_at(8, || everything(&snap, &wide)).unwrap();
    assert!(wide_run == one, "a grain of 100000 changes a value");
}
