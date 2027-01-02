//! A latency annotation at a clock gate gives the slack of `set_clock_latency` on its pin, and
//! both equal the reference timer (`OpenSTA`), on sky130 cells (needs `SC_SKY130_HD`).
//!
//! The design is `a -> e/D`, `clk -> g/CLK` (a clock gate), `e/Q -> g/GATE`, `g/GCLK -> r/CLK`,
//! `e/Q -> r/D`, `r/Q -> o -> y`. `CASES` holds the slacks `OpenSTA` prints at `g/GATE`
//! (`report_checks -to`, the clock gating check, ns) for each latency; the test checks that the
//! annotation and the constraint both give them. The ignored test
//! `opensta_prints_the_recorded_slacks` runs the pinned `OpenSTA` on the same cases
//! (`./dev .#ref cargo nextest run -p sc-timing --run-ignored only
//! opensta_prints_the_recorded_slacks`).
#![allow(
    clippy::unwrap_used,
    reason = "test code: the cases are fixed and a failure is the answer"
)]

use std::sync::Arc;

use crate::common;

use craft_core::geom::{Orient, Point, Rect};
use craft_db::{Db, MasterRef, PlaceStatus, PortDir};
use craft_kernel::Job;
use sc_timing::{
    ClockSinkKey, El, Entry, LatencyAnnotations, Rf, Scenario, Timer, TimingKnobs, WireKnobs,
    Writer,
};

const SC: Scenario = Scenario(0);

/// The agreement we require: the reference prints 6 digits of ns.
const TOLERANCE_PS: f64 = 0.01;

const CLOCK: &str = "create_clock -name clk -period 10 [get_ports clk]\n\
                     set_input_delay 1 -clock clk [get_ports a]\n\
                     set_output_delay 1 -clock clk [get_ports y]\n";

const VERILOG: &str = "module top(clk, a, y);\n input clk, a;\n output y;\n \
    wire en, gclk, q, qo;\n \
    sky130_fd_sc_hd__dfxtp_1 e(.CLK(clk), .D(a), .Q(en));\n \
    sky130_fd_sc_hd__dlclkp_1 g(.CLK(clk), .GATE(en), .GCLK(gclk));\n \
    sky130_fd_sc_hd__dfxtp_1 r(.CLK(gclk), .D(en), .Q(q));\n \
    sky130_fd_sc_hd__buf_1 o(.A(q), .X(y));\nendmodule\n";

/// One case: the pin, its latency in ns, and the slack `OpenSTA` prints at `g/GATE` for the
/// maximum and the minimum delay, in ns.
struct Case {
    pin: &'static str,
    latency: f64,
    sta: [f64; 2],
}

const CASES: &[Case] = &[
    Case {
        pin: "g/CLK",
        latency: 0.0,
        sta: [9.586_806, 0.351_417],
    },
    Case {
        pin: "g/CLK",
        latency: 0.4,
        sta: [9.986_806, -0.048_583],
    },
    Case {
        pin: "g/CLK",
        latency: -0.3,
        sta: [9.286_806, 0.651_417],
    },
    Case {
        pin: "e/CLK",
        latency: 0.25,
        sta: [9.336_806, 0.601_417],
    },
];

type CellSpec = (
    &'static str,
    &'static str,
    [(&'static str, &'static str); 3],
);

fn db(sdc: &str, annotate: Option<(&str, f64)>) -> Db {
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
    let cells: [CellSpec; 4] = [
        ("e", "dfxtp_1", [("CLK", "clk"), ("D", "a"), ("Q", "en")]),
        (
            "g",
            "dlclkp_1",
            [("CLK", "clk"), ("GATE", "en"), ("GCLK", "gclk")],
        ),
        ("r", "dfxtp_1", [("CLK", "gclk"), ("D", "en"), ("Q", "q")]),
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
    if let Some((pin, ns)) = annotate {
        let (inst, name) = pin.split_once('/').unwrap();
        let entries = Rf::ALL
            .into_iter()
            .flat_map(|rf| El::ALL.into_iter().map(move |el| (rf, el)))
            .map(|(rf, el)| {
                Entry::absolute(
                    ClockSinkKey::new(inst, name),
                    "clk",
                    rf,
                    el,
                    Writer::Estimate,
                    ns * 1000.0,
                )
            })
            .collect();
        t.set_extension(Arc::new(LatencyAnnotations::from_entries(entries).unwrap()))
            .unwrap();
    }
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

/// The worst setup and hold slack of both edges at `pin`, in ps.
fn slack(t: &mut Timer, pin: &str, el: El) -> f64 {
    let v = t.vertex(pin).unwrap();
    let s = t.slack(v, SC, el).unwrap().unwrap();
    s[0].min(s[1])
}

const PINS: [&str; 4] = ["g/GATE", "r/D", "e/D", "y"];

fn all(t: &mut Timer) -> Vec<u64> {
    PINS.iter()
        .flat_map(|p| El::ALL.map(|el| slack(t, p, el).to_bits()))
        .collect()
}

#[test]
fn an_annotation_gives_the_slacks_of_set_clock_latency_on_the_pin() {
    for c in CASES {
        let mut a = timer(&db(CLOCK, Some((c.pin, c.latency))));
        let sdc = format!(
            "{CLOCK}set_clock_latency {} [get_pins {}]\n",
            c.latency, c.pin
        );
        let mut b = timer(&db(&sdc, None));
        assert_eq!(all(&mut a), all(&mut b), "{} {}", c.pin, c.latency);
    }
}

#[test]
fn the_slacks_at_the_gate_equal_those_of_opensta() {
    for c in CASES {
        let mut t = timer(&db(CLOCK, Some((c.pin, c.latency))));
        let got = [
            slack(&mut t, "g/GATE", El::Late),
            slack(&mut t, "g/GATE", El::Early),
        ];
        for (g, s) in got.iter().zip(c.sta) {
            assert!(
                (g - s * 1000.0).abs() < TOLERANCE_PS,
                "{} {}: ours {g} ps, OpenSTA {s} ns",
                c.pin,
                c.latency
            );
        }
    }
}

/// The reference timer on the same cases (`./dev .#ref`): its slacks are the recorded ones.
#[test]
#[ignore = "needs OpenSTA and the sky130 library of `./dev .#ref`"]
fn opensta_prints_the_recorded_slacks() {
    let sta = std::path::Path::new(&std::env::var("SC_OPENSTA").expect("SC_OPENSTA is not set"))
        .join("bin/sta");
    let hd = std::env::var("SC_SKY130_HD").expect("SC_SKY130_HD is not set");
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("top.v"), VERILOG).unwrap();
    let mut got: Vec<Vec<f64>> = Vec::new();
    for c in CASES {
        let script = format!(
            "read_liberty {hd}/sky130_fd_sc_hd__tt_025C_1v80.lib\n\
             read_verilog {d}/top.v\nlink_design top\n{CLOCK}\
             set_clock_latency {l} [get_pins {p}]\n\
             report_checks -to [get_pins g/GATE] -path_delay max -digits 6\n\
             report_checks -to [get_pins g/GATE] -path_delay min -digits 6\n",
            d = dir.path().display(),
            l = c.latency,
            p = c.pin
        );
        let file = dir.path().join("run.tcl");
        std::fs::write(&file, script).unwrap();
        let out = std::process::Command::new(&sta)
            .args(["-no_init", "-no_splash", "-exit"])
            .arg(&file)
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        let slacks: Vec<f64> = text
            .lines()
            .filter(|l| l.contains("slack ("))
            .map(|l| l.split_whitespace().next().unwrap().parse().unwrap())
            .collect();
        got.push(slacks);
    }
    let want: Vec<Vec<f64>> = CASES.iter().map(|c| c.sta.to_vec()).collect();
    assert_eq!(got, want);
}
