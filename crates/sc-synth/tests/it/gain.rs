//! The gain-based cell classes (`matchlib/gain.rs`, Hu et al., DAC 2003, section 2): `e`, `p`,
//! EQ3 and EQ4 by hand on a small library, the target slew, the exclusion pattern, the notes and
//! errors with their codes, and the classes of sky130 hd.

#![allow(
    clippy::unwrap_used,
    clippy::float_cmp,
    reason = "tests; the numbers are chosen so that the arithmetic is exact or compared with a tolerance"
)]

use std::sync::Arc;

use sc_core::geom::Point;
use sc_core::id::FootprintId;
use sc_db::library::{
    ArcKind, DelayKind, Fit, FittedDelay, FnVar, Footprint, Function, Library, Master, MasterClass,
    MasterPin, Nldm, PinDirection, PinUse, RefSlew, RefSlewSource, Sense, SlewFit, Symmetry,
    TimingArc,
};
use sc_synth::DontUse;
use sc_synth::codes::{
    SYN0428, SYN0429, SYN0430, SYN0431, SYN0432, SYN0433, SYN0434, SYN0435, SYN0436,
};
use sc_synth::matchlib::gain::{GainExclude, GainLib, target_gain, target_slew_ps};

/// The slope of the delay in the input slew of every fit here: `p = a + 0.1 * slew`.
const C_SLEW: f64 = 0.1;

fn fit(a: f64, b: f64) -> Fit {
    Fit {
        a_ps: a,
        b_ps: b,
        c: C_SLEW,
        e_ps: 0.0,
        rms_ps: 0.0,
        max_ps: 0.0,
        samples: 1,
        clamped: 0,
        slew_lo_ps: 1.0,
        slew_hi_ps: 1000.0,
        gain_lo: 0.0,
        gain_hi: 10.0,
        log_term: false,
    }
}

fn pin(name: &str, dir: PinDirection, cap: f64, function: Option<Function>) -> MasterPin {
    MasterPin {
        name: name.into(),
        direction: dir,
        use_: PinUse::Signal,
        cap_ff: cap,
        rise_cap_ff: None,
        fall_cap_ff: None,
        max_transition_ps: None,
        max_cap_ff: None,
        max_fanout: None,
        fanout_load: None,
        function,
        three_state: None,
        thresholds: sc_db::library::PinThresholds::default(),
        shapes: Vec::new(),
    }
}

/// One input of a cell: capacitance, delay line `(a, b)` and the slew line `(f, g)` of its arc.
#[derive(Clone, Copy)]
struct In {
    cap: f64,
    line: (f64, f64),
    slew: Option<(f64, f64)>,
}

fn inp(cap: f64, a: f64, b: f64, f: f64, g: f64) -> In {
    In {
        cap,
        line: (a, b),
        slew: Some((f, g)),
    }
}

/// A cell with inputs `A`, `B`, ... and output `Y` of function `bits`.
fn comb(name: &str, bits: u64, ins: &[In]) -> Master {
    let k = u16::try_from(ins.len()).unwrap();
    let mut pins: Vec<MasterPin> = ins
        .iter()
        .enumerate()
        .map(|(i, x)| {
            pin(
                &char::from(b'A' + u8::try_from(i).unwrap()).to_string(),
                PinDirection::Input,
                x.cap,
                None,
            )
        })
        .collect();
    pins.push(pin(
        "Y",
        PinDirection::Output,
        0.0,
        Some(Function::TruthTable {
            vars: (0..k).map(FnVar::Pin).collect(),
            bits,
        }),
    ));
    let arcs = ins
        .iter()
        .enumerate()
        .map(|(i, x)| {
            let s = x.slew.map(|(f, g)| SlewFit {
                f_ps: f,
                g_ps: g,
                rms_ps: 0.0,
            });
            TimingArc {
                from: u16::try_from(i).unwrap(),
                to: k,
                kind: ArcKind::Combinational,
                sense: if bits == INV {
                    Sense::Negative
                } else {
                    Sense::Non
                },
                when: None,
                tables: Arc::new(Nldm::default()),
                fit: Some(Arc::new(FittedDelay {
                    rise: Some(fit(x.line.0, x.line.1)),
                    fall: Some(fit(x.line.0, x.line.1)),
                    rise_slew: s.clone(),
                    fall_slew: s,
                })),
            }
        })
        .collect();
    Master {
        name: name.into(),
        class: MasterClass::Core,
        size: Point { x: 1, y: 1 },
        site: None,
        symmetry: Symmetry::default(),
        area_um2: Some(1.0),
        dont_use: false,
        special: Vec::new(),
        has_liberty: true,
        liberty_footprint: Some(name.split('_').next().unwrap().to_owned()),
        estimated: false,
        buses: Vec::new(),
        pins,
        obstructions: Vec::new(),
        seq: None,
        arcs,
        family: None,
        footprint: FootprintId::new(0),
    }
}

fn library(mut masters: Vec<Master>, ref_slew: bool) -> Library {
    masters.sort_by(|a, b| a.name.cmp(&b.name));
    let members = (0..masters.len())
        .map(|i| sc_core::id::LibCellId::new(u32::try_from(i).unwrap()))
        .collect();
    Library {
        route: sc_db::library::RouteRules::default(),
        name: "hand".into(),
        dbu_per_micron: 1000,
        manufacturing_grid: 5,
        delay: DelayKind::Liberty,
        ref_slew: ref_slew.then_some(RefSlew {
            ps: 20.0,
            source: RefSlewSource::MedianSlewRow,
        }),
        thresholds: sc_db::library::Thresholds::default(),
        design_rules: sc_db::library::DesignRules::default(),
        wire_loads: sc_db::library::WireLoads::default(),
        source_units: None,
        inputs: Vec::new(),
        layers: Vec::new(),
        sites: Vec::new(),
        masters,
        families: Vec::new(),
        footprints: vec![Footprint { members }],
    }
}

const INV: u64 = 0b01;
const NAND2: u64 = 0b0111;
const AND2: u64 = 0b1000;

/// Inverters `INV_1` (cap 2: `e` 5, slew line 20 + 4h) and `INV_2` (cap 4: `e` 2.5, slew line
/// 10 + 2h), so at gain 4 the target slew is 36 ps. NAND2 listed in the order of falling `C_in`
/// by name, so the class has to sort it.
fn hand() -> Vec<Master> {
    vec![
        comb("INV_1", INV, &[inp(2.0, 5.0, 5.0, 20.0, 4.0)]),
        comb("INV_2", INV, &[inp(4.0, 4.0, 2.5, 10.0, 2.0)]),
        comb(
            "NAND2_1",
            NAND2,
            &[inp(4.0, 7.0, 8.0, 5.0, 1.0), inp(4.0, 6.0, 7.0, 5.0, 1.0)],
        ),
        comb(
            "NAND2_2",
            NAND2,
            &[inp(2.0, 8.0, 10.0, 5.0, 1.0), inp(2.0, 6.0, 4.0, 5.0, 1.0)],
        ),
    ]
}

fn build(
    masters: Vec<Master>,
    exclude: &[&str],
    g: f64,
) -> Result<GainLib, Vec<sc_api::diag::Diagnostic>> {
    let ex =
        GainExclude::new(&exclude.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>()).unwrap();
    GainLib::new(&library(masters, true), &DontUse::none(), &ex, g)
}

fn close(a: f64, b: f64) {
    assert!((a - b).abs() < 1e-9, "{a} vs {b}");
}

#[test]
fn eq3_and_eq4_come_out_exactly_on_a_hand_library() {
    let lib = build(hand(), &[], 4.0).unwrap();
    close(lib.target_slew_ps, 36.0);
    // The inverter class: e is the worst over its sizes (5), p = max(5, 4) + 0.1 * 36.
    close(lib.e_inv, 5.0);
    let inv = lib.classes.iter().find(|c| c.inputs == 1).unwrap();
    close(inv.p, 8.6);
    close(inv.gain, 4.0);
    let nand = lib.classes.iter().find(|c| c.inputs == 2).unwrap();
    // NAND2_1: worst arc e 8 (pin A, cap 4), p = 7 + 3.6; NAND2_2: e 10 (pin A, cap 2), p = 8 + 3.6.
    close(nand.e, 10.0);
    close(nand.p, 11.6);
    // EQ3: g = G * e_inv / e = 4 * 5 / 10.
    close(nand.gain, 2.0);
    close(nand.gain, target_gain(4.0, 5.0, 10.0));
    // C_IN ascending and C_L = g * C_IN (EQ4), member by member.
    assert_eq!(nand.c_in_ff, vec![2.0, 4.0]);
    assert_eq!(nand.c_l_ff, vec![4.0, 8.0]);
    let names: Vec<_> = nand.members.iter().map(|m| m.cell.index()).collect();
    // The library sorts the masters by name: INV_1, INV_2, NAND2_1, NAND2_2.
    assert_eq!(names, vec![3, 2]);
    // EQ1 per member at g: 10*2 + 11.6 = 31.6 and 8*2 + 10.6 = 26.6; the class takes the worst.
    close(nand.delay_ps, 31.6);
    close(nand.spread.e_min, 8.0);
    close(nand.spread.e_max, 10.0);
    close(nand.spread.p_min, 10.6);
    close(nand.spread.p_max, 11.6);
    close(nand.spread.e_ratio(), 1.25);
}

#[test]
fn c_in_is_the_smallest_pin_capacitance_with_the_worst_e() {
    // The review case: pin A has the largest e (6) and a cap of 3, pin B has e 5.9 and cap 1.
    // At gain g the load of B is g * 1, so `l = C_in * g` must use 1, not the 3 of the worst pin.
    let and2 = comb(
        "AND2_1",
        AND2,
        &[inp(3.0, 10.0, 6.0, 5.0, 1.0), inp(1.0, 12.0, 5.9, 5.0, 1.0)],
    );
    let mut m = hand();
    m.push(and2);
    let lib = build(m, &[], 4.0).unwrap();
    let c = lib.classes.iter().find(|c| c.bits == AND2).unwrap();
    close(c.e, 6.0);
    // p is the worst intercept over the inputs, e the worst slope.
    close(c.p, 12.0 + 3.6);
    assert_eq!(c.c_in_ff, vec![1.0]);
    close(c.c_l_ff[0], c.gain * 1.0);
}

#[test]
fn a_class_is_a_function_and_a_footprint() {
    // The same function with another footprint is another class, and `e_inv` is the worst over
    // the classes of the inverter function.
    let mut m = hand();
    let mut two_stage = comb("BUFINV_8", INV, &[inp(8.0, 30.0, 9.0, 20.0, 4.0)]);
    two_stage.liberty_footprint = Some("bufinv".into());
    m.push(two_stage);
    let lib = build(m, &[], 4.0).unwrap();
    let invs: Vec<_> = lib.classes.iter().filter(|c| c.bits == INV).collect();
    assert_eq!(invs.len(), 2);
    assert_eq!(invs[0].footprint.as_deref(), Some("INV"));
    assert_eq!(invs[1].footprint.as_deref(), Some("bufinv"));
    close(invs[0].e, 5.0);
    close(invs[1].e, 9.0);
    close(lib.e_inv, 9.0);
    // Each class has its own gain from the same `e_inv`.
    close(invs[0].gain, 4.0 * 9.0 / 5.0);
    close(invs[1].gain, 4.0);
}

#[test]
fn a_cell_without_a_footprint_is_a_class_of_its_own_with_a_note() {
    let mut m = hand();
    let mut bare = comb(
        "NAND2_9",
        NAND2,
        &[inp(2.0, 8.0, 10.0, 5.0, 1.0), inp(2.0, 8.0, 10.0, 5.0, 1.0)],
    );
    bare.liberty_footprint = None;
    m.push(bare);
    let lib = build(m, &[], 4.0).unwrap();
    let nands: Vec<_> = lib.classes.iter().filter(|c| c.bits == NAND2).collect();
    assert_eq!(nands.len(), 2);
    assert_eq!(nands[0].members.len(), 2);
    assert_eq!(nands[1].footprint, None);
    assert_eq!(nands[1].members.len(), 1);
    assert_eq!(lib.notes.len(), 1);
    assert_eq!(lib.notes[0].code().as_str(), SYN0436.as_str());
    assert!(
        lib.notes[0].message.contains("`NAND2_9`"),
        "{}",
        lib.notes[0].message
    );
}

#[test]
fn the_target_slew_is_the_closed_form_and_follows_the_gain() {
    let l = library(hand(), true);
    let invs: Vec<&Master> = l
        .masters
        .iter()
        .filter(|m| m.name.starts_with("INV"))
        .collect();
    // The worst over the sizes of f + g*G: 20 + 4*4 = 36 against 10 + 2*4 = 18.
    close(target_slew_ps(&l, &invs, 4.0).unwrap(), 36.0);
    // A mutated G changes it.
    close(target_slew_ps(&l, &invs, 8.0).unwrap(), 52.0);
    // The class values follow: p of the inverter class at gain 8 is 5 + 0.1 * 52.
    let lib = build(hand(), &[], 8.0).unwrap();
    let inv = lib.classes.iter().find(|c| c.inputs == 1).unwrap();
    close(inv.p, 5.0 + 5.2);
}

#[test]
fn an_excluded_pattern_removes_the_cell_from_every_class() {
    let lib = build(hand(), &["NAND2_2"], 4.0).unwrap();
    let nand = lib.classes.iter().find(|c| c.inputs == 2).unwrap();
    assert_eq!(nand.members.len(), 1);
    close(nand.e, 8.0);
    close(nand.gain, 4.0 * 5.0 / 8.0);
    // A pattern matches the whole name: a part of it excludes nothing.
    let lib = build(hand(), &["NAND2"], 4.0).unwrap();
    assert_eq!(
        lib.classes
            .iter()
            .find(|c| c.inputs == 2)
            .unwrap()
            .members
            .len(),
        2
    );
    // Excluding the inverters that the target slew would read changes it.
    let lib = build(hand(), &["INV_1"], 4.0).unwrap();
    close(lib.target_slew_ps, 18.0);
    close(lib.e_inv, 2.5);
    // Excluding every cell of a type leaves no class of it.
    let lib = build(hand(), &["NAND2_*"], 4.0).unwrap();
    assert!(lib.classes.iter().all(|c| c.inputs == 1));
}

#[test]
fn a_bad_pattern_is_an_error_with_its_code() {
    for bad in ["", "abc\\"] {
        let err = GainExclude::new(&[bad.to_owned()]).unwrap_err();
        assert_eq!(err.len(), 1);
        assert_eq!(err[0].code().as_str(), SYN0433.as_str());
        assert!(
            err[0].message.contains("entry 0 of `map.gain_exclude`"),
            "{}",
            err[0].message
        );
    }
}

#[test]
fn a_cell_without_a_positive_effort_delay_is_left_out_with_its_note() {
    let mut m = hand();
    m.push(comb(
        "ZERO_1",
        NAND2 ^ 1,
        &[inp(2.0, 5.0, 0.0, 5.0, 1.0), inp(2.0, 5.0, 0.0, 5.0, 1.0)],
    ));
    let lib = build(m, &[], 4.0).unwrap();
    assert!(lib.classes.iter().all(|c| c.bits != NAND2 ^ 1));
    assert_eq!(lib.notes.len(), 1);
    let n = &lib.notes[0];
    assert_eq!(n.code().as_str(), SYN0431.as_str());
    assert!(
        n.message.contains("`ZERO_1`") && n.message.contains("0 ps"),
        "{}",
        n.message
    );
}

#[test]
fn a_cell_without_a_fit_or_an_input_capacitance_is_left_out_with_its_note() {
    let mut nofit = comb(
        "NOFIT_1",
        AND2,
        &[inp(2.0, 5.0, 5.0, 5.0, 1.0), inp(2.0, 5.0, 5.0, 5.0, 1.0)],
    );
    for a in &mut nofit.arcs {
        a.fit = None;
    }
    let nocap = comb(
        "NOCAP_1",
        NAND2 ^ 2,
        &[inp(0.0, 5.0, 5.0, 5.0, 1.0), inp(0.0, 5.0, 5.0, 5.0, 1.0)],
    );
    let mut m = hand();
    m.push(nofit);
    m.push(nocap);
    let lib = build(m, &[], 4.0).unwrap();
    let codes: Vec<_> = lib.notes.iter().map(|n| n.code().as_str()).collect();
    assert_eq!(codes, vec![SYN0435.as_str(), SYN0432.as_str()]);
    assert!(lib.notes[0].message.contains("`NOCAP_1`") && lib.notes[0].message.contains("`A`"));
    assert!(lib.notes[1].message.contains("`NOFIT_1`"));
}

#[test]
fn a_missing_reference_slew_is_an_error() {
    let l = library(hand(), false);
    let err = GainLib::new(&l, &DontUse::none(), &GainExclude::none(), 4.0).unwrap_err();
    assert_eq!(err.len(), 1);
    assert_eq!(err[0].code().as_str(), SYN0428.as_str());
}

#[test]
fn errors_of_the_target_slew_and_the_gain_have_their_codes() {
    // No inverter.
    let m: Vec<Master> = hand()
        .into_iter()
        .filter(|m| m.name.starts_with("NAND"))
        .collect();
    let err = build(m, &[], 4.0).unwrap_err();
    assert_eq!(err[0].code().as_str(), SYN0429.as_str());
    // An inverter without the slew fit of an edge it has a delay fit for: no guess.
    let mut m = hand();
    m[0] = comb(
        "INV_1",
        INV,
        &[In {
            slew: None,
            ..inp(2.0, 5.0, 5.0, 0.0, 0.0)
        }],
    );
    let err = build(m, &[], 4.0).unwrap_err();
    assert_eq!(err[0].code().as_str(), SYN0430.as_str());
    assert!(err[0].message.contains("`INV_1`"), "{}", err[0].message);
    // A gain that is not a positive number.
    for g in [0.0, -1.0, f64::NAN, f64::INFINITY] {
        let err = build(hand(), &[], g).unwrap_err();
        assert_eq!(err[0].code().as_str(), SYN0434.as_str(), "{g}");
    }
}

/// The kit data of `bench/reference/synth.toml`: `dont_use` and `gain_exclude` of
/// `library.sky130_hd`.
fn kit_lists() -> (Vec<String>, Vec<String>) {
    let path = std::path::Path::new(crate::manifest_dir()).join("../../bench/reference/synth.toml");
    let t: toml::Table = std::fs::read_to_string(path).unwrap().parse().unwrap();
    let list = |k: &str| -> Vec<String> {
        t["library"]["sky130_hd"][k]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_owned())
            .collect()
    };
    (list("dont_use"), list("gain_exclude"))
}

fn sky130_gain(g: f64) -> GainLib {
    let (dont_use, exclude) = kit_lists();
    let lib = &super::common::fixture::libs().libs[0].library;
    GainLib::new(
        lib,
        &DontUse::new(&dont_use).unwrap(),
        &GainExclude::new(&exclude).unwrap(),
        g,
    )
    .unwrap()
}

#[test]
fn the_classes_do_not_depend_on_the_thread_count() {
    let a = sky130_gain(4.0);
    let b = sc_kernel::run_at(1, || sky130_gain(4.0)).unwrap();
    let c = sc_kernel::run_at(4, || sky130_gain(4.0)).unwrap();
    for x in [&b, &c] {
        assert_eq!(a.classes, x.classes);
        assert_eq!(format!("{:?}", a.notes), format!("{:?}", x.notes));
        assert_eq!(a.target_slew_ps, x.target_slew_ps);
    }
}

/// The classes of sky130 hd with the kit data (`dont_use` and `gain_exclude`): the table is
/// printed with `--nocapture`.
#[test]
fn sky130_classes() {
    let (_, exclude) = kit_lists();
    assert!(exclude.iter().any(|p| p.contains("bufinv")));
    let lib = &super::common::fixture::libs().libs[0].library;
    let g = sky130_gain(4.0);
    eprintln!(
        "target slew {:.3} ps, e_inv {:.3} ps, {} classes, {} notes",
        g.target_slew_ps,
        g.e_inv,
        g.classes.len(),
        g.notes.len()
    );
    for c in &g.classes {
        let m = &lib.masters[c.members[0].cell.index()];
        eprintln!(
            "{:>3} in {:#018x} {:<12} {:<28} n {:>2} e {:.2}..{:.2} (x{:.2}) p {:.2}..{:.2} g {:.2} d {:.2}",
            c.inputs,
            c.bits,
            c.footprint.as_deref().unwrap_or("-"),
            m.name,
            c.members.len(),
            c.spread.e_min,
            c.spread.e_max,
            c.spread.e_ratio(),
            c.spread.p_min,
            c.spread.p_max,
            c.gain,
            c.delay_ps
        );
    }
    assert!(g.classes.len() > 20);
    assert!(g.notes.is_empty(), "{:?}", g.notes);
    assert!(
        g.classes
            .iter()
            .all(|c| c.gain > 0.0 && c.members.windows(2).all(|w| w[0].c_in_ff <= w[1].c_in_ff))
    );
    // No excluded or `dont_use` cell is in any class.
    for m in g.classes.iter().flat_map(|c| &c.members) {
        let n = &lib.masters[m.cell.index()].name;
        for p in ["clk", "dly", "bufinv_", "bufbuf_", "probe"] {
            assert!(!n.contains(&format!("sky130_fd_sc_hd__{p}")), "{n}");
        }
    }
    // One class per function and footprint: no class mixes footprints.
    for c in &g.classes {
        for m in &c.members {
            assert_eq!(
                lib.masters[m.cell.index()].liberty_footprint.as_deref(),
                c.footprint.as_deref()
            );
        }
    }
}
