//! The wire RC of the ASAP7 kit comes from the `lib.build` parameter, and the two estimate
//! knobs `wire.layers` (signal nets) and `wire.clock_layers` (clock nets) choose from it
//! (needs `SC_ASAP7`). The tech LEF of the kit has no layer RC and is read as it is.
#![allow(
    clippy::unwrap_used,
    clippy::float_cmp,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::type_complexity,
    clippy::unreadable_literal,
    reason = "test code: the unit RC is a mean of the values given"
)]

use std::sync::{Arc, OnceLock};

use sc_core::geom::{Orient, Point};
use sc_db::{Db, LibSet, LoadedLib, MasterRef, PlaceStatus, PortDir};
use sc_kernel::Job;
use sc_libbuild::{FitKnobs, LayerRc, LibInputs, SourceFile, TechRc, ViaRc, build_multi_rc};
use sc_timing::{Timer, TimingKnobs, WireKnobs};

const FILES: [&str; 2] = [
    "asap7sc7p5t_INVBUF_RVT_TT_nldm_220122.lib",
    "asap7sc7p5t_SEQ_RVT_TT_nldm_220123.lib",
];

/// The layer values of `setRC.tcl` of OpenROAD-Flow-Scripts at 64939f3 (resistance in
/// kOhm/um, capacitance in fF/um) for M1 to M9.
const RC: [(f64, f64); 9] = [
    (7.04175E-02, 1e-10),
    (2.97127E-02, 1.74942E-01),
    (3.12870E-02, 1.55554E-01),
    (1.80365E-02, 1.78475E-01),
    (1.89935E-02, 1.64264E-01),
    (1.18796E-02, 1.87426E-01),
    (1.25096E-02, 1.62979E-01),
    (8.44765E-03, 1.03962E-01),
    (8.89556E-03, 9.28446E-02),
];

fn file(name: &str) -> SourceFile {
    let path = sc_io::testdata::asap7().join(name);
    SourceFile {
        bytes: std::fs::read(&path).unwrap(),
        path: path.display().to_string(),
    }
}

fn tech_rc() -> TechRc {
    TechRc {
        layers: RC
            .iter()
            .enumerate()
            .map(|(i, &(r, c))| LayerRc {
                layer: format!("M{}", i + 1),
                resistance_kohm_per_um: r,
                capacitance_ff_per_um: c,
            })
            .collect(),
        vias: vec![ViaRc {
            layer: "V1".into(),
            resistance_kohm: 1.72E-02,
        }],
    }
}

fn libs(rc: &TechRc) -> LibSet {
    let inputs = LibInputs {
        liberty: file(FILES[0]),
        tech_lef: file("asap7_tech_1x_201209.lef"),
        cell_lefs: vec![file("asap7sc7p5t_28_R_1x_220121a.lef")],
    };
    let built =
        build_multi_rc(&inputs, &[file(FILES[1])], &FitKnobs::default(), rc, "test").unwrap();
    let lib = LoadedLib {
        path: "asap7".to_owned(),
        digest: [0; 32],
        library: Arc::new(built.library),
    };
    LibSet::from_libraries("tt", vec![lib]).unwrap()
}

fn with_rc() -> &'static LibSet {
    static S: OnceLock<LibSet> = OnceLock::new();
    S.get_or_init(|| libs(&tech_rc()))
}

fn without_rc() -> &'static LibSet {
    static S: OnceLock<LibSet> = OnceLock::new();
    S.get_or_init(|| libs(&TechRc::default()))
}

const INV: &str = "INVx1_ASAP7_75t_R";
const DFF: &str = "DFFHQNx1_ASAP7_75t_R";

const SDC: &str = "set_units -time ps -capacitance fF\n\
    create_clock -name clk -period 1000 -waveform {0 500} [get_ports clk]\n\
    create_generated_clock -name div -source [get_ports clk] -divide_by 2 [get_pins u_div/QN]\n";

/// A toggle divider behind two inverters, placed 15 um apart: `u_div/QN -> u_b1 -> u_b2 ->
/// {u_ff/CLK, u_fb -> u_div/D}`. The nets of `u_b1` and `u_b2` carry the data of the register
/// and are in the clock network; the feedback net is a signal net.
fn toggle(libs: &LibSet) -> Db {
    let dbu = f64::from(libs.libs[0].library.dbu_per_micron);
    let pt = |x: f64, y: f64| Point {
        x: (x * dbu).round() as i32,
        y: (y * dbu).round() as i32,
    };
    let insts: [(&str, &str, &[(&str, &str)], f64); 5] = [
        (
            "u_div",
            DFF,
            &[("CLK", "n_clk"), ("D", "n_db"), ("QN", "n_div")],
            0.0,
        ),
        ("u_b1", INV, &[("A", "n_div"), ("Y", "n_b1")], 15.0),
        ("u_b2", INV, &[("A", "n_b1"), ("Y", "n_b2")], 30.0),
        ("u_fb", INV, &[("A", "n_b2"), ("Y", "n_db")], 45.0),
        (
            "u_ff",
            DFF,
            &[("CLK", "n_b2"), ("D", "n_o"), ("QN", "n_o")],
            60.0,
        ),
    ];
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(libs.clone()).unwrap();
    let top = t.add_module("top");
    t.set_top(Some(top)).unwrap();
    let mut nets = std::collections::BTreeMap::new();
    let mut net = |t: &mut sc_db::Txn<'_>, n: &str| {
        *nets
            .entry(n.to_owned())
            .or_insert_with(|| t.add_net(n, top).unwrap())
    };
    let id = net(&mut t, "n_clk");
    let p = t.add_port(top, "clk", None, PortDir::Input).unwrap();
    t.connect_port(p, Some(id)).unwrap();
    let pin = t.add_io_pin(p).unwrap();
    t.set_io_pin_shape(
        pin,
        None,
        sc_core::geom::Rect::new(Point { x: 0, y: 0 }, Point { x: 10, y: 10 }),
    )
    .unwrap();
    t.place_io_pin(pin, pt(0.0, 10.0), Orient::N, PlaceStatus::Placed)
        .unwrap();
    for (name, cell, pins, x) in insts {
        let cell = libs.cell(cell).unwrap();
        let inst = t.add_inst(name, top, MasterRef::LibCell(cell)).unwrap();
        for (p, n) in pins {
            let nid = net(&mut t, n);
            let pin = t.add_pin(inst, p).unwrap();
            t.connect(pin, Some(nid)).unwrap();
        }
        t.place(inst, pt(x, 0.0), Orient::N, PlaceStatus::Placed)
            .unwrap();
    }
    t.add_constraints("t.sdc", {
        sc_io::sdc::read(SDC.as_bytes(), "t.sdc").unwrap().0
    })
    .unwrap();
    let _ = t.commit("design");
    db
}

fn knobs() -> TimingKnobs {
    TimingKnobs {
        delay_calc: "estimate".to_owned(),
        wire: "steiner".to_owned(),
        net_model: "lumped".to_owned(),
        ..TimingKnobs::default()
    }
}

fn timer(libs: &LibSet, layers: i64, clock_layers: i64) -> Result<Timer, sc_api::diag::Diagnostic> {
    let db = toggle(libs);
    let w = WireKnobs {
        layers,
        clock_layers,
    };
    let (mut t, _) = Timer::from_db(&db, &knobs(), &w, &Job::new(None))?;
    t.update(&Job::new(None)).unwrap();
    Ok(t)
}

/// The mean of the values of the lowest `n` layers of one direction. M1 is vertical and M2
/// horizontal in the kit, and the directions alternate.
fn mean(n: usize, horizontal: bool) -> (f64, f64) {
    let layers: Vec<&(f64, f64)> = RC
        .iter()
        .take(n)
        .enumerate()
        .filter(|(i, _)| (i % 2 == 1) == horizontal)
        .map(|(_, v)| v)
        .collect();
    let k = layers.len() as f64;
    (
        layers.iter().map(|v| v.0).sum::<f64>() / k,
        layers.iter().map(|v| v.1).sum::<f64>() / k,
    )
}

#[test]
fn steiner_timing_runs_on_asap7_with_the_parameter_and_gives_the_values() {
    let t = timer(with_rc(), 4, -1).unwrap();
    let p = t.net_parasitics().unwrap().unwrap();
    assert_eq!(p.unit.h, mean(4, true));
    assert_eq!(p.unit.v, mean(4, false));
    // Without a clock estimate the clock nets use the signal values.
    assert_eq!(p.clock_unit, p.unit);
    assert_ne!(p.nets.len(), 0);
}

#[test]
fn without_the_parameter_the_lef_gives_tim0403() {
    let e = timer(without_rc(), 4, -1).err().unwrap();
    assert_eq!(e.code().as_str(), "TIM0403");
    assert!(e.message.contains("`M1`"), "{}", e.message);
}

#[test]
fn a_layer_with_neither_source_stays_tim0403() {
    // `wire.layers = 0` takes every routing layer, `Pad` too, which the parameter does not name.
    let e = timer(with_rc(), 0, -1).err().unwrap();
    assert_eq!(e.code().as_str(), "TIM0403");
    assert!(e.message.contains("`Pad`"), "{}", e.message);
}

#[test]
fn clock_layers_change_the_clock_nets_only() {
    let same = timer(with_rc(), 3, -1).unwrap();
    let split = timer(with_rc(), 3, 8).unwrap();
    let a = same.net_parasitics().unwrap().unwrap();
    let b = split.net_parasitics().unwrap().unwrap();
    assert_eq!(a.unit, b.unit);
    assert_eq!(b.clock_unit.h, mean(8, true));
    assert_eq!(b.clock_unit.v, mean(8, false));
    assert_ne!(b.clock_unit, b.unit);
    assert_eq!(a.nets.len(), b.nets.len());
    let (mut clock, mut signal) = (0, 0);
    for (x, y) in a.nets.iter().zip(&b.nets) {
        assert_eq!(x.net, y.net);
        if split.clock_net().is_member(x.pins[0]) {
            clock += 1;
            assert_ne!(x.rc, y.rc, "{}", split.net_name(x.net));
        } else {
            signal += 1;
            assert_eq!(x, y, "{}", split.net_name(x.net));
        }
    }
    // The feedback net is a signal net; the nets behind the divider are clock nets.
    assert!(clock >= 2 && signal >= 1, "{clock} {signal}");
    // The estimate of a clock net moves the arrival behind it.
    let v = split.vertex("u_b2/Y").unwrap();
    let w = same.vertex("u_b2/Y").unwrap();
    let late = |t: &mut Timer, v| t.arrival(v, sc_timing::Scenario(0)).unwrap()[0].1;
    let (mut same, mut split) = (same, split);
    assert_ne!(late(&mut split, v), late(&mut same, w));
}
