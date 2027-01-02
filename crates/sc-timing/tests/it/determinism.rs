//! Full propagation is bit-identical at any thread count (needs `SC_SKY130_HD`).
#![allow(clippy::unwrap_used, reason = "test code")]

use crate::common;

use craft_core::geom::{Orient, Point};
use craft_db::{Db, MasterRef, PlaceStatus, PortDir, Snapshot};
use craft_kernel::{Job, run_at};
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

/// The clock of the latches of the designs with latches: open from 100 to 1100, so data
/// launched at 0 by `clk` arrives after it opens and the latches borrow.
const LATCH_SDC: &str = "set_units -time ps -capacitance fF\n\
                         create_clock -name lclk -period 2000 -waveform {100 1100} [get_ports lclk]\n";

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
    netlist_with(cells, seed, SDC, false)
}

/// [`netlist`] with the constraints `sdc`, and with `latches` one cell in ten a latch on the
/// clock `lclk` of `LATCH_SDC`.
fn netlist_with(cells: usize, seed: u64, sdc: &str, latches: bool) -> Snapshot {
    let libs = common::sky130().clone();
    let gate_ids: Vec<_> = GATES.iter().map(|g| libs.cell(g.0).unwrap()).collect();
    let flop = libs.cell("sky130_fd_sc_hd__dfxtp_1").unwrap();
    let latch = libs.cell("sky130_fd_sc_hd__dlxtp_1").unwrap();
    let root = craft_db::ROOT_SCOPE;
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(libs).unwrap();
    let top = t.add_module("top");
    t.set_top(Some(top)).unwrap();
    let mut rng = Rng(seed);
    let clk_net = t.add_net(root, "n_clk", top).unwrap();
    let clk = t.add_port(top, "clk", None, PortDir::Input).unwrap();
    t.connect_port(clk, Some(clk_net)).unwrap();
    let lclk_net = if latches {
        let n = t.add_net(root, "n_lclk", top).unwrap();
        let p = t.add_port(top, "lclk", None, PortDir::Input).unwrap();
        t.connect_port(p, Some(n)).unwrap();
        n
    } else {
        clk_net
    };
    let mut avail = Vec::new();
    for i in 0..200 {
        let n = t.add_net(root, &format!("n_in{i}"), top).unwrap();
        let p = t
            .add_port(top, &format!("in{i}"), None, PortDir::Input)
            .unwrap();
        t.connect_port(p, Some(n)).unwrap();
        avail.push(n);
    }
    for i in 0..cells {
        let out = t.add_net(root, &format!("n{i}"), top).unwrap();
        let at = Point {
            x: i32::try_from(rng.below(2_000_000)).unwrap(),
            y: i32::try_from(rng.below(2_000_000)).unwrap(),
        };
        let inst = if latches && i % 10 == 4 {
            let inst = t
                .add_inst(root, &format!("l{i}"), top, MasterRef::LibCell(latch))
                .unwrap();
            let d = avail[rng.below(avail.len())];
            for (p, n) in [("GATE", lclk_net), ("D", d), ("Q", out)] {
                let pin = t.add_pin(inst, p).unwrap();
                t.connect(pin, Some(n)).unwrap();
            }
            inst
        } else if i % 10 == 9 {
            let inst = t
                .add_inst(root, &format!("f{i}"), top, MasterRef::LibCell(flop))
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
                .add_inst(root, &format!("g{i}"), top, MasterRef::LibCell(gate_ids[k]))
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
    t.add_constraints("t.sdc", "default", common::sdc(sdc, "t.sdc"))
        .unwrap();
    if latches {
        t.add_constraints("l.sdc", "default", common::sdc(LATCH_SDC, "l.sdc"))
            .unwrap();
    }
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
    bits.push(u64::from(t.latch_rounds(sc_timing::Scenario(0)).unwrap()));
    bits
}

/// A timer made with a library packed beforehand has every value and the notes of a timer that
/// packs for itself, in each delay mode the sharing applies to.
#[test]
fn a_timer_on_a_shared_packed_library_equals_one_that_packs() {
    let snap = netlist(2_000, 5);
    let libs = snap.design.libs.clone().unwrap();
    let job = Job::new(None);
    let pack = std::sync::Arc::new(sc_timing::SharedPack::new(&libs, &job).unwrap());
    for mode in ["correlate", "gain"] {
        let knobs = TimingKnobs {
            delay_calc: mode.to_owned(),
            wire: "none".to_owned(),
            ..TimingKnobs::default()
        };
        let (mut own, own_notes) = Timer::new(&snap, &knobs, &WireKnobs::default(), &job).unwrap();
        let (mut shared, shared_notes) =
            Timer::new_packed(&snap, &knobs, &WireKnobs::default(), &pack, &job).unwrap();
        assert_eq!(own_notes, shared_notes, "{mode}");
        own.update_full(&job).unwrap();
        shared.update_full(&job).unwrap();
        let bits = |t: &mut Timer| -> Vec<u64> {
            let mut v = Vec::new();
            for x in 0..t.graph().vertices() {
                let x = VertexId(u32::try_from(x).unwrap());
                v.extend(t.slew(x, SC).unwrap().iter().flatten().map(|f| f.to_bits()));
                for (_, a) in t.arrival(x, SC).unwrap() {
                    v.extend(a.iter().flatten().map(|f| f.to_bits()));
                }
            }
            let (w, tns) = t.wns_tns(SC, El::Late).unwrap();
            v.push(w.unwrap().to_bits());
            v.push(tns.to_bits());
            v
        };
        let (a, b) = (bits(&mut own), bits(&mut shared));
        assert!(a.len() > 1000, "{mode}: {} values", a.len());
        assert_eq!(a, b, "{mode}");
    }
}

/// One cell in ten a latch on 8000 cells: the time borrowing iteration, its rounds and every
/// value do not depend on the thread count or the grain.
#[test]
fn latch_borrowing_bit_identical_1_8_16() {
    let snap = netlist_with(8_000, 23, SDC, true);
    {
        let (mode, grain) = ("correlate", 3);
        let knobs = TimingKnobs {
            delay_calc: mode.to_owned(),
            grain,
            ..TimingKnobs {
                wire: "none".to_owned(),
                ..TimingKnobs::default()
            }
        };
        // The latches borrow: the iteration takes more than one round.
        let (mut t, _) = Timer::new(&snap, &knobs, &WireKnobs::default(), &Job::new(None)).unwrap();
        let rounds = t.latch_rounds(sc_timing::Scenario(0)).unwrap();
        assert!(rounds > 1, "{mode}: {rounds} rounds");
        let one = run_at(1, || everything(&snap, &knobs)).unwrap();
        for threads in [8, 16] {
            let again = run_at(threads, || everything(&snap, &knobs)).unwrap();
            assert!(
                again == one,
                "{mode}: {threads} threads differ from 1 thread"
            );
        }
    }
}

/// The tables of a timer build are the same at 1, 8 and 16 threads, on a design large enough for
/// many tasks in every phase, with and without latches. The values of a full update on them are
/// `full_update_bit_identical_1_8_16`.
#[test]
fn timer_build_bit_identical_1_8_16() {
    for snap in [netlist(30_000, 1074), netlist_with(30_000, 1075, SDC, true)] {
        let build = || {
            Timer::new(
                &snap,
                &TimingKnobs {
                    wire: "none".to_owned(),
                    ..TimingKnobs::default()
                },
                &WireKnobs::default(),
                &Job::new(None),
            )
            .unwrap()
        };
        let (one, notes) = run_at(1, build).unwrap();
        assert!(one.graph().levels() > 10);
        assert_ne!(one.endpoints().len(), 0);
        for threads in [8, 16] {
            let (t, n) = run_at(threads, build).unwrap();
            assert!(t.graph() == one.graph(), "graph at {threads} threads");
            assert!(t.resolved() == one.resolved(), "resolved at {threads}");
            assert!(t.clock_net() == one.clock_net(), "clocks at {threads}");
            assert!(t.endpoints() == one.endpoints(), "endpoints at {threads}");
            assert_eq!(n, notes);
            assert_eq!(t.build_notes(), one.build_notes());
        }
    }
}

/// 20 000 cells, 1, 8 and 16 threads, correlate mode.
#[test]
fn full_update_bit_identical_1_8_16() {
    let snap = netlist(20_000, 20_261_027);
    {
        let mode = "correlate";
        let knobs = TimingKnobs {
            delay_calc: mode.to_owned(),
            ..TimingKnobs {
                wire: "none".to_owned(),
                ..TimingKnobs::default()
            }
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
        ..TimingKnobs {
            wire: "none".to_owned(),
            ..TimingKnobs::default()
        }
    };
    let one = run_at(1, || everything(&snap, &knobs)).unwrap();
    for threads in [8, 16] {
        let again = run_at(threads, || everything(&snap, &knobs)).unwrap();
        assert!(again == one, "{threads} threads differ from 1 thread");
    }
    // And the grain does not change a value.
    let wide = TimingKnobs {
        grain: 100_000,
        ..TimingKnobs {
            wire: "none".to_owned(),
            ..TimingKnobs::default()
        }
    };
    let wide_run = run_at(8, || everything(&snap, &wide)).unwrap();
    assert!(wide_run == one, "a grain of 100000 changes a value");
}

/// A clock so fast that many endpoints fail: the paths, the summary and the text of the report
/// do not depend on the thread count, with a small and with a large grain.
#[test]
fn paths_and_summary_bit_identical_1_8_16() {
    let sdc = SDC.replace(
        "-period 2000 -waveform {0 1000}",
        "-period 400 -waveform {0 200}",
    );
    let snap = netlist_with(8_000, 11, &sdc, false);
    let run = |threads: usize, grain: i64| {
        run_at(threads, || {
            let knobs = TimingKnobs {
                grain,
                paths_per_endpoint: 2,
                ..TimingKnobs {
                    wire: "none".to_owned(),
                    ..TimingKnobs::default()
                }
            };
            let (mut t, _) =
                Timer::new(&snap, &knobs, &WireKnobs::default(), &Job::new(None)).unwrap();
            let mut bits = Vec::new();
            for r in t.summary(SC).unwrap() {
                bits.extend([r.wns.to_bits(), r.tns.to_bits(), u64::from(r.violators)]);
            }
            let mut text = String::new();
            for el in El::ALL {
                let f = sc_timing::PathFilter {
                    clock: None,
                    endpoint: None,
                    through: None,
                    tag: None,
                    el,
                };
                let paths = t.critical_paths(sc_timing::Scenario(0), 200, &f).unwrap();
                assert_eq!(paths.len(), 200);
                for p in &paths {
                    bits.push(u64::from(p.tag.0));
                    bits.extend(
                        p.points
                            .iter()
                            .flat_map(|x| [x.at.to_bits(), x.incr.to_bits()]),
                    );
                }
                text += &sc_timing::report::text::paths_text(
                    &paths,
                    &sc_timing::report::ReportOpts {
                        digits: 6,
                        fanout: true,
                        cap: true,
                        nets: true,
                    },
                );
            }
            (bits, text)
        })
        .unwrap()
    };
    let one = run(1, 1024);
    // Setup fails somewhere, so the total negative slack is not an empty sum.
    assert!(f64::from_bits(one.0[1]) < 0.0);
    assert!(one.0.len() > 10_000);
    for threads in [8, 16] {
        assert!(run(threads, 1024) == one, "{threads} threads differ");
    }
    assert!(run(8, 3) == one, "a grain of 3 differs");
}

/// FNV-1a over the bits of the setup and hold slack of every endpoint, by edge.
fn endpoint_slack_hash(t: &mut Timer) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut eat = |x: u64| {
        for b in x.to_le_bytes() {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
    };
    let eps: Vec<VertexId> = t.endpoints().iter().map(|e| e.vertex).collect();
    for v in eps {
        for el in El::ALL {
            match t.slack(v, SC, el).unwrap() {
                Some(s) => {
                    eat(s[0].to_bits());
                    eat(s[1].to_bits());
                }
                None => eat(u64::MAX),
            }
        }
    }
    h
}

/// Paths that start at an input port and paths that start inside the design have tags of their
/// own, so an endpoint reached by both has two slots. Its slack is the minimum over the slots,
/// which is the slack the merged slot gave: every endpoint slack of the design is what it was.
/// The hash was recorded with the origin left out of the tag (all tags `Internal`); the
/// `correlate` value is that of the default net model.
#[test]
fn the_origin_of_a_tag_leaves_every_endpoint_slack_as_it_was() {
    let snap = netlist(20_000, 20_261_027);
    {
        let mode = "correlate";
        let knobs = TimingKnobs {
            delay_calc: mode.to_owned(),
            ..TimingKnobs {
                wire: "none".to_owned(),
                ..TimingKnobs::default()
            }
        };
        let (mut t, _) = Timer::new(&snap, &knobs, &WireKnobs::default(), &Job::new(None)).unwrap();
        let want = 17_681_354_113_277_899_773;
        assert_eq!(endpoint_slack_hash(&mut t), want, "{mode}");
    }
}

/// Ten paths of a design of 20 000 cells need ten walks, not one for each of its candidates.
#[test]
fn a_query_for_ten_paths_walks_ten_times() {
    let snap = netlist(20_000, 20_261_027);
    let (mut t, _) = Timer::new(
        &snap,
        &TimingKnobs {
            wire: "none".to_owned(),
            ..TimingKnobs::default()
        },
        &WireKnobs::default(),
        &Job::new(None),
    )
    .unwrap();
    let f = sc_timing::PathFilter {
        clock: None,
        endpoint: None,
        through: None,
        tag: None,
        el: El::Late,
    };
    let before = t.walks();
    assert_eq!(
        t.critical_paths(sc_timing::Scenario(0), 10, &f)
            .unwrap()
            .len(),
        10
    );
    assert_eq!(t.walks() - before, 10);
    // There were thousands of candidates.
    assert!(t.endpoints().len() > 1_000);
}

/// Exceptions of every kind on the random netlist: false paths with `-from` and two
/// `-through`s, multicycles on setup and hold, one from cells, and a maximum delay to output
/// ports.
const EXC_SDC: &str = "set_false_path -from [get_ports in1*] -through [get_pins g1*/Y]\n\
                       set_false_path -through [get_pins g2*/X] -through [get_pins g3*/Y]\n\
                       set_multicycle_path 2 -setup -to [get_pins f1*9/D]\n\
                       set_multicycle_path 1 -hold -to [get_pins f1*9/D]\n\
                       set_multicycle_path 3 -setup -from [get_cells f2*9]\n\
                       set_max_delay 1500 -from [get_clocks clk] -to [get_ports out1*]\n";

/// The number of tags of a timer of `snap`.
fn tag_count(snap: &Snapshot) -> usize {
    let (mut t, _) = Timer::new(
        snap,
        &TimingKnobs {
            wire: "none".to_owned(),
            ..TimingKnobs::default()
        },
        &WireKnobs::default(),
        &Job::new(None),
    )
    .unwrap();
    t.tags(sc_timing::Scenario(0)).unwrap().len()
}

/// The tags of the exception states, their IDs, every value and the paths do not depend on
/// the thread count or the grain.
#[test]
fn exception_tags_deterministic_1_8_16() {
    let sdc = format!("{SDC}{EXC_SDC}");
    let snap = netlist_with(8_000, 29, &sdc, false);
    let plain = netlist_with(8_000, 29, SDC, false);
    let run = |snap: &Snapshot, threads: usize, grain: i64| {
        run_at(threads, || {
            let knobs = TimingKnobs {
                grain,
                ..TimingKnobs {
                    wire: "none".to_owned(),
                    ..TimingKnobs::default()
                }
            };
            let mut bits = everything(snap, &knobs);
            let (mut t, _) =
                Timer::new(snap, &knobs, &WireKnobs::default(), &Job::new(None)).unwrap();
            for el in El::ALL {
                let f = sc_timing::PathFilter {
                    clock: None,
                    endpoint: None,
                    through: None,
                    tag: None,
                    el,
                };
                for p in t.critical_paths(sc_timing::Scenario(0), 300, &f).unwrap() {
                    bits.push(u64::from(p.tag.0));
                    bits.push(p.slack.to_bits());
                    bits.extend(p.points.iter().map(|x| x.at.to_bits()));
                }
            }
            bits
        })
        .unwrap()
    };
    // The exceptions split tags and change slacks.
    let (with, without) = (tag_count(&snap), tag_count(&plain));
    assert!(
        with > without,
        "{with} tags with exceptions, {without} without"
    );
    let one = run(&snap, 1, 1024);
    let changed = run(&plain, 1, 1024) != one;
    assert!(changed, "the exceptions change nothing");
    for threads in [8, 16] {
        assert!(run(&snap, threads, 1024) == one, "{threads} threads differ");
    }
    assert!(run(&snap, 8, 3) == one, "a grain of 3 differs");
}

/// One driver and `sinks` sinks on one net, all placed at random, each sink with an output port.
fn big_fanout(sinks: usize) -> Snapshot {
    use craft_core::geom::Rect;
    let libs = common::sky130().clone();
    let inv = libs.cell("sky130_fd_sc_hd__inv_1").unwrap();
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(libs).unwrap();
    let top = t.add_module("top");
    t.set_top(Some(top)).unwrap();
    let mut rng = Rng(2000);
    let mut ports = Vec::new();
    let n_in = t.add_net(craft_db::ROOT_SCOPE, "n_in", top).unwrap();
    let p = t.add_port(top, "in0", None, PortDir::Input).unwrap();
    t.connect_port(p, Some(n_in)).unwrap();
    ports.push(p);
    let big = t.add_net(craft_db::ROOT_SCOPE, "big", top).unwrap();
    let spot = |rng: &mut Rng| Point {
        x: i32::try_from(rng.below(2_000_000)).unwrap(),
        y: i32::try_from(rng.below(2_000_000)).unwrap(),
    };
    let drv = t
        .add_inst(craft_db::ROOT_SCOPE, "drv", top, MasterRef::LibCell(inv))
        .unwrap();
    for (p, n) in [("A", n_in), ("Y", big)] {
        let pin = t.add_pin(drv, p).unwrap();
        t.connect(pin, Some(n)).unwrap();
    }
    t.place(drv, spot(&mut rng), Orient::N, PlaceStatus::Placed)
        .unwrap();
    for i in 0..sinks {
        let out = t
            .add_net(craft_db::ROOT_SCOPE, &format!("n_out{i}"), top)
            .unwrap();
        let s = t
            .add_inst(
                craft_db::ROOT_SCOPE,
                &format!("s{i}"),
                top,
                MasterRef::LibCell(inv),
            )
            .unwrap();
        for (p, n) in [("A", big), ("Y", out)] {
            let pin = t.add_pin(s, p).unwrap();
            t.connect(pin, Some(n)).unwrap();
        }
        t.place(s, spot(&mut rng), Orient::N, PlaceStatus::Placed)
            .unwrap();
        let p = t
            .add_port(top, &format!("out{i}"), None, PortDir::Output)
            .unwrap();
        t.connect_port(p, Some(out)).unwrap();
        ports.push(p);
    }
    for p in ports {
        let pin = t.add_io_pin(p).unwrap();
        t.set_io_pin_shape(
            pin,
            None,
            Rect::new(Point { x: 0, y: 0 }, Point { x: 10, y: 10 }),
        )
        .unwrap();
        t.place_io_pin(pin, spot(&mut rng), Orient::N, PlaceStatus::Placed)
            .unwrap();
    }
    let sdc = "set_units -time ps -capacitance fF\n\
               create_clock -name vclk -period 5000\n\
               set_input_delay 100 -clock vclk [get_ports in0]\n\
               set_input_transition 30 [get_ports in0]\n\
               set_output_delay 150 -clock vclk [get_ports out*]\n\
               set_load 10 [get_ports out*]\n";
    t.add_constraints("t.sdc", "default", common::sdc(sdc, "t.sdc"))
        .unwrap();
    let _ = t.commit("netlist");
    db.snapshot()
}

/// A net of 2000 sinks through the Steiner wire model, in correlate mode (the driver waveform)
/// and in gain mode (the effective capacitance of the pi): every sink has finite arrivals and a finite
/// slack, the wire adds a delay to every sink, the two models give other values, and all values
/// are the same bits at 1, 8 and 16 threads.
#[test]
fn a_net_of_2000_sinks_is_timed_with_finite_values_at_1_8_16() {
    let snap = big_fanout(2000);
    let mut by_model = Vec::new();
    for net_model in ["correlate", "gain"] {
        let knobs = TimingKnobs {
            delay_calc: net_model.to_owned(),
            wire: "steiner".to_owned(),
            ..TimingKnobs {
                wire: "none".to_owned(),
                ..TimingKnobs::default()
            }
        };
        let (mut t, _) = Timer::new(&snap, &knobs, &WireKnobs::default(), &Job::new(None)).unwrap();
        t.update_full(&Job::new(None)).unwrap();
        let drv = t.vertex("drv/Y").unwrap();
        let drv_late = t.arrival(drv, SC).unwrap()[0].1[El::Late.idx()];
        let mut wire_delays = Vec::new();
        for i in 0..2000 {
            let v = t.vertex(&format!("s{i}/A")).unwrap();
            for (_, a) in t.arrival(v, SC).unwrap() {
                for el in El::ALL {
                    assert!(
                        a[el.idx()].iter().all(|x| x.is_finite()),
                        "{net_model}: s{i}/A {el:?} {a:?}"
                    );
                }
            }
            let a = t.arrival(v, SC).unwrap()[0].1[El::Late.idx()];
            // The wire of the tree is not free.
            assert!(
                a[0] > drv_late[0] && a[1] > drv_late[1],
                "{net_model}: s{i}/A {a:?} against {drv_late:?}"
            );
            wire_delays.push((a[0] - drv_late[0]).to_bits());
            let out = t.vertex(&format!("out{i}")).unwrap();
            let s = t.slack(out, SC, El::Late).unwrap().unwrap();
            assert!(s.iter().all(|x| x.is_finite()), "{net_model}: out{i} {s:?}");
        }
        // Sinks at 2000 places do not all see one delay.
        wire_delays.sort_unstable();
        wire_delays.dedup();
        assert!(
            wire_delays.len() > 1000,
            "{net_model}: {}",
            wire_delays.len()
        );
        let one = run_at(1, || everything(&snap, &knobs)).unwrap();
        for threads in [8, 16] {
            let again = run_at(threads, || everything(&snap, &knobs)).unwrap();
            assert!(
                again == one,
                "{net_model}: {threads} threads differ from 1 thread"
            );
        }
        by_model.push(one);
    }
    assert!(
        by_model[0] != by_model[1],
        "correlate and gain give one answer"
    );
}
