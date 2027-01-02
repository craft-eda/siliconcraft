//! Input arrival and output required time of a port against the reference timer (`OpenSTA`),
//! for the cases of the I/O latency model: an ideal clock, a propagated clock, each latency
//! inclusion flag, a reference pin and a virtual clock (needs `SC_SKY130_HD`).
//!
//! The design is `a -> r/D`, `clk -> cb -> r/CLK`, `r/Q -> o -> y` on sky130 cells. `CASES`
//! holds the times `OpenSTA` prints for each case (`report_checks -format full_clock_expanded
//! -digits 6`, the row `input external delay` or `output external delay`, in ns); the test
//! checks that our timer gives the same. The ignored test `opensta_prints_the_recorded_times`
//! runs the pinned `OpenSTA` on the same cases and checks the recorded times
//! (`nix develop .#ref -c cargo nextest run -p sc-timing --run-ignored only
//! opensta_prints_the_recorded_times`).
#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "test code: a, c, d, t, y are the port, case, delay, timer and output"
)]

use crate::common;

use craft_core::geom::{Orient, Point, Rect};
use craft_db::{Db, MasterRef, PlaceStatus, PortDir};
use craft_kernel::Job;
use sc_timing::{El, Rf, Scenario, Timer, TimingKnobs, WireKnobs};

const SC: Scenario = Scenario(0);

/// The agreement we require: the reference prints 6 digits of ns, so 0.01 ps is above its
/// resolution and far above the rounding of our sums.
const TOLERANCE_PS: f64 = 0.01;

/// The clock `clk` of period 10 ns with 1 ns of source latency and 2 ns of network latency.
const CLOCK: &str = "create_clock -name clk -period 10 [get_ports clk]\n\
                     set_clock_latency -source 1 [get_clocks clk]\n\
                     set_clock_latency 2 [get_clocks clk]\n";

/// The virtual clock `v` with the same latencies, and the clock `clk` of the design.
const VIRTUAL: &str = "create_clock -name v -period 10\n\
                       set_clock_latency -source 1 [get_clocks v]\n\
                       set_clock_latency 2 [get_clocks v]\n\
                       create_clock -name clk -period 10 [get_ports clk]\n";

const PROPAGATED: &str = "set_propagated_clock [get_clocks clk]\n";

/// One case: its name, the clock commands, the clock the delays name, the options of the I/O
/// delay commands, and the times of `OpenSTA` in ns: input arrival for the maximum and the
/// minimum delay, output required time for the maximum and the minimum delay.
struct Case {
    name: &'static str,
    clock: &'static str,
    prop: &'static str,
    ref_clock: &'static str,
    opts: &'static str,
    sta: [f64; 4],
}

const CASES: &[Case] = &[
    Case {
        name: "ideal",
        clock: CLOCK,
        prop: "",
        ref_clock: "clk",
        opts: "",
        sta: [4.0, 3.4, 12.5, 2.8],
    },
    Case {
        name: "ideal, source latency included",
        clock: CLOCK,
        prop: "",
        ref_clock: "clk",
        opts: "-source_latency_included",
        sta: [3.0, 2.4, 11.5, 1.8],
    },
    Case {
        name: "ideal, network latency included",
        clock: CLOCK,
        prop: "",
        ref_clock: "clk",
        opts: "-network_latency_included",
        sta: [2.0, 1.4, 10.5, 0.8],
    },
    Case {
        name: "ideal, both included",
        clock: CLOCK,
        prop: "",
        ref_clock: "clk",
        opts: "-source_latency_included -network_latency_included",
        sta: [1.0, 0.4, 9.5, -0.2],
    },
    Case {
        name: "propagated",
        clock: CLOCK,
        prop: PROPAGATED,
        ref_clock: "clk",
        opts: "",
        sta: [2.0, 1.4, 10.5, 0.8],
    },
    Case {
        name: "propagated, network latency included",
        clock: CLOCK,
        prop: PROPAGATED,
        ref_clock: "clk",
        opts: "-network_latency_included",
        sta: [2.0, 1.4, 10.5, 0.8],
    },
    Case {
        name: "propagated, source latency included",
        clock: CLOCK,
        prop: PROPAGATED,
        ref_clock: "clk",
        opts: "-source_latency_included",
        sta: [1.0, 0.4, 9.5, -0.2],
    },
    Case {
        name: "virtual clock",
        clock: VIRTUAL,
        prop: "",
        ref_clock: "v",
        opts: "",
        sta: [4.0, 3.4, 12.5, 2.8],
    },
    Case {
        name: "reference pin, ideal clock",
        clock: CLOCK,
        prop: "",
        ref_clock: "clk",
        opts: "-reference_pin [get_pins r/CLK]",
        sta: [2.0, 1.4, 12.5, 2.8],
    },
    Case {
        name: "reference pin, propagated clock",
        clock: CLOCK,
        prop: PROPAGATED,
        ref_clock: "clk",
        opts: "-reference_pin [get_pins r/CLK]",
        sta: [2.057_373, 1.457_372, 10.557_373, 0.857_373],
    },
];

/// The SDC of a case: the clock, the I/O delays with the options of the case.
fn sdc(c: &Case) -> String {
    let (k, o) = (c.ref_clock, c.opts);
    format!(
        "{}{}set_input_delay -max 1 -clock {k} {o} [get_ports a]\n\
         set_input_delay -min 0.4 -clock {k} {o} [get_ports a]\n\
         set_output_delay -max 0.5 -clock {k} {o} [get_ports y]\n\
         set_output_delay -min 0.2 -clock {k} {o} [get_ports y]\n",
        c.clock, c.prop
    )
}

const VERILOG: &str = "module top(clk, a, y);\n input clk, a;\n output y;\n wire ck1, q;\n \
    sky130_fd_sc_hd__clkbuf_1 cb(.A(clk), .X(ck1));\n \
    sky130_fd_sc_hd__dfxtp_1 r(.CLK(ck1), .D(a), .Q(q));\n \
    sky130_fd_sc_hd__buf_1 o(.A(q), .X(y));\nendmodule\n";

/// A cell of the design: instance name, library cell and its `(pin, net)` pairs.
type CellSpec = (
    &'static str,
    &'static str,
    [(&'static str, &'static str); 3],
);

/// The design in a database: three cells and three ports, all placed, with the SDC `sdc`.
fn db(sdc: &str) -> Db {
    let libs = common::sky130();
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(libs.clone()).unwrap();
    let top = t.add_module("top");
    t.set_top(Some(top)).unwrap();
    let mut nets = std::collections::BTreeMap::new();
    let mut net = |t: &mut craft_db::Txn<'_>, n: &str| {
        *nets
            .entry(n.to_owned())
            .or_insert_with(|| t.add_net(craft_db::ROOT_SCOPE, n, top).unwrap())
    };
    for (i, (name, dir, n)) in [
        ("clk", PortDir::Input, "clk"),
        ("a", PortDir::Input, "a"),
        ("y", PortDir::Output, "y"),
    ]
    .into_iter()
    .enumerate()
    {
        let id = net(&mut t, n);
        let p = t.add_port(top, name, None, dir).unwrap();
        t.connect_port(p, Some(id)).unwrap();
        let pin = t.add_io_pin(p).unwrap();
        t.set_io_pin_shape(
            pin,
            None,
            Rect::new(Point { x: 0, y: 0 }, Point { x: 10, y: 10 }),
        )
        .unwrap();
        let x = i32::try_from(i).unwrap() * 20_000;
        t.place_io_pin(pin, Point { x, y: 0 }, Orient::N, PlaceStatus::Placed)
            .unwrap();
    }
    let cells: [CellSpec; 3] = [
        ("cb", "clkbuf_1", [("A", "clk"), ("X", "ck1"), ("A", "clk")]),
        ("r", "dfxtp_1", [("CLK", "ck1"), ("D", "a"), ("Q", "q")]),
        ("o", "buf_1", [("A", "q"), ("X", "y"), ("A", "q")]),
    ];
    for (i, (name, cell, pins)) in cells.into_iter().enumerate() {
        let id = libs.cell(&format!("sky130_fd_sc_hd__{cell}")).unwrap();
        let inst = t
            .add_inst(craft_db::ROOT_SCOPE, name, top, MasterRef::LibCell(id))
            .unwrap();
        let mut seen = std::collections::BTreeSet::new();
        for (p, n) in pins {
            if !seen.insert(p) {
                continue;
            }
            let nid = net(&mut t, n);
            let pin = t.add_pin(inst, p).unwrap();
            t.connect(pin, Some(nid)).unwrap();
        }
        let x = i32::try_from(i).unwrap() * 20_000 + 5_000;
        t.place(inst, Point { x, y: 10_000 }, Orient::N, PlaceStatus::Placed)
            .unwrap();
    }
    t.add_constraints("t.sdc", "default", common::sdc(sdc, "t.sdc"))
        .unwrap();
    let _ = t.commit("design");
    db
}

fn timer(db: &Db) -> Timer {
    let k = TimingKnobs {
        delay_calc: "correlate".to_owned(),
        wire: "none".to_owned(),
        ..TimingKnobs::default()
    };
    let (mut t, _) = crate::from_db(db, &k, &WireKnobs::default(), &Job::new(None))
        .unwrap_or_else(|d| panic!("{d:?}"));
    t.update(&Job::new(None)).unwrap();
    t
}

/// Our input arrival at `a` (maximum, minimum) and output required time at `y` (maximum,
/// minimum), in ns, for the rising edge.
fn ours(c: &Case) -> [f64; 4] {
    let mut t = timer(&db(&sdc(c)));
    let a = t.vertex("a").unwrap();
    let y = t.vertex("y").unwrap();
    let arr = t.arrival(a, SC).unwrap();
    let req = t.required(y, SC).unwrap();
    assert_eq!((arr.len(), req.len()), (1, 1), "{}", c.name);
    let r = Rf::Rise.idx();
    [
        arr[0].1[El::Late.idx()][r] / 1000.0,
        arr[0].1[El::Early.idx()][r] / 1000.0,
        req[0].1[El::Late.idx()][r] / 1000.0,
        req[0].1[El::Early.idx()][r] / 1000.0,
    ]
}

#[test]
fn the_times_at_ports_equal_those_of_opensta() {
    for c in CASES {
        let got = ours(c);
        for (i, (g, s)) in got.iter().zip(c.sta).enumerate() {
            assert!(
                (g - s).abs() * 1000.0 < TOLERANCE_PS,
                "{}: value {i}: ours {g} ns, OpenSTA {s} ns",
                c.name
            );
        }
    }
}

/// The reference timer on the same cases (`nix develop .#ref`): its times are the recorded ones.
#[test]
#[ignore = "needs OpenSTA and the sky130 library of `nix develop .#ref`"]
fn opensta_prints_the_recorded_times() {
    use std::fmt::Write as _;
    let sta = std::path::Path::new(&std::env::var("SC_OPENSTA").expect("SC_OPENSTA is not set"))
        .join("bin/sta");
    let hd = std::env::var("SC_SKY130_HD").expect("SC_SKY130_HD is not set");
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("top.v"), VERILOG).unwrap();
    for c in CASES {
        let mut script = format!(
            "read_liberty {hd}/sky130_fd_sc_hd__tt_025C_1v80.lib\n\
             read_verilog {d}/top.v\nlink_design top\n{sdc}",
            d = dir.path().display(),
            sdc = sdc(c)
        );
        for (from, kind, mode) in [
            ("-from [get_ports a]", "input", "max"),
            ("-from [get_ports a]", "input", "min"),
            ("-to [get_ports y]", "output", "max"),
            ("-to [get_ports y]", "output", "min"),
        ] {
            writeln!(
                script,
                "puts \"ROW {kind}\"\nreport_checks {from} -path_delay {mode} \
                 -format full_clock_expanded -digits 6"
            )
            .unwrap();
        }
        let file = dir.path().join("run.tcl");
        std::fs::write(&file, script).unwrap();
        let out = std::process::Command::new(&sta)
            .args(["-no_init", "-no_splash", "-exit"])
            .arg(&file)
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        // The cumulative time of the row `input external delay` or `output external delay`.
        let times: Vec<f64> = text
            .lines()
            .filter(|l| l.trim_end().ends_with("external delay"))
            .map(|l| l.split_whitespace().nth(1).unwrap().parse().unwrap())
            .collect();
        assert_eq!(times, c.sta, "{}: {text}", c.name);
    }
}
