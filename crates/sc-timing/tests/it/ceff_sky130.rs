//! The effective-capacitance model on sky130 cells (needs `SC_SKY130_HD`).
#![allow(clippy::unwrap_used, reason = "test code")]
use std::sync::Arc;

use craft_db::{LibSet, LoadedLib};
use sc_libbuild::{LibInputs, SourceFile, build};
use sc_timing::Rf;
use sc_timing::delay::{DelayMode, PackedLib, calc};
use sc_timing::wire::Fallback;
use sc_timing::wire::ceff::{Case, arc_resistance, ceff};
use sc_timing::wire::pi::Pi;
use sc_timing::wire::sink::{Drive, sink_ceff};

fn file(path: &std::path::Path) -> SourceFile {
    SourceFile {
        bytes: std::fs::read(path).unwrap(),
        path: path.display().to_string(),
    }
}

fn set() -> LibSet {
    let dir = craft_testdata::sky130_hd();
    let mut cells: Vec<_> = std::fs::read_dir(dir.join("cells"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "lef"))
        .collect();
    cells.sort();
    let inputs = LibInputs {
        liberty: file(&dir.join("sky130_fd_sc_hd__tt_025C_1v80.lib")),
        tech_lef: file(&dir.join("sky130_fd_sc_hd__nom.tlef")),
        cell_lefs: cells.iter().map(|p| file(p)).collect(),
    };
    let built = build(&inputs, "test").unwrap();
    let lib = LoadedLib {
        path: "sky130".to_owned(),
        digest: [0; 32],
        library: Arc::new(built.library),
    };
    LibSet::from_libraries("tt", vec![lib]).unwrap()
}

/// A buffer driving a large far capacitance behind a high resistance. The root is just above
/// `C2`; 8, 9 and 100 steps give the same value, and a solve cut to 1 step is flagged as not
/// converged, with its residual.
#[test]
fn a_far_load_behind_a_high_resistance_finds_its_root_and_a_short_solve_says_so() {
    let set = set();
    let (lib, _) = PackedLib::build(&set).unwrap();
    let id = set.cell("sky130_fd_sc_hd__buf_1").unwrap();
    let arc = &lib.arcs_of(id)[0];
    let thr = lib.pins_of(id)[usize::from(arc.to_pin)].thresholds;
    let pi = Pi {
        c1: 301.897_543_445_537_1,
        r: 20.615_289_118_888_786,
        c2: 28.194_573_064_479_926,
    };
    let correlate = calc(DelayMode::Correlate);
    let solve = |steps| ceff(&lib, arc, &thr, Rf::Rise, 128.1, pi, correlate, steps).unwrap();
    let root = solve(100);
    assert_eq!(root.case, Case::Pi);
    assert_eq!(root.fallback, None, "{root:?}");
    assert!(root.c_eff > pi.c2 && root.c_eff < pi.total(), "{root:?}");
    assert!(root.residual.abs() < 1e-6, "{root:?}");
    for steps in [8, 9] {
        let o = solve(steps);
        assert_eq!(o.fallback, None, "{steps}: {o:?}");
        assert!(
            (o.c_eff - root.c_eff).abs() < 1e-6,
            "{steps}: {o:?} {root:?}"
        );
    }
    // One step is not enough: the note says so, with the residual to show how far it is.
    let short = solve(1);
    assert_eq!(short.fallback, Some(Fallback::CeffNoConverge), "{short:?}");
    assert!(short.residual.abs() > 1e-3 * pi.total(), "{short:?}");
}

/// The same buffer with a load that has a root: it converges within the default steps.
#[test]
fn a_load_with_a_root_converges_in_eight_steps() {
    let set = set();
    let (lib, _) = PackedLib::build(&set).unwrap();
    let id = set.cell("sky130_fd_sc_hd__buf_2").unwrap();
    let arc = &lib.arcs_of(id)[0];
    let thr = lib.pins_of(id)[usize::from(arc.to_pin)].thresholds;
    let pi = Pi {
        c1: 24.184_854_885_169_16,
        r: 0.836_798_798_279_815_8,
        c2: 2.948_371_242_972_015_6,
    };
    let correlate = calc(DelayMode::Correlate);
    let reference = ceff(&lib, arc, &thr, Rf::Fall, 140.56, pi, correlate, 100).unwrap();
    let o = ceff(&lib, arc, &thr, Rf::Fall, 140.56, pi, correlate, 8).unwrap();
    assert_eq!((reference.fallback, o.fallback), (None, None));
    assert!(o.c_eff > pi.c2 && o.c_eff < pi.total(), "{o:?}");
    assert!(
        (o.c_eff - reference.c_eff).abs() < 1e-4,
        "{o:?} {reference:?}"
    );
}

/// One stage simulated in ngspice 45 (nixpkgs of the flake): the transistor netlist of the cell
/// (`skywater-pdk-libs-sky130_fd_sc_hd` 9cb2d7cb8ed4619094263614039a61b6b2d22a88,
/// `cells/<cell>/<cell>.spice`) with the tt models of `nfet_01v8` and `pfet_01v8_hvt`
/// (`skywater-pdk-libs-sky130_fd_pr` 29b55153fd9f4badef05a02667184b81789d1f61, `*__tt.pm3.spice`
/// and `*__mismatch.corner.spice`, `models/parameters/lod.spice`, `mc_mm_switch = 0`), 1.8 V,
/// 25 C, a linear input ramp of 0 to 100 percent in `in_slew / 0.6` (so `in_slew` between 20 and
/// 80 percent), `.tran 0.2p`. Slews are 20 to 80 percent at the driver pin, in ps, on the pi
/// (`C2` at the pin, `R`, `C1`) and on one capacitor of the total. The first four stages are
/// drivers of `serial_link` after placement, the others usual loads.
struct Spice {
    cell: &'static str,
    out: Rf,
    in_slew: f64,
    pi: Pi,
    slew_pi: f64,
    slew_total: f64,
}

const fn pi(c2: f64, r: f64, c1: f64) -> Pi {
    Pi { c1, r, c2 }
}

const fn row(cell: &'static str, out: Rf, in_slew: f64, pi: Pi, slews: [f64; 2]) -> Spice {
    Spice {
        cell,
        out,
        in_slew,
        pi,
        slew_pi: slews[0],
        slew_total: slews[1],
    }
}

const CLKINV_2: &str = "sky130_fd_sc_hd__clkinv_2";
const BUF_1: &str = "sky130_fd_sc_hd__buf_1";
const BUF_4: &str = "sky130_fd_sc_hd__buf_4";
const INV_1: &str = "sky130_fd_sc_hd__inv_1";

const SPICE: [Spice; 10] = [
    row(
        CLKINV_2,
        Rf::Fall,
        1365.4,
        pi(78.2, 0.0622, 415.6),
        [1577.01, 1570.34],
    ),
    row(
        CLKINV_2,
        Rf::Rise,
        626.5,
        pi(79.2, 0.0621, 421.1),
        [1560.32, 1547.58],
    ),
    row(
        CLKINV_2,
        Rf::Fall,
        325.8,
        pi(21.9, 0.2917, 195.2),
        [704.00, 687.68],
    ),
    row(
        CLKINV_2,
        Rf::Rise,
        347.0,
        pi(22.4, 0.2924, 211.0),
        [756.23, 724.13],
    ),
    row(BUF_1, Rf::Rise, 100.0, pi(5.0, 0.5, 20.0), [308.44, 303.46]),
    row(BUF_1, Rf::Fall, 100.0, pi(5.0, 0.5, 20.0), [124.03, 121.73]),
    row(
        BUF_4,
        Rf::Rise,
        100.0,
        pi(30.0, 1.0, 100.0),
        [326.01, 307.71],
    ),
    row(
        BUF_4,
        Rf::Fall,
        100.0,
        pi(30.0, 1.0, 100.0),
        [104.42, 129.75],
    ),
    row(INV_1, Rf::Fall, 50.0, pi(2.0, 0.2, 10.0), [47.33, 46.90]),
    row(INV_1, Rf::Rise, 50.0, pi(2.0, 0.2, 10.0), [117.40, 116.43]),
];

/// The driver slew on a pi against SPICE. The transistor netlist has no layout parasitics, so
/// its slews are not those of the Liberty tables; the measure is the ratio of the slew on the
/// pi to the slew on one capacitor of the total load, which each side gives on its own scale.
/// The model is within 4.5 percent of SPICE on every stage but one, and closer than the table
/// at the effective capacitance on every stage; the stage it misses is `buf_4` falling behind
/// 1 kOhm, where the driving point of SPICE is faster than on the capacitor (the far
/// capacitance is shielded) and the model is 26 percent slow.
#[test]
fn the_driver_slew_on_a_pi_follows_spice() {
    let set = set();
    let (lib, _) = PackedLib::build(&set).unwrap();
    let correlate = calc(DelayMode::Correlate);
    for s in &SPICE {
        let id = set.cell(s.cell).unwrap();
        let arc = &lib.arcs_of(id)[0];
        let thr = lib.pins_of(id)[usize::from(arc.to_pin)].thresholds;
        let o = ceff(&lib, arc, &thr, s.out, s.in_slew, s.pi, correlate, 8).unwrap();
        assert_eq!((o.fallback, o.slew_fallback), (None, None), "{}", s.cell);
        let total = correlate
            .arc(&lib, arc, s.in_slew, s.pi.total(), s.out)
            .unwrap()
            .slew;
        let at_ceff = correlate
            .arc(&lib, arc, s.in_slew, o.c_eff, s.out)
            .unwrap()
            .slew;
        let spice = s.slew_pi / s.slew_total;
        let err = |slew: f64| slew / total / spice - 1.0;
        let (model, table) = (err(o.drv_slew), err(at_ceff));
        let what = format!(
            "{} {:?} {}: model {model:.4} table {table:.4}",
            s.cell, s.out, s.in_slew
        );
        if s.cell == BUF_4 && s.out == Rf::Fall {
            assert!(model > 0.2 && model < 0.3, "{what}");
        } else {
            assert!(model.abs() < 0.045, "{what}");
            assert!(model.abs() < table.abs(), "{what}");
        }
    }
}

/// The sink of a resistive net in SPICE: the run of `cargo xtask bench spice` on
/// `bench/reference/spice/stages.toml` (ngspice 45 and the PDK netlists as above). The reference
/// is the netlist with every transistor `k` times in parallel, `k` found so that the slew on one
/// capacitor of the total load equals the table (the delay on that capacitor is then within
/// 3 percent of the table too); the sink is the one with the largest slew there. `elmore` is the
/// Elmore delay of that sink on the RC network of its SPEF; delay (from the 50 percent point of
/// the input) and slew in ps.
struct SinkRow {
    name: &'static str,
    cell: &'static str,
    out: Rf,
    in_slew: f64,
    pi: Pi,
    elmore: f64,
    delay: f64,
    slew: f64,
}

#[allow(clippy::too_many_arguments, reason = "one row of data")]
const fn sink_row(
    name: &'static str,
    cell: &'static str,
    out: Rf,
    in_slew: f64,
    pi: Pi,
    elmore: f64,
    delay: f64,
    slew: f64,
) -> SinkRow {
    SinkRow {
        name,
        cell,
        out,
        in_slew,
        pi,
        elmore,
        delay,
        slew,
    }
}

const SINK_ROWS: [SinkRow; 9] = [
    sink_row(
        "buf_4 rise 1k",
        BUF_4,
        Rf::Rise,
        100.0,
        pi(30.0, 1.0, 100.0),
        100.0,
        381.3,
        417.5,
    ),
    sink_row(
        "buf_4 fall 1k",
        BUF_4,
        Rf::Fall,
        100.0,
        pi(30.0, 1.0, 100.0),
        100.0,
        307.4,
        219.1,
    ),
    sink_row(
        "ibex tag_bank/n1 rise, OpenROAD tree",
        "sky130_fd_sc_hd__clkinv_8",
        Rf::Rise,
        70.37,
        pi(167.6815, 1.0522, 750.0628),
        958.47,
        1245.2,
        1690.4,
    ),
    sink_row(
        "ibex tag_bank/n1 fall, OpenROAD tree",
        "sky130_fd_sc_hd__clkinv_8",
        Rf::Fall,
        124.16,
        pi(164.8662, 1.0522, 738.4241),
        943.69,
        1197.2,
        1529.3,
    ),
    sink_row(
        "ibex tag_bank/n1 rise, our tree",
        "sky130_fd_sc_hd__clkinv_8",
        Rf::Rise,
        70.37,
        pi(259.7497, 0.657, 725.8007),
        609.55,
        1133.6,
        1433.8,
    ),
    sink_row(
        "ibex data_bank/n23 rise, OpenROAD tree",
        "sky130_fd_sc_hd__inv_16",
        Rf::Rise,
        425.7,
        pi(78.9374, 0.7634, 1041.0804),
        922.96,
        1330.6,
        1742.2,
    ),
    sink_row(
        "ibex data_bank/n23 rise, our tree",
        "sky130_fd_sc_hd__inv_16",
        Rf::Rise,
        425.7,
        pi(89.4636, 0.6138, 1059.3269),
        756.2,
        1258.0,
        1588.4,
    ),
    sink_row(
        "ibex data_bank/n81 rise, OpenROAD tree",
        "sky130_fd_sc_hd__inv_12",
        Rf::Rise,
        316.6,
        pi(224.0159, 0.4672, 907.2161),
        603.76,
        1338.9,
        1535.1,
    ),
    sink_row(
        "cvfpu coeff_selector/n296 rise, OpenROAD tree",
        "sky130_fd_sc_hd__clkinv_8",
        Rf::Rise,
        42.07,
        pi(177.7001, 0.6503, 917.7617),
        709.87,
        1194.0,
        1632.8,
    ),
];

/// The sink of a net behind a large resistance against SPICE: the driving-point waveform of the
/// driver model through the Elmore pole of the sink is never more than 3 percent fast and at
/// most 30 percent slow on the slew, and within 6 percent on the delay. A ramp of the driver slew
/// through the same pole (no driver resistance) is 4 to 13 percent fast on the slew and on the
/// nets of the designs 11 to 19 percent fast on the delay.
#[test]
fn the_sink_behind_a_large_resistance_follows_spice() {
    let set = set();
    let (lib, _) = PackedLib::build(&set).unwrap();
    let correlate = calc(DelayMode::Correlate);
    for s in &SINK_ROWS {
        let id = set.cell(s.cell).unwrap();
        let arc = &lib.arcs_of(id)[0];
        let thr = lib.pins_of(id)[usize::from(arc.to_pin)].thresholds;
        let o = ceff(&lib, arc, &thr, s.out, s.in_slew, s.pi, correlate, 8).unwrap();
        let rd =
            arc_resistance(&lib, arc, &thr, s.out, o.drv_slew, s.pi.total(), correlate).unwrap();
        let at = |rd: f64| {
            let w = sink_ceff(
                s.elmore,
                o.drv_slew,
                || {
                    Ok(Drive {
                        rd,
                        pi: s.pi,
                        shape: None,
                    })
                },
                &thr,
                &thr,
                s.out,
            );
            assert_eq!(w.fallback, None, "{}", s.name);
            ((o.drv_delay + w.delay) / s.delay, w.slew / s.slew)
        };
        let (delay, slew) = at(rd);
        assert!((0.97..=1.30).contains(&slew), "{}: slew {slew:.3}", s.name);
        assert!(
            (0.94..=1.06).contains(&delay),
            "{}: delay {delay:.3}",
            s.name
        );
        let (ramp_delay, ramp_slew) = at(0.0);
        assert!(ramp_slew < 0.96, "{}: ramp slew {ramp_slew:.3}", s.name);
        if s.cell != BUF_4 {
            assert!(ramp_delay < 0.90, "{}: ramp delay {ramp_delay:.3}", s.name);
        }
    }
}
