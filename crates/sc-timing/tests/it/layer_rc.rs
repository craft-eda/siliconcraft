//! The wire RC of the ASAP7 kit comes from the `lib.build` parameter, and the two estimate
//! knobs `wire.signal_layer_range` (signal nets) and `wire.clock_layer_range` (clock nets) choose
//! from it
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

use crate::Committed;
use std::sync::{Arc, OnceLock};

use craft_core::geom::{Orient, Point};
use craft_db::{Db, LibSet, LoadedLib, MasterRef, PlaceStatus, PortDir};
use craft_kernel::Job;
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

/// The resistance in kOhm of one cut of V1 to V9, `set_layer_rc -via` of the same file.
const VIA: [f64; 9] = [
    1.72E-02, 1.72E-02, 1.72E-02, 1.18E-02, 1.18E-02, 8.20E-03, 8.20E-03, 6.30E-03, 6.30E-03,
];

fn file(name: &str) -> SourceFile {
    let path = craft_testdata::asap7().join(name);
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
        vias: VIA
            .iter()
            .enumerate()
            .map(|(i, &r)| ViaRc {
                layer: format!("V{}", i + 1),
                resistance_kohm: r,
            })
            .collect(),
        rcx: None,
        model: None,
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

pub(crate) fn with_rc() -> &'static LibSet {
    static S: OnceLock<LibSet> = OnceLock::new();
    S.get_or_init(|| libs(&tech_rc()))
}

fn without_rc() -> &'static LibSet {
    static S: OnceLock<LibSet> = OnceLock::new();
    S.get_or_init(|| libs(&TechRc::default()))
}

const INV: &str = "INVx1_ASAP7_75t_R";
const DFF: &str = "DFFHQNx1_ASAP7_75t_R";

const SDC_PLAIN: &str = "set_units -time ps -capacitance fF\n\
    create_clock -name clk -period 1000 -waveform {0 500} [get_ports clk]\n";
const SDC_GENERATED: &str =
    "create_generated_clock -name div -source [get_ports clk] -divide_by 2 [get_pins u_div/QN]\n";

/// The design of [`toggle`], with the net `n_div` and the pin `u_b1/A` for a buffer move.
struct Toggle {
    db: Db,
    n_div: craft_core::id::NetId,
    sink: craft_core::id::PinId,
}

/// A toggle divider behind two inverters, placed 15 um apart: `u_div/QN -> u_b1 -> u_b2 ->
/// {u_ff/CLK, u_fb -> u_div/D}`. The nets from `u_div/QN` to the pins `u_ff/CLK` and
/// `u_div/D` are in the network of the generated clock; `n_o` is a signal net.
fn toggle(libs: &LibSet, generated: bool) -> Toggle {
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
    let mut sink = None;
    let mut nets = std::collections::BTreeMap::new();
    let mut net = |t: &mut craft_db::Txn<'_>, n: &str| {
        *nets
            .entry(n.to_owned())
            .or_insert_with(|| t.add_net(craft_db::ROOT_SCOPE, n, top).unwrap())
    };
    let id = net(&mut t, "n_clk");
    let p = t.add_port(top, "clk", None, PortDir::Input).unwrap();
    t.connect_port(p, Some(id)).unwrap();
    let pin = t.add_io_pin(p).unwrap();
    t.set_io_pin_shape(
        pin,
        None,
        craft_core::geom::Rect::new(Point { x: 0, y: 0 }, Point { x: 10, y: 10 }),
    )
    .unwrap();
    t.place_io_pin(pin, pt(0.0, 10.0), Orient::N, PlaceStatus::Placed)
        .unwrap();
    for (name, cell, pins, x) in insts {
        let cell = libs.cell(cell).unwrap();
        let inst = t
            .add_inst(craft_db::ROOT_SCOPE, name, top, MasterRef::LibCell(cell))
            .unwrap();
        for (p, n) in pins {
            let nid = net(&mut t, n);
            let pin = t.add_pin(inst, p).unwrap();
            t.connect(pin, Some(nid)).unwrap();
            if name == "u_b1" && *p == "A" {
                sink = Some(pin);
            }
        }
        t.place(inst, pt(x, 0.0), Orient::N, PlaceStatus::Placed)
            .unwrap();
    }
    let sdc = if generated {
        format!("{SDC_PLAIN}{SDC_GENERATED}")
    } else {
        SDC_PLAIN.to_owned()
    };
    t.add_constraints(
        "t.sdc",
        "default",
        sc_io::sdc::read(sdc.as_bytes(), "t.sdc").unwrap().0,
    )
    .unwrap();
    let _ = t.commit("design");
    let n_div = nets["n_div"];
    Toggle {
        db,
        n_div,
        sink: sink.unwrap(),
    }
}

fn knobs() -> TimingKnobs {
    TimingKnobs {
        delay_calc: "correlate".to_owned(),
        wire: "steiner".to_owned(),
        ..TimingKnobs::default()
    }
}

fn timer_with(
    libs: &LibSet,
    generated: bool,
    w: &WireKnobs,
) -> Result<(Timer, craft_db::Snapshot), craft_api::diag::Diagnostic> {
    let k = TimingKnobs {
        // The nets of an ideal clock have no wire model.
        clocks: if generated { "propagated" } else { "ideal" }.to_owned(),
        ..knobs()
    };
    timer_knobs(libs, generated, &k, w)
}

/// [`timer_with`] with the timing knobs `k`.
pub(crate) fn timer_knobs(
    libs: &LibSet,
    generated: bool,
    k: &TimingKnobs,
    w: &WireKnobs,
) -> Result<(Timer, craft_db::Snapshot), craft_api::diag::Diagnostic> {
    let d = toggle(libs, generated);
    let (mut t, _) = crate::from_db(&d.db, k, w, &Job::new(None))?;
    t.update(&Job::new(None)).unwrap();
    Ok((t, d.db.snapshot()))
}

/// The notes of the build of the timer of [`timer_knobs`].
pub(crate) fn build_notes(
    libs: &LibSet,
    k: &TimingKnobs,
    w: &WireKnobs,
) -> Vec<craft_api::diag::Diagnostic> {
    let d = toggle(libs, false);
    crate::from_db(&d.db, k, w, &Job::new(None)).unwrap().1
}

/// The messages of the notes `TIM0463` of the build of a timer on [`toggle`] with the clock mode
/// `clocks`.
pub(crate) fn clock_notes(
    libs: &LibSet,
    generated: bool,
    clocks: &str,
    w: &WireKnobs,
) -> Vec<String> {
    let k = TimingKnobs {
        clocks: clocks.to_owned(),
        ..knobs()
    };
    let d = toggle(libs, generated);
    let (_, notes) = crate::from_db(&d.db, &k, w, &Job::new(None)).unwrap();
    notes
        .into_iter()
        .filter(|n| n.code().as_str() == "TIM0463")
        .map(|n| n.message)
        .collect()
}

/// The names of a layer range knob.
fn range(names: &[&str]) -> Vec<String> {
    names.iter().map(|s| (*s).to_owned()).collect()
}

fn timer(
    libs: &LibSet,
    signal: &[&str],
    clock: &[&str],
) -> Result<(Timer, craft_db::Snapshot), craft_api::diag::Diagnostic> {
    let w = WireKnobs {
        signal_layer_range: range(signal),
        clock_layer_range: range(clock),
        ..WireKnobs::default()
    };
    timer_with(libs, true, &w)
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

/// The clock row of the ASAP7 kit in fF per um.
fn clock_row() -> f64 {
    sc_timing::wire::c_table::clock_c_for_library(&with_rc().libs[0].library.name)
        .unwrap()
        .unwrap()
}

#[test]
fn steiner_timing_runs_on_asap7_with_the_parameter_and_gives_the_values() {
    let (t, snap) = timer(with_rc(), &["M1", "M4"], &[]).unwrap();
    let p = t
        .net_parasitics(&craft_db::DesignPlacement::new(&snap))
        .unwrap()
        .unwrap();
    // The capacitance is the mean of the range. The resistance is that of the lowest layer of
    // each direction in the range, M2 and M1; M1 holds the pins, so a vertical wire needs no
    // stack and a horizontal one and a bend pass V1.
    assert_eq!(p.unit.h, (RC[1].0, mean(4, true).1));
    assert_eq!(p.unit.v, (RC[0].0, mean(4, false).1));
    assert_eq!((p.unit.via.pin, p.unit.via.bend), ([VIA[0], 0.0], VIA[0]));
    // Without a clock knob the clock nets take the clock row of the kit and the resistance of
    // the lowest layers above M1, M2 and M3, whatever the range of the signal wires.
    let c = clock_row();
    assert_eq!(
        p.clock_unit,
        Some(sc_timing::wire::unit_rc::UnitRc {
            h: (RC[1].0, c),
            v: (RC[2].0, c),
            via: sc_timing::wire::unit_rc::NO_VIA,
            sink_c: 0.0,
        })
    );
    assert_ne!(p.nets.len(), 0);
}

#[test]
fn without_the_parameter_the_lef_gives_tim0403() {
    let e = timer(without_rc(), &["M1", "M4"], &[]).err().unwrap();
    assert_eq!(e.code().as_str(), "TIM0403");
    assert!(e.message.contains("`M1`"), "{}", e.message);
}

#[test]
fn without_a_range_the_segments_are_on_the_lowest_layers_above_the_pins() {
    // No `wire.signal_layer_range`: the resistance is that of M2 and M3, the lowest layers above
    // M1, with the stacks through V1 and V2, and the capacitance is the table of the kit. The
    // layer `Pad`, which the parameter does not name, is not read.
    let (t, snap) = timer(with_rc(), &[], &[]).unwrap();
    let p = t
        .net_parasitics(&craft_db::DesignPlacement::new(&snap))
        .unwrap()
        .unwrap();
    assert_eq!((p.unit.h.0, p.unit.v.0), (RC[1].0, RC[2].0));
    assert_eq!(p.unit.via.pin, [VIA[0], VIA[0] + VIA[1]]);
    assert_eq!(p.unit.via.bend, VIA[1]);
    // The capacitance alone from the layers, with no table, still needs every routing layer.
    let w = WireKnobs {
        signal_c_table: "none".to_owned(),
        ..WireKnobs::default()
    };
    let e = timer_with(with_rc(), true, &w).err().unwrap();
    assert_eq!(e.code().as_str(), "TIM0403");
    assert!(e.message.contains("`Pad`"), "{}", e.message);
}

#[test]
#[allow(
    clippy::many_single_char_names,
    reason = "t a timer, s its snapshot, p the parasitics"
)]
fn the_range_of_the_rc_rows_leaves_pad_out() {
    // M1 to M9, the layers the parameter names (the range the bench kit sets).
    let (t, snap) = timer(with_rc(), &["M1", "M9"], &[]).unwrap();
    let p = t
        .net_parasitics(&craft_db::DesignPlacement::new(&snap))
        .unwrap()
        .unwrap();
    assert_eq!(p.unit.h, (RC[1].0, mean(9, true).1));
    assert_eq!(p.unit.v, (RC[0].0, mean(9, false).1));
    // A range can leave out the lowest layers: M3 to M9. The segments are on M4 and M3.
    let (t, snap) = timer(with_rc(), &["M3", "M9"], &[]).unwrap();
    let p = t
        .net_parasitics(&craft_db::DesignPlacement::new(&snap))
        .unwrap()
        .unwrap();
    let of = |horizontal: bool| {
        // M3, M5, M7, M9 are vertical (index 2, 4, 6, 8); M4, M6, M8 horizontal.
        let v: Vec<&(f64, f64)> = RC[2..]
            .iter()
            .enumerate()
            .filter(|(i, _)| (i % 2 == 1) == horizontal)
            .map(|(_, v)| v)
            .collect();
        let k = v.len() as f64;
        (
            v.iter().map(|x| x.0).sum::<f64>() / k,
            v.iter().map(|x| x.1).sum::<f64>() / k,
        )
    };
    assert_eq!(p.unit.h, (RC[3].0, of(true).1));
    assert_eq!(p.unit.v, (RC[2].0, of(false).1));
    assert_eq!(p.unit.via.pin, [VIA[0] + VIA[1] + VIA[2], VIA[0] + VIA[1]]);
    assert_eq!(p.unit.via.bend, VIA[2]);
}

#[test]
fn a_layer_inside_the_range_without_rc_is_tim0403() {
    // The parameter without its `M5` row: `M5` is inside `M1` to `M9` and has no RC.
    let mut rc = tech_rc();
    rc.layers.retain(|l| l.layer != "M5");
    let libs = libs(&rc);
    let e = timer(&libs, &["M1", "M9"], &[]).err().unwrap();
    assert_eq!(e.code().as_str(), "TIM0403");
    assert!(
        e.message
            .contains("routing layer `M5` has no resistance per micron"),
        "{}",
        e.message
    );
    // A range below it does not use it.
    timer(&libs, &["M1", "M4"], &[]).unwrap();
}

#[test]
fn a_range_name_that_is_no_routing_layer_is_tim0416() {
    // `V1` is a cut layer of the stack; `M10` is no layer at all.
    for bad in ["V1", "M10"] {
        let e = timer(with_rc(), &["M1", bad], &[]).err().unwrap();
        assert_eq!(e.code().as_str(), "TIM0416");
        assert!(
            e.message.contains(&format!(
                "`wire.signal_layer_range` names `{bad}`, which is not a routing layer"
            )),
            "{}",
            e.message
        );
        assert!(
            e.message
                .ends_with("M1, M2, M3, M4, M5, M6, M7, M8, M9, Pad"),
            "{}",
            e.message
        );
    }
    // The names of the clock range are checked even when no clock net has a wire.
    let w = WireKnobs {
        clock_layer_range: range(&["M1", "V1"]),
        ..WireKnobs::default()
    };
    let e = timer_with(with_rc(), false, &w).err().unwrap();
    assert_eq!(e.code().as_str(), "TIM0416");
    assert!(
        e.message.contains("`wire.clock_layer_range` names `V1`"),
        "{}",
        e.message
    );
}

#[test]
fn a_range_from_high_to_low_is_tim0417_and_one_name_is_tim0415() {
    let e = timer(with_rc(), &["M9", "M1"], &[]).err().unwrap();
    assert_eq!(e.code().as_str(), "TIM0417");
    assert!(
        e.message
            .contains("`wire.signal_layer_range` goes from `M9` to `M1`, and `M9` is above `M1`"),
        "{}",
        e.message
    );
    let e = timer(with_rc(), &["M1", "M9"], &["M1"]).err().unwrap();
    assert_eq!(e.code().as_str(), "TIM0415");
    assert!(
        e.message.contains("`wire.clock_layer_range` has one name;"),
        "{}",
        e.message
    );
}

#[test]
fn the_clock_range_changes_the_clock_nets_only() {
    let (same, snap_same) = timer(with_rc(), &["M1", "M3"], &[]).unwrap();
    let (split, snap_split) = timer(with_rc(), &["M1", "M3"], &["M1", "M8"]).unwrap();
    let a = same
        .net_parasitics(&craft_db::DesignPlacement::new(&snap_same))
        .unwrap()
        .unwrap();
    let b = split
        .net_parasitics(&craft_db::DesignPlacement::new(&snap_split))
        .unwrap()
        .unwrap();
    assert_eq!(a.unit, b.unit);
    let clock = b.clock_unit.unwrap();
    assert_eq!(clock.h, mean(8, true));
    assert_eq!(clock.v, mean(8, false));
    assert_ne!(clock, b.unit);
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
    // The net of `u_ff` is a signal net; the nets of the generated clock are clock nets.
    assert!(clock >= 2 && signal >= 1, "{clock} {signal}");
    // The estimate of a clock net moves the arrival behind it.
    let v = split.vertex("u_b2/Y").unwrap();
    let w = same.vertex("u_b2/Y").unwrap();
    let late = |t: &mut Timer, v| t.arrival(v, sc_timing::Scenario(0)).unwrap()[0].1;
    let (mut same, mut split) = (same, split);
    assert_ne!(late(&mut split, v), late(&mut same, w));
}

pub(crate) const SIGNAL: (f64, f64) = (2.65684E-02, 1.65790E-01);
pub(crate) const CLOCK: (f64, f64) = (2.14161E-02, 1.45426E-01);

/// The explicit RC of `setRC.tcl` (`set_wire_rc -signal` and `-clock`).
pub(crate) fn explicit() -> WireKnobs {
    WireKnobs {
        signal_r_kohm_per_um: SIGNAL.0,
        signal_c_ff_per_um: SIGNAL.1,
        clock_r_kohm_per_um: CLOCK.0,
        clock_c_ff_per_um: CLOCK.1,
        ..WireKnobs::default()
    }
}

#[test]
fn explicit_rc_is_the_unit_rc_of_each_kind_of_net() {
    // The layer `Pad` has no RC and no layer range is set (all layers): the values are enough.
    // The library without the parameter works too: the layer RC is not read at all.
    // The signal nets carry the detour factor of the kit for their sink count; the
    // clock-member nets never do.
    let kit = sc_timing::wire::c_table::CTable::detour_for_library(&with_rc().libs[0].library.name)
        .unwrap()
        .unwrap();
    for libs in [with_rc(), without_rc()] {
        let (t, snap) = timer_with(libs, true, &explicit()).unwrap();
        let p = t
            .net_parasitics(&craft_db::DesignPlacement::new(&snap))
            .unwrap()
            .unwrap();
        assert_eq!((p.unit.h, p.unit.v), (SIGNAL, SIGNAL));
        let clock = p.clock_unit.unwrap();
        assert_eq!((clock.h, clock.v), (CLOCK, CLOCK));
        // The trees follow: `n_o` is a signal net, `n_b1` a net of the clock.
        let (mut sig, mut clk) = (0, 0);
        for n in &p.nets {
            let sinks = n.pins.len() - 1;
            let want = if t.clock_net().is_member(n.pins[0]) {
                clk += 1;
                CLOCK
            } else {
                sig += 1;
                let f = kit.factor(sinks);
                (SIGNAL.0 * f, SIGNAL.1 * f)
            };
            let len_um = n.tree.length() as f64 / p.dbu_per_um;
            let cap: f64 = n.rc.edge_c.iter().sum();
            let res: f64 = n.rc.r.iter().sum();
            let close = |x: f64, y: f64| (x - y).abs() <= 1e-9 * y.abs().max(1e-12);
            assert!(close(cap, want.1 * len_um), "{}", t.net_name(n.net));
            assert!(close(res, want.0 * len_um), "{}", t.net_name(n.net));
        }
        assert!(sig >= 1 && clk >= 2, "{sig} {clk}");
    }
}

#[test]
fn signal_rc_on_layers_without_rc_gives_the_clock_its_resistance_and_not_its_capacitance() {
    let w = WireKnobs {
        signal_r_kohm_per_um: SIGNAL.0,
        signal_c_ff_per_um: SIGNAL.1,
        ..WireKnobs::default()
    };
    let (t, snap) = timer_with(without_rc(), true, &w).unwrap();
    let p = t
        .net_parasitics(&craft_db::DesignPlacement::new(&snap))
        .unwrap()
        .unwrap();
    let clock = p.clock_unit.unwrap();
    assert_eq!(
        (clock.h, clock.v),
        ((SIGNAL.0, clock_row()), (SIGNAL.0, clock_row()))
    );
    // The resistance is a signal rate, so the build says so; the capacitance is not.
    let notes = clock_notes(without_rc(), true, "propagated", &w);
    assert_eq!(
        notes,
        [format!(
            "library `{}`: the routing layers give no resistance for clock nets and no \
             `wire.clock_*` knob is set; clock nets take the resistance per um of signal wires: \
             0.0265684 kOhm horizontal and 0.0265684 vertical",
            without_rc().libs[0].library.name
        )]
    );
    // With layers that have a resistance, the same knobs leave the clock on the technology.
    assert_eq!(
        clock_notes(with_rc(), true, "propagated", &w),
        Vec::<String>::new()
    );
}

#[test]
fn a_value_and_a_layer_range_for_one_kind_is_tim0418() {
    let w = WireKnobs {
        signal_layer_range: range(&["M1", "M3"]),
        ..explicit()
    };
    let e = timer_with(with_rc(), true, &w).err().unwrap();
    assert_eq!(e.code().as_str(), "TIM0418");
    assert!(
        e.message.contains("wire.signal_r_kohm_per_um")
            && e.message.contains("`wire.signal_layer_range`"),
        "{}",
        e.message
    );
    let w = WireKnobs {
        clock_layer_range: range(&["M1", "M2"]),
        ..explicit()
    };
    let e = timer_with(with_rc(), true, &w).err().unwrap();
    assert_eq!(e.code().as_str(), "TIM0418");
    assert!(
        e.message.contains("wire.clock_c_ff_per_um")
            && e.message.contains("`wire.clock_layer_range`"),
        "{}",
        e.message
    );
}

#[test]
fn only_one_of_the_clock_resistance_and_capacitance_is_tim0413() {
    // The signal knobs are independent: the resistance alone leaves the capacitance to its
    // source, here the table of the kit.
    let w = WireKnobs {
        signal_r_kohm_per_um: SIGNAL.0,
        ..WireKnobs::default()
    };
    let (t, snap) = timer_with(with_rc(), true, &w).unwrap();
    let p = t
        .net_parasitics(&craft_db::DesignPlacement::new(&snap))
        .unwrap()
        .unwrap();
    assert_eq!((p.unit.h.0, p.unit.v.0), (SIGNAL.0, SIGNAL.0));
    assert_eq!(p.unit.via, sc_timing::wire::unit_rc::NO_VIA);
    let w = WireKnobs {
        clock_c_ff_per_um: CLOCK.1,
        ..WireKnobs::default()
    };
    let e = timer_with(with_rc(), true, &w).err().unwrap();
    assert_eq!(e.code().as_str(), "TIM0413");
    assert!(
        e.message
            .contains("`wire.clock_c_ff_per_um` is set and `wire.clock_r_kohm_per_um` is not"),
        "{}",
        e.message
    );
}

#[test]
fn a_bad_clock_estimate_fails_only_when_a_clock_net_needs_it() {
    // A clock range up to `Pad`, which has no RC.
    let w = WireKnobs {
        signal_layer_range: range(&["M1", "M3"]),
        clock_layer_range: range(&["M1", "Pad"]),
        ..WireKnobs::default()
    };
    // With a generated clock on a register output, clock-member nets have wires.
    let e = timer_with(with_rc(), true, &w).err().unwrap();
    assert_eq!(e.code().as_str(), "TIM0403");
    assert!(e.message.contains("`Pad`"), "{}", e.message);
    // Without one, the clock network is ideal and the setting is not read.
    let (t, snap) = timer_with(with_rc(), false, &w).unwrap();
    let p = t
        .net_parasitics(&craft_db::DesignPlacement::new(&snap))
        .unwrap()
        .unwrap();
    // The error is kept, not swallowed: the clock estimate is unusable.
    assert_eq!(p.clock_unit, None);
}

/// No move puts a buffer on the net of a generated clock that feeds a data pin.
#[test]
fn a_buffer_on_the_net_of_a_generated_clock_as_data_is_tim0615() {
    use craft_core::geom::Point;
    let libs = with_rc();
    let d = toggle(libs, true);
    let (mut t, _) =
        crate::from_db(&d.db, &knobs(), &WireKnobs::default(), &Job::new(None)).unwrap();
    t.update(&Job::new(None)).unwrap();
    let mv = sc_timing::Move::Buffer {
        net: d.n_div,
        cell: libs.cell("BUFx2_ASAP7_75t_R").unwrap(),
        sinks: vec![d.sink],
        at: Point { x: 100_000, y: 0 },
    };
    let e = t
        .evaluate_db(&d.db, &mv, u32::MAX, &Job::new(None))
        .unwrap_err();
    assert_eq!(e.code().as_str(), "TIM0615");
    assert_eq!(
        e.message,
        "net `n_div` is on the way of an ideal clock to a pin where it is data, which the cone of \
         a move does not time"
    );
}
