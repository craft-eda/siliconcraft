//! Tests of the timing provider on a hand-made netlist with a library whose delays are
//! linear in load, so every value is computed by hand.
//!
//! The netlist (`top`): `u1 = INV(a)`, `u2 = AND2(u1, b)`, flop `f1` on `clk` with `D = u2`,
//! `u3 = INV(f1/Q)` drives the output `y`. Every input pin has 1 fF. Every delay arc is
//! `d = 10 + 2 * load` ps (NLDM tables and the fit `10 + 2h` agree, `C_in` = 1 fF), output
//! slew 20 ps; the flop has setup 5 ps. The SDC: clock `clk` of period 1000, input delay 100 on
//! `a` and `b`, output delay 200 and `set_load 20` on `y`.
//!
//! By hand, in `nldm` mode: `u1/Y` 100 + 12 = 112; `u2/Y` 112 + 12 = 124; `f1/D` required
//! 1000 - 5 = 995, slack 871 (also at `u1/Y`); `b` slack 995 - 12 - 100 = 883; `f1/Q` 12;
//! `u3` drives 20 fF: 10 + 40 = 50, `y` 62, required 800, slack 738. In `gain` mode `u3` has
//! the gain 20 above the target 4: the driver at gain 4 (18) plus `ceil(log4 20) - 1 = 2`
//! stages of the reference buffer `BUF` at gain 4 (18 each): 54, `y` 66, slack 734; every
//! other arc has gain 1 and the same delay as in `nldm`.

#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    clippy::many_single_char_names,
    clippy::unnecessary_wraps,
    reason = "test code: short net names of the hand-made netlists"
)]

use std::sync::Arc;

use sc_bit::{BModuleId, Lit, NodeId};
use sc_core::geom::Point;
use sc_core::id::{DpRegionId, FootprintId, InstId, LibCellId, ModuleId, NetId};
use sc_db::library::{
    ArcKind, DelayKind, Fit, FittedDelay, FnVar, Footprint, Function, Library, Master, MasterClass,
    MasterPin, Nldm, PinDirection, PinThresholds, PinUse, Sense, SeqKind, Sequential, SlewFit,
    Symmetry, Table, TableVar, Thresholds, TimingArc,
};
use sc_db::{Db, LibSet, LoadedLib, MasterRef, PortDir, Txn};
use sc_kernel::{Job, run_at};
use sc_synth::codes::{SYN0701, SYN0702, SYN0703, SYN0704};
use sc_synth::{
    DelayMode, LitNets, ModuleNets, NetShape, NetWire, NoWire, TimingProvider, WireModel,
};
use sc_timing::{TimingKnobs, WireKnobs};

use super::{NetlistTiming, ProviderOpts, Tables};

fn pin(name: &str, dir: PinDirection, function: Option<Function>) -> MasterPin {
    MasterPin {
        name: name.to_owned(),
        direction: dir,
        use_: PinUse::Signal,
        cap_ff: if dir == PinDirection::Input { 1.0 } else { 0.0 },
        rise_cap_ff: None,
        fall_cap_ff: None,
        max_transition_ps: None,
        max_cap_ff: None,
        max_fanout: None,
        fanout_load: None,
        function,
        three_state: None,
        shapes: vec![],
        thresholds: PinThresholds::default(),
        pad: None,
        antenna: sc_db::library::PinAntenna::default(),
        internal: Vec::new(),
        supply: None,
        related: sc_db::library::RelatedPins::default(),
        power_down: None,
        low_power: sc_db::library::PinLowPower::default(),
        pulse: sc_db::library::PinPulse::default(),
    }
}

fn tt(vars: &[u16], bits: u64) -> Option<Function> {
    Some(Function::TruthTable {
        vars: vars.iter().map(|&p| FnVar::Pin(p)).collect(),
        bits,
    })
}

/// `d = 10 + 2 * load` on slews 1 and 100 and loads 1 and 10; slew 20; fit `10 + 2h`.
fn delay_arc(from: u16, to: u16, kind: ArcKind, sense: Sense) -> TimingArc {
    let delay = Table {
        var_1: Some(TableVar::InputSlewPs),
        index_1: vec![1.0, 100.0],
        var_2: Some(TableVar::LoadFf),
        index_2: vec![1.0, 10.0],
        values: vec![12.0, 30.0, 12.0, 30.0],
    };
    let slew = Table {
        var_1: None,
        index_1: vec![],
        var_2: None,
        index_2: vec![],
        values: vec![20.0],
    };
    let fit = Fit {
        a_ps: 10.0,
        b_ps: 2.0,
        c: 0.0,
        e_ps: 0.0,
        rms_ps: 0.0,
        max_ps: 0.0,
        samples: 144,
        clamped: 0,
        slew_lo_ps: 1.0,
        slew_hi_ps: 100.0,
        gain_lo: 0.5,
        gain_hi: 4.25,
        log_term: false,
    };
    let s = SlewFit {
        f_ps: 20.0,
        g_ps: 0.0,
        k: 0.0,
        rms_ps: 0.0,
    };
    TimingArc {
        from,
        to,
        kind,
        sense,
        when: None,
        tables: Arc::new(Nldm {
            cell_rise: Some(delay.clone()),
            cell_fall: Some(delay),
            rise_transition: Some(slew.clone()),
            fall_transition: Some(slew),
            ..Nldm::default()
        }),
        fit: Some(Arc::new(FittedDelay {
            rise: Some(fit.clone()),
            fall: Some(fit),
            rise_slew: Some(s.clone()),
            fall_slew: Some(s),
        })),
        sdf: None,
    }
}

fn setup_arc(from: u16, to: u16) -> TimingArc {
    let c = Table {
        var_1: None,
        index_1: vec![],
        var_2: None,
        index_2: vec![],
        values: vec![5.0],
    };
    TimingArc {
        from,
        to,
        kind: ArcKind::SetupRising,
        sense: Sense::Non,
        when: None,
        tables: Arc::new(Nldm {
            rise_constraint: Some(c.clone()),
            fall_constraint: Some(c),
            ..Nldm::default()
        }),
        fit: None,
        sdf: None,
    }
}

fn master(name: &str, pins: Vec<MasterPin>, arcs: Vec<TimingArc>) -> Master {
    Master {
        name: name.to_owned(),
        class: MasterClass::Core,
        size: Point { x: 460, y: 2720 },
        site: None,
        symmetry: Symmetry::default(),
        area_um2: Some(1.0),
        dont_use: false,
        special: Vec::new(),
        has_liberty: true,
        liberty_footprint: None,
        estimated: false,
        buses: Vec::new(),
        pins,
        obstructions: vec![],
        seq: None,
        arcs,
        family: None,
        footprint: FootprintId::new(0),
        io: None,
        frame: sc_db::library::MasterFrame::default(),
        leakage_nw: None,
        leakage_states: Vec::new(),
        low_power: sc_db::library::MasterLowPower::default(),
    }
}

fn libs() -> LibSet {
    libs_with(false)
}

/// The library of the module comment; with `inv4` also `INV4`, an inverter with four times the
/// input capacitance and area of `INV`: the largest cell of the family of `INV`.
fn libs_with(inv4: bool) -> LibSet {
    use PinDirection::{Input, Output};
    let and2 = master(
        "AND2",
        vec![
            pin("A", Input, None),
            pin("B", Input, None),
            pin("Y", Output, tt(&[0, 1], 0b1000)),
        ],
        vec![
            delay_arc(0, 2, ArcKind::Combinational, Sense::Positive),
            delay_arc(1, 2, ArcKind::Combinational, Sense::Positive),
        ],
    );
    let buf = master(
        "BUF",
        vec![pin("A", Input, None), pin("Y", Output, tt(&[0], 0b10))],
        vec![delay_arc(0, 1, ArcKind::Combinational, Sense::Positive)],
    );
    let mut dff = master(
        "DFF",
        vec![
            pin("CK", Input, None),
            pin("D", Input, None),
            pin("Q", Output, None),
        ],
        vec![
            delay_arc(0, 2, ArcKind::RisingEdge, Sense::Non),
            setup_arc(0, 1),
        ],
    );
    dff.seq = Some(Sequential {
        kind: SeqKind::Flop,
        clocked_on: tt(&[0], 0b10),
        next_state: tt(&[1], 0b10),
        clear: None,
        preset: None,
        clocked_on_also: None,
        clear_preset_var1: None,
        clear_preset_var2: None,
        clock_gate: None,
        scan: None,
    });
    let inv = master(
        "INV",
        vec![pin("A", Input, None), pin("Y", Output, tt(&[0], 0b01))],
        vec![delay_arc(0, 1, ArcKind::Combinational, Sense::Negative)],
    );
    let mut masters = vec![and2, buf, dff, inv];
    if inv4 {
        let mut big = master(
            "INV4",
            vec![pin("A", Input, None), pin("Y", Output, tt(&[0], 0b01))],
            vec![delay_arc(0, 1, ArcKind::Combinational, Sense::Negative)],
        );
        big.pins[0].cap_ff = 4.0;
        big.area_um2 = Some(4.0);
        masters.push(big);
    }
    let members = (0..masters.len())
        .map(|i| LibCellId::new(u32::try_from(i).unwrap()))
        .collect();
    let lib = Library {
        route: sc_db::library::RouteRules::default(),
        name: "lib".to_owned(),
        dbu_per_micron: 1000,
        manufacturing_grid: 5,
        delay: DelayKind::Liberty,
        ref_slew: None,
        inputs: vec![],
        layers: vec![],
        sites: vec![],
        masters,
        families: vec![],
        footprints: vec![Footprint { members }],
        thresholds: Thresholds::default(),
        design_rules: sc_db::library::DesignRules::default(),
        wire_loads: sc_db::library::WireLoads::default(),
        nom_voltage_v: None,
        operating_conditions: Vec::new(),
        default_operating_conditions: None,
        source_units: None,
    };
    LibSet::from_libraries(
        "tt",
        vec![LoadedLib {
            path: "lib".to_owned(),
            digest: [0; 32],
            library: Arc::new(lib),
        }],
    )
    .unwrap()
}

const SDC: &str = "set_units -time ps -capacitance fF
create_clock -name clk -period 1000 [get_ports clk]
set_input_delay 100 -clock clk [get_ports {a b}]
set_output_delay 200 -clock clk [get_ports y]
set_load 20 [get_ports y]
";

/// The literal of node `n`.
fn lit(n: u32) -> Lit {
    Lit::new(NodeId::new(n), false)
}

struct Fixture {
    db: Db,
    nets: LitNets,
    regions: [DpRegionId; 2],
}

fn leaf(t: &mut Txn<'_>, top: ModuleId, name: &str, cell: &str, pins: &[(&str, NetId)]) -> InstId {
    let c = t.design().libs.as_ref().unwrap().cell(cell).unwrap();
    let i = t.add_inst(name, top, MasterRef::LibCell(c)).unwrap();
    for &(p, n) in pins {
        let pin = t.add_pin(i, p).unwrap();
        t.connect(pin, Some(n)).unwrap();
    }
    i
}

/// The netlist of the module comment with `extra_sdc` after the SDC, and its literal table:
/// `a` 1, `b` 2, `clk` 3, `u1` 4, `u2` 5, `f1/Q` 6, `u3` 7. Region 0 holds `u1` and `u2`,
/// region 1 holds `u3`.
fn fixture(extra_sdc: &str) -> Fixture {
    fixture_with(extra_sdc, false)
}

/// [`fixture`], and with `buffer_q` the register output `q` (literal 6) read through a gate `bq`
/// that is a buffer tree on the source: `u3` reads `nq`, the table lists the net of `q` and the
/// net `nq` for literal 6 and the gate `bq` as its only gate.
fn fixture_with(extra_sdc: &str, buffer_q: bool) -> Fixture {
    fixture_in(extra_sdc, buffer_q, libs())
}

/// [`fixture_with`] on the library set `set`.
fn fixture_in(extra_sdc: &str, buffer_q: bool, set: LibSet) -> Fixture {
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(set).unwrap();
    let top = t.add_module("top");
    t.set_top(Some(top)).unwrap();
    let net = |t: &mut Txn<'_>, name: &str, dir: Option<PortDir>| {
        let n = t.add_net(name, top).unwrap();
        if let Some(d) = dir {
            let p = t.add_port(top, name, None, d).unwrap();
            t.connect_port(p, Some(n)).unwrap();
        }
        n
    };
    let a = net(&mut t, "a", Some(PortDir::Input));
    let b = net(&mut t, "b", Some(PortDir::Input));
    let clk = net(&mut t, "clk", Some(PortDir::Input));
    let y = net(&mut t, "y", Some(PortDir::Output));
    let n1 = net(&mut t, "n1", None);
    let n2 = net(&mut t, "n2", None);
    let q = net(&mut t, "q", None);
    let u1 = leaf(&mut t, top, "u1", "INV", &[("A", a), ("Y", n1)]);
    let u2 = leaf(&mut t, top, "u2", "AND2", &[("A", n1), ("B", b), ("Y", n2)]);
    leaf(
        &mut t,
        top,
        "f1",
        "DFF",
        &[("CK", clk), ("D", n2), ("Q", q)],
    );
    let nq = net(&mut t, "nq", None);
    let bq = buffer_q.then(|| leaf(&mut t, top, "bq", "INV", &[("A", q), ("Y", nq)]));
    let u3 = leaf(
        &mut t,
        top,
        "u3",
        "INV",
        &[("A", if buffer_q { nq } else { q }), ("Y", y)],
    );
    let r0 = t.add_dp_region("r0");
    let r1 = t.add_dp_region("r1");
    for (i, r) in [(u1, r0), (u2, r0), (u3, r1)] {
        t.set_inst_dp_region(i, Some(r)).unwrap();
    }
    let text = format!("{SDC}{extra_sdc}");
    let (cmds, _) = sc_io::sdc::read(text.as_bytes(), "t.sdc").unwrap();
    t.add_constraints("t.sdc", "default", cmds).unwrap();
    let _ = t.commit("fixture");
    let nets = LitNets {
        modules: vec![ModuleNets {
            bit: BModuleId::new(0),
            module: top,
            nets: {
                let mut v = vec![
                    (lit(1), a),
                    (lit(2), b),
                    (lit(3), clk),
                    (lit(4), n1),
                    (lit(5), n2),
                    (lit(6), q),
                    (lit(7), y),
                ];
                if buffer_q {
                    v.insert(6, (lit(6), nq));
                }
                v
            },
            gates: {
                let mut v = vec![(lit(4), u1), (lit(5), u2), (lit(7), u3)];
                if let Some(b) = bq {
                    v.insert(2, (lit(6), b));
                }
                v
            },
        }],
    };
    Fixture {
        db,
        nets,
        regions: [r0, r1],
    }
}

fn provider(f: &Fixture, delay: DelayMode) -> Result<NetlistTiming, sc_api::diag::Diagnostic> {
    NetlistTiming::new(
        &f.db.snapshot(),
        &TimingKnobs::default(),
        &WireKnobs::default(),
        ProviderOpts { delay },
        Box::new(NoWire),
        f.nets.clone(),
        &Job::new(None),
    )
}

/// Bits of a list of times, NaN as one pattern, for exact comparison.
fn bits(v: &[f64]) -> Vec<u64> {
    v.iter()
        .map(|x| if x.is_nan() { u64::MAX } else { x.to_bits() })
        .collect()
}

#[test]
fn boundary_times_slack_and_regions_by_hand_in_each_delay_mode() {
    let f = fixture("");
    let job = Job::new(None);
    let m = BModuleId::new(0);
    for (mode, u3_delay) in [(DelayMode::Nldm, 50.0), (DelayMode::Gain, 54.0)] {
        let mut p = provider(&f, mode).unwrap();
        assert_eq!(p.delay(), mode);
        assert_eq!(p.wire().name(), "none");
        assert_eq!(p.scenarios(), 1);
        let b = p.bounds(m, &job).unwrap();
        assert_eq!(b.scenarios, 1);
        // Inputs: the literals no gate drives. `clk` is on the ideal clock network: no
        // arrival.
        assert_eq!(b.inputs, vec![lit(1), lit(2), lit(3), lit(6)], "{mode:?}");
        assert_eq!(
            bits(&b.arrival),
            bits(&[100.0, 100.0, f64::NAN, 12.0]),
            "{mode:?}"
        );
        // Outputs: `n2` at `f1/D` and `y` at the port; `a`, `q` and `n1` feed gates only and
        // `clk` only the clock pin.
        assert_eq!(b.outputs, vec![lit(5), lit(7)], "{mode:?}");
        assert_eq!(bits(&b.required), bits(&[995.0, 800.0]), "{mode:?}");
        // The flop is a sink inside the module; `y` has the `set_load`.
        assert_eq!(bits(&b.load), bits(&[0.0, 20.0]), "{mode:?}");
        let slack = p
            .slack(m, &[lit(4), lit(5), lit(7), lit(2), lit(9)], &job)
            .unwrap();
        let y_slack = 800.0 - (12.0 + u3_delay);
        assert_eq!(
            bits(&slack),
            bits(&[871.0, 871.0, y_slack, 883.0, f64::NAN]),
            "{mode:?}"
        );
        let r = p.region_bounds(f.regions[0], &job).unwrap();
        let names = |pins: &[sc_core::id::PinId]| -> Vec<String> {
            let snap = f.db.snapshot();
            let d = &snap.design;
            pins.iter()
                .map(|p| {
                    let i = *d.pins.inst.get(p.raw());
                    format!(
                        "{}/{}",
                        f.db.name(*d.insts.name.get(i.raw())),
                        f.db.name(*d.pins.port.get(p.raw()))
                    )
                })
                .collect()
        };
        assert_eq!(names(&r.inputs), ["u1/A", "u2/B"], "{mode:?}");
        assert_eq!(bits(&r.arrival), bits(&[100.0, 100.0]));
        assert_eq!(names(&r.outputs), ["u2/Y"]);
        assert_eq!(bits(&r.required), bits(&[995.0]));
        assert_eq!(bits(&r.slack), bits(&[871.0]));
        let r = p.region_bounds(f.regions[1], &job).unwrap();
        assert_eq!(names(&r.inputs), ["u3/A"]);
        assert_eq!(bits(&r.arrival), bits(&[12.0]));
        assert_eq!(names(&r.outputs), ["u3/Y"]);
        assert_eq!(bits(&r.required), bits(&[800.0]));
        assert_eq!(bits(&r.slack), bits(&[y_slack]), "{mode:?}");
        assert!(
            !p.notes().iter().any(|d| *d.code() == SYN0701),
            "{:?}",
            p.notes()
        );
    }
}

#[test]
fn a_wire_of_the_cover_takes_the_times_of_its_drivers_net() {
    // Literal 8 is a wire of the cover to `u3` (net `y`), literal 10 a wire to the input `a`.
    // The delay map looks up a demand by its own literal: 8 must have the required time of
    // `y` and be no input; 10 is an input with the arrival of `a`.
    let mut f = fixture("");
    let (y, a) = (f.nets.modules[0].nets[6].1, f.nets.modules[0].nets[0].1);
    f.nets.modules[0].nets.extend([(lit(8), y), (lit(10), a)]);
    let job = Job::new(None);
    let mut p = provider(&f, DelayMode::Nldm).unwrap();
    let b = p.bounds(BModuleId::new(0), &job).unwrap();
    assert_eq!(b.outputs, vec![lit(5), lit(7), lit(8)]);
    assert_eq!(bits(&b.required), bits(&[995.0, 800.0, 800.0]));
    assert_eq!(b.inputs, vec![lit(1), lit(2), lit(3), lit(6), lit(10)]);
    assert_eq!(
        bits(&b.arrival),
        bits(&[100.0, 100.0, f64::NAN, 12.0, 100.0])
    );
}

#[test]
fn the_gain_mode_names_its_reference_buffer() {
    let f = fixture("");
    let p = provider(&f, DelayMode::Gain).unwrap();
    let note = p
        .notes()
        .iter()
        .find(|d| d.code().as_str() == "TIM0307")
        .unwrap();
    assert!(note.message.contains("`BUF`"), "{}", note.message);
}

#[test]
fn a_partial_exception_keeps_the_tighter_required_time_with_syn0701() {
    // A multicycle from `b` only: `f1/D` has a launch with it and one without.
    let f = fixture("set_multicycle_path 2 -setup -from [get_ports b] -to [get_pins f1/D]\n");
    let job = Job::new(None);
    let mut p = provider(&f, DelayMode::Nldm).unwrap();
    let b = p.bounds(BModuleId::new(0), &job).unwrap();
    assert_eq!(b.outputs, vec![lit(5), lit(7)]);
    assert_eq!(bits(&b.required), bits(&[995.0, 800.0]));
    let notes: Vec<_> = p.notes().iter().filter(|d| *d.code() == SYN0701).collect();
    assert_eq!(notes.len(), 1, "{:?}", p.notes());
    assert!(
        notes[0].message.starts_with("1 cut points of module top"),
        "{}",
        notes[0].message
    );
}

#[test]
fn nldm_drc_is_syn0702() {
    let f = fixture("");
    let e = provider(&f, DelayMode::NldmDrc).err().unwrap();
    assert_eq!(*e.code(), SYN0702);
}

/// A wire model that gives every net with more than one sink a wire.
struct Wired;

impl WireModel for Wired {
    fn name(&self) -> &'static str {
        "wired"
    }

    fn net(&self, net: &NetShape) -> Option<NetWire> {
        (net.sinks > 1).then_some(NetWire {
            cap_ff: net.pin_cap_ff,
            res_kohm: 1.0,
        })
    }
}

#[test]
fn a_wire_model_that_gives_a_wire_is_syn0703() {
    let f = fixture("");
    // Two sinks: `a` with an extra input pin.
    let mut db = f.db;
    let mut t = db.begin();
    let top = t.design().top.unwrap();
    let a = NetId::new(0);
    leaf(&mut t, top, "u9", "BUF", &[("A", a)]);
    let _ = t.commit("second sink");
    let e = NetlistTiming::new(
        &db.snapshot(),
        &TimingKnobs::default(),
        &WireKnobs::default(),
        ProviderOpts {
            delay: DelayMode::Nldm,
        },
        Box::new(Wired),
        f.nets.clone(),
        &Job::new(None),
    )
    .err()
    .unwrap();
    assert_eq!(*e.code(), SYN0703);
    assert!(
        e.message.contains("wired") && e.message.contains("net a"),
        "{}",
        e.message
    );
}

#[test]
fn a_table_of_another_netlist_is_syn0704() {
    let mut f = fixture("");
    let job = Job::new(None);
    let mut p = provider(&f, DelayMode::Nldm).unwrap();
    let e = p.bounds(BModuleId::new(3), &job).unwrap_err();
    assert_eq!(*e.code(), SYN0704);
    f.nets.modules[0].nets.push((lit(8), NetId::new(999)));
    let mut p = provider(&f, DelayMode::Nldm).unwrap();
    let e = p.bounds(BModuleId::new(0), &job).unwrap_err();
    assert_eq!(*e.code(), SYN0704);
    assert!(e.message.contains("net 999"), "{}", e.message);
}

#[test]
fn values_are_bit_identical_at_1_8_and_16_threads() {
    let f = fixture("set_multicycle_path 2 -setup -from [get_ports b] -to [get_pins f1/D]\n");
    let run = |mode: DelayMode| {
        let job = Job::new(None);
        let mut p = provider(&f, mode).unwrap();
        let b = p.bounds(BModuleId::new(0), &job).unwrap();
        let s = p
            .slack(
                BModuleId::new(0),
                &(1..8).map(lit).collect::<Vec<_>>(),
                &job,
            )
            .unwrap();
        let r = p.region_bounds(f.regions[0], &job).unwrap();
        let notes: Vec<String> = p.notes().iter().map(|d| d.message.clone()).collect();
        (
            bits(&b.arrival),
            bits(&b.required),
            bits(&s),
            bits(&r.slack),
            notes,
        )
    };
    for mode in [DelayMode::Nldm, DelayMode::Gain] {
        let one = run_at(1, || run(mode)).unwrap();
        for n in [8, 16] {
            assert_eq!(
                run_at(n, || run(mode)).unwrap(),
                one,
                "{mode:?} at {n} threads"
            );
        }
    }
}

#[test]
fn refresh_times_the_new_netlist() {
    let f = fixture("");
    let job = Job::new(None);
    let mut p = provider(&f, DelayMode::Nldm).unwrap();
    let mut db = f.db;
    // `y` loses its load: `u3` drives 0 fF, 10 ps, slack 800 - 22 = 778.
    let mut t = db.begin();
    let (cmds, _) = sc_io::sdc::read(
        b"set_units -time ps -capacitance fF\nset_load 0 [get_ports y]\n",
        "u.sdc",
    )
    .unwrap();
    t.add_constraints("u.sdc", "default", cmds).unwrap();
    let _ = t.commit("load");
    p.refresh(&db, f.nets.clone(), &job).unwrap();
    let s = p.slack(BModuleId::new(0), &[lit(7)], &job).unwrap();
    assert_eq!(bits(&s), bits(&[778.0]));
}

#[test]
fn an_exception_that_changes_no_required_time_gives_no_syn0701() {
    // The multicycle from `a` names `y`, which no path from `a` reaches: the launch from `a`
    // carries a tracked state at `f1/D`, with the same required time as the launch from `b`.
    let f = fixture("set_multicycle_path 2 -setup -from [get_ports a] -to [get_ports y]\n");
    let job = Job::new(None);
    let mut p = provider(&f, DelayMode::Nldm).unwrap();
    let b = p.bounds(BModuleId::new(0), &job).unwrap();
    assert_eq!(bits(&b.required), bits(&[995.0, 800.0]));
    assert!(
        !p.notes().iter().any(|d| *d.code() == SYN0701),
        "{:?}",
        p.notes()
    );
}

/// A two-level netlist: `top` has `f1` (`D = a`, `Q = q`), `u0 = BUF(q)` on `n0` and the
/// instance `s1` of `sub` (`i = n0`, `o = y`, `o2 = z`); `sub` has `u3 = INV(i)` on `o` and
/// `u4 = BUF(o)` on `o2`. The SDC: output delay 200 and `set_load 20` on `y`, output delay 300
/// on `z` (no load).
///
/// By hand (`nldm`): `f1/Q` 12; `u0` drives `u3/A`: 12, `n0` at 24; `u3` drives `u4/A` and
/// `y`, 21 fF: 10 + 42 = 52, `o` at 76; `u4` drives nothing: 10, `o2` at 86. Required: `y`
/// 800, `z` 700, `u4/A` 690, `u3/A` 690 - 52 = 638. The output `o` of `sub` takes `y` only
/// (800): `u4/A` is a gate input of `sub`. `o2` takes `z` (700). The output `n0` of `top`
/// leaves through the instance `s1` and takes `u3/A` (638). The slack of `u3/Y` is
/// 690 - 76 = 614.
fn hier_fixture() -> (Db, LitNets) {
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(libs()).unwrap();
    let sub = t.add_module("sub");
    let top = t.add_module("top");
    t.set_top(Some(top)).unwrap();
    let port_net = |t: &mut Txn<'_>, m: ModuleId, name: &str, dir: PortDir| {
        let n = t.add_net(name, m).unwrap();
        let p = t.add_port(m, name, None, dir).unwrap();
        t.connect_port(p, Some(n)).unwrap();
        n
    };
    let i = port_net(&mut t, sub, "i", PortDir::Input);
    let o = port_net(&mut t, sub, "o", PortDir::Output);
    let o2 = port_net(&mut t, sub, "o2", PortDir::Output);
    let u3 = leaf(&mut t, sub, "u3", "INV", &[("A", i), ("Y", o)]);
    let u4 = leaf(&mut t, sub, "u4", "BUF", &[("A", o), ("Y", o2)]);
    let a = port_net(&mut t, top, "a", PortDir::Input);
    let clk = port_net(&mut t, top, "clk", PortDir::Input);
    let y = port_net(&mut t, top, "y", PortDir::Output);
    let z = port_net(&mut t, top, "z", PortDir::Output);
    let q = t.add_net("q", top).unwrap();
    let n0 = t.add_net("n0", top).unwrap();
    leaf(&mut t, top, "f1", "DFF", &[("CK", clk), ("D", a), ("Q", q)]);
    let u0 = leaf(&mut t, top, "u0", "BUF", &[("A", q), ("Y", n0)]);
    let s1 = t.add_inst("s1", top, MasterRef::Module(sub)).unwrap();
    for (pin, n) in [("i", n0), ("o", y), ("o2", z)] {
        let p = t.add_pin(s1, pin).unwrap();
        t.connect(p, Some(n)).unwrap();
    }
    let text = "set_units -time ps -capacitance fF
create_clock -name clk -period 1000 [get_ports clk]
set_input_delay 100 -clock clk [get_ports a]
set_output_delay 200 -clock clk [get_ports y]
set_output_delay 300 -clock clk [get_ports z]
set_load 20 [get_ports y]
";
    let (cmds, _) = sc_io::sdc::read(text.as_bytes(), "t.sdc").unwrap();
    t.add_constraints("t.sdc", "default", cmds).unwrap();
    let _ = t.commit("fixture");
    let nets = LitNets {
        modules: vec![
            ModuleNets {
                bit: BModuleId::new(0),
                module: sub,
                nets: vec![(lit(1), i), (lit(2), o), (lit(3), o2)],
                gates: vec![(lit(2), u3), (lit(3), u4)],
            },
            ModuleNets {
                bit: BModuleId::new(1),
                module: top,
                nets: vec![
                    (lit(1), a),
                    (lit(2), clk),
                    (lit(3), q),
                    (lit(4), y),
                    (lit(5), z),
                    (lit(6), n0),
                ],
                gates: vec![(lit(6), u0)],
            },
        ],
    };
    (db, nets)
}

#[test]
fn cut_points_cross_module_ports_and_instances() {
    let (db, nets) = hier_fixture();
    let job = Job::new(None);
    let mut p = NetlistTiming::new(
        &db.snapshot(),
        &TimingKnobs::default(),
        &WireKnobs::default(),
        ProviderOpts {
            delay: DelayMode::Nldm,
        },
        Box::new(NoWire),
        nets,
        &job,
    )
    .unwrap();
    let sub = p.bounds(BModuleId::new(0), &job).unwrap();
    assert_eq!(sub.inputs, vec![lit(1)]);
    assert_eq!(bits(&sub.arrival), bits(&[24.0]));
    assert_eq!(sub.outputs, vec![lit(2), lit(3)]);
    assert_eq!(bits(&sub.required), bits(&[800.0, 700.0]));
    // Outside `sub`: `o` reaches `y` (`set_load 20`; `u4/A` is a gate of `sub`), `o2` the
    // port `z` without a load.
    assert_eq!(bits(&sub.load), bits(&[20.0, 0.0]));
    let s = p.slack(BModuleId::new(0), &[lit(2), lit(3)], &job).unwrap();
    assert_eq!(bits(&s), bits(&[614.0, 614.0]));
    // In `top` only `n0` is a gate root; `y` and `z` are instance outputs.
    let top = p.bounds(BModuleId::new(1), &job).unwrap();
    assert_eq!(top.inputs, (1..=5).map(lit).collect::<Vec<_>>());
    assert_eq!(
        bits(&top.arrival),
        bits(&[100.0, f64::NAN, 12.0, 76.0, 86.0])
    );
    assert_eq!(top.outputs, vec![lit(6)]);
    assert_eq!(bits(&top.required), bits(&[638.0]));
    // `n0` leaves through the instance to `u3/A` of 1 fF.
    assert_eq!(bits(&top.load), bits(&[1.0]));
}

/// The timer and the delay pass of the mapper read one model on the same net shape: a node with
/// the sinks and capacitance of a net takes the load and hop of the same call.
#[test]
fn the_timer_and_the_mapper_read_one_model() {
    use sc_buffer::buffered::{BufNetEst, BufNetIn, BufOut, BufferedModel, SinkEst};
    #[derive(Debug)]
    struct Fixed;
    impl BufferedModel for Fixed {
        fn net(&self, q: &BufNetIn<'_>, out: &mut BufOut<'_>) -> Option<BufNetEst> {
            let cap: f64 = q.sinks.iter().map(|s| s.cap_ff[0]).sum();
            for e in &mut out.sink {
                e.fill(SinkEst {
                    #[allow(clippy::cast_possible_truncation, reason = "a small test value")]
                    delay0_ps: cap as f32,
                    per_slew: 0.0,
                    slew_ps: 1.0,
                    per_um: 0.0,
                });
            }
            Some(BufNetEst {
                driver_load_ff: [cap, cap],
                buffers: 1,
                area_um2: 1.0,
            })
        }
        fn fingerprint(&self) -> u64 {
            1
        }
        fn drive_class_of(
            &self,
            _: &dyn sc_buffer::StageModel,
            _: u8,
            _: sc_core::id::LibCellId,
            _: u16,
            _: sc_core::geom::Point,
        ) -> Result<Option<u8>, sc_api::diag::Diagnostic> {
            Ok(Some(0))
        }
        fn ideal_drive_class(&self, _: u8) -> Option<u8> {
            Some(0)
        }
    }
    // Three sinks of 2 fF on both sides.
    let (load, hop) = sc_synth::timing::buffered_load(&Fixed, 3, 6.0).unwrap();
    let sinks = [sc_buffer::buffered::BufSink {
        at: None,
        cap_ff: [2.0; 2],
    }; 3];
    let (mut r, mut f) = ([SinkEst::default(); 3], [SinkEst::default(); 3]);
    let mut area = Vec::new();
    let e = Fixed
        .net(
            &BufNetIn {
                group: 0,
                drive: 0,
                driver_at: None,
                sinks: &sinks,
                wire: sc_buffer::buffered::BufWire::None,
            },
            &mut BufOut {
                sink: [&mut r, &mut f],
                area_at: &mut area,
            },
        )
        .unwrap();
    assert_eq!(load.to_bits(), e.driver_load_ff[0].to_bits());
    assert_eq!(hop.to_bits(), f64::from(r[0].delay0_ps).to_bits());
}

/// The fixture with `y` and `u3` as a second copy of literal 5 (`n2` and `u2` are copy 0).
fn copy_fixture() -> Fixture {
    let mut f = fixture("");
    let e = &mut f.nets.modules[0];
    let y = e.net(lit(7)).unwrap();
    let u3 = e.gates_of(lit(7))[0].1;
    e.nets.retain(|r| r.0 != lit(7));
    e.nets.insert(5, (lit(5), y));
    e.gates.retain(|r| r.0 != lit(7));
    e.gates.push((lit(5), u3));
    f
}

#[test]
fn the_copies_of_a_literal_have_their_own_slack_load_and_the_least_required_time() {
    let f = copy_fixture();
    let job = Job::new(None);
    let m = BModuleId::new(0);
    let mut p = provider(&f, DelayMode::Nldm).unwrap();
    let b = p.bounds(m, &job).unwrap();
    // A row for each copy: the load of each net, the least required time on both.
    assert_eq!(b.outputs, vec![lit(5), lit(5)]);
    assert_eq!(bits(&b.required), bits(&[800.0, 800.0]));
    assert_eq!(bits(&b.load), bits(&[0.0, 20.0]));
    // The first ask for the literal is copy 0, the second copy 1.
    let slack = p.slack(m, &[lit(5), lit(5)], &job).unwrap();
    assert_eq!(bits(&slack), bits(&[871.0, 738.0]));
    // A region of `u3` reads the net of its copy.
    let u3 = f.nets.modules[0].gates_of(lit(5))[1].1;
    let t = p.times(m, &[u3], &[lit(6)], &[lit(5)], &job).unwrap();
    assert_eq!(bits(&t.required), bits(&[800.0]));
    assert_eq!(bits(&t.load), bits(&[20.0]));
}

#[test]
fn a_buffer_tree_on_a_source_keeps_the_source_an_input_and_its_net_internal() {
    let plain = fixture("");
    let tree = fixture_with("", true);
    let job = Job::new(None);
    let m = BModuleId::new(0);
    let b0 = provider(&plain, DelayMode::Nldm)
        .unwrap()
        .bounds(m, &job)
        .unwrap();
    let mut p = provider(&tree, DelayMode::Nldm).unwrap();
    let b1 = p.bounds(m, &job).unwrap();
    // The register output is an input of the logic once, with the arrival it has without the
    // buffer; the net of the gate that buffers it feeds a gate only, so it is no output.
    assert_eq!(b1.inputs.iter().filter(|l| **l == lit(6)).count(), 1);
    let at = |b: &sc_synth::timing::Bounds| {
        let i = b.inputs.iter().position(|l| *l == lit(6)).unwrap();
        b.arrival[i].to_bits()
    };
    assert_eq!(at(&b1), at(&b0));
    assert_eq!(b1.outputs.iter().filter(|l| **l == lit(6)).count(), 0);
    // The slack of copy 0 (the source net) and of copy 1 (the net of the gate), by hand
    // order: the source net first.
    let slack = p.slack(m, &[lit(6), lit(6)], &job).unwrap();
    assert_eq!(slack.len(), 2);
    assert!(slack[0].is_finite() && slack[1].is_finite(), "{slack:?}");
}

/// `u0 = INV(a)` drives `n` inverters `s<k>`; `s0` drives `y`, the others drive a net no cell
/// reads. Every input pin has 1 fF, so the gain of `u0` is `n`.
fn fanout_fixture(n: usize) -> (Db, InstId, Vec<InstId>) {
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(libs()).unwrap();
    let top = t.add_module("top");
    t.set_top(Some(top)).unwrap();
    let net = |t: &mut Txn<'_>, name: &str, dir: Option<PortDir>| {
        let x = t.add_net(name, top).unwrap();
        if let Some(d) = dir {
            let p = t.add_port(top, name, None, d).unwrap();
            t.connect_port(p, Some(x)).unwrap();
        }
        x
    };
    let a = net(&mut t, "a", Some(PortDir::Input));
    let _b = net(&mut t, "b", Some(PortDir::Input));
    let _clk = net(&mut t, "clk", Some(PortDir::Input));
    let y = net(&mut t, "y", Some(PortDir::Output));
    let x = net(&mut t, "x", None);
    let u0 = leaf(&mut t, top, "u0", "INV", &[("A", a), ("Y", x)]);
    let mut sinks = Vec::new();
    for k in 0..n {
        let out = if k == 0 {
            y
        } else {
            net(&mut t, &format!("o{k}"), None)
        };
        sinks.push(leaf(
            &mut t,
            top,
            &format!("s{k}"),
            "INV",
            &[("A", x), ("Y", out)],
        ));
    }
    let (cmds, _) = sc_io::sdc::read(SDC.as_bytes(), "t.sdc").unwrap();
    t.add_constraints("t.sdc", "default", cmds).unwrap();
    let _ = t.commit("fixture");
    (db, u0, sinks)
}

fn m1_ctx() -> sc_kernel::Ctx {
    use sc_api::knob::Knobs as _;
    let mut c = sc_kernel::Ctx::new(Db::new());
    let mut knobs = sc_api::knob::KnobValues::new();
    let defs = [
        sc_synth::MapKnobs::defs(),
        sc_synth::ProviderKnobs::defs(),
        sc_synth::knobs::SynthKnobs::defs(),
        sc_timing::TimingKnobs::defs(),
        sc_timing::WireKnobs::defs(),
        crate::knobs::OptKnobs::defs(),
        crate::knobs::OptBufferKnobs::defs(),
    ];
    for d in defs.into_iter().flatten() {
        knobs.insert(d.name.clone(), d.default.clone());
    }
    c.env.knobs = knobs;
    c
}

#[test]
fn an_m1_provider_gives_the_hand_computed_gain_arrival() {
    let (db, _, sinks) = fanout_fixture(30);
    let snap = db.snapshot();
    let c = m1_ctx();
    let mut p = NetlistTiming::for_model(&snap, &c.env).unwrap();
    assert_eq!(p.delay(), DelayMode::Gain);
    // By hand, from the library and the fits: the input delay of `a` is 100 ps, the driver arc
    // is read at the gain target 4 (`10 + 2 * 4`), and the 30 fF of its net are above that
    // gain, so the ideal tree adds `ideal_tree_stages(30, 4)` stages of the reference buffer,
    // which has the same fit.
    let libs = snap.design.libs.as_deref().unwrap();
    let inv = libs.cell("INV").unwrap();
    let fit = libs.master(inv).arcs[0]
        .fit
        .as_ref()
        .unwrap()
        .rise
        .as_ref()
        .unwrap()
        .clone();
    let stage = fit.delay_ps(4.0, 20.0);
    assert_eq!(stage.to_bits(), 18.0_f64.to_bits());
    let stages = sc_db::library::ideal_tree_stages(30.0 / 1.0, 4.0);
    assert_eq!(stages, 2);
    let want = 100.0 + stage + f64::from(stages) * stage;
    let pin = *snap.design.pins_of(sinks[5]).first().unwrap();
    let v = p.pin_vertex(pin.raw()).unwrap();
    assert_eq!(p.arrival(v).unwrap().to_bits(), want.to_bits());
}

/// The gain mode prices a net as an ideal buffer tree only when sizing cannot reach the target
/// gain: the load is above the target times the input capacitance of the largest cell of the
/// family of the driver. `u3` is an `INV` (1 fF) of a family whose largest cell, `INV4`, has 4 fF,
/// so with the target 4 a load of 16 fF or less is timed unbuffered at its real gain and a load
/// above it is a tree of the gain of that cell. By hand with `d = 10 + 2h` and the input arrival
/// 12 at `u3`: at 12 fF the gain is 12 and the delay 34, so `y` is 46 and its slack 754; at 20 fF
/// the tree gain is 20 / 4 = 5, one stage of the reference buffer (18 ps) after the driver at
/// gain 4 (18 ps): 36, but the net is not faster than the driver unbuffered at the threshold
/// load (16 fF, gain 16: `10 + 32 = 42`), so the delay is 42, `y` 54, slack 746: the delay does
/// not fall across the threshold. Without the family the 12 fF net is a tree (the driver at
/// gain 4 and one stage, 36 ps).
#[test]
fn a_net_is_a_tree_only_above_the_target_times_the_largest_input_of_the_family() {
    let m = BModuleId::new(0);
    let job = Job::new(None);
    let y_slack = |set: LibSet, load: &str| {
        let f = fixture_in(&format!("set_load {load} [get_ports y]\n"), false, set);
        let mut p = provider(&f, DelayMode::Gain).unwrap();
        p.slack(m, &[lit(7)], &job).unwrap()[0]
    };
    assert_eq!(y_slack(libs_with(true), "12").to_bits(), 754.0f64.to_bits());
    assert_eq!(y_slack(libs_with(true), "20").to_bits(), 746.0f64.to_bits());
    // No family: the same 12 fF net is a tree at the gain of `INV`: 36 ps, slack 752.
    assert_eq!(y_slack(libs(), "12").to_bits(), 752.0f64.to_bits());
}

/// The port rows of a patch are those of a fresh table: the rows of the nets a port was
/// connected to, taken off or deleted on are made again, and no other.
#[test]
fn the_port_rows_of_a_patch_equal_a_fresh_table() {
    let mut db = Db::new();
    let mut t = db.begin();
    let top = t.add_module("top");
    t.set_top(Some(top)).unwrap();
    let (a, b, c) = (
        t.add_net("a", top).unwrap(),
        t.add_net("b", top).unwrap(),
        t.add_net("c", top).unwrap(),
    );
    let p = t.add_port(top, "p", None, PortDir::Input).unwrap();
    t.connect_port(p, Some(a)).unwrap();
    let q = t.add_port(top, "q", None, PortDir::Output).unwrap();
    t.connect_port(q, Some(c)).unwrap();
    let r = t.add_port(top, "r", None, PortDir::Output).unwrap();
    t.connect_port(r, Some(c)).unwrap();
    let _ = t.commit("design");
    let s0 = db.snapshot();
    let mut tables = Tables::new(&s0);
    let rows = |t: &Tables, n: NetId| t.net_ports.get(n.raw()).collect::<Vec<u32>>();
    assert_eq!(rows(&tables, c), [q.raw(), r.raw()]);
    // `p` moves from `a` to `b`, `q` is deleted: `r` stays on `c`.
    let mut t = db.begin();
    t.connect_port(p, Some(b)).unwrap();
    t.delete_port(q).unwrap();
    let _ = t.commit("edit");
    let dirty = db.changes_since(s0.epoch).unwrap();
    assert_eq!(dirty.port_nets, [a, b, c]);
    assert_eq!(dirty.ports, [p, q]);
    let now = db.snapshot();
    assert!(tables.patch(&now.design, &dirty));
    let fresh = Tables::new(&now);
    for n in [a, b, c] {
        assert_eq!(rows(&tables, n), rows(&fresh, n), "net {}", n.raw());
    }
    assert_eq!(rows(&tables, a), Vec::<u32>::new());
    assert_eq!(rows(&tables, b), [p.raw()]);
    assert_eq!(rows(&tables, c), [r.raw()]);
}

/// Deleting modules (not a bulk edit) deletes their nets and ports; undoing it brings them back.
/// The patch of the tables after each is the fresh table: the ports of the deleted modules are
/// in `Dirty::ports`.
#[test]
fn the_port_rows_follow_a_delete_of_modules_and_its_undo() {
    let mut db = Db::new();
    let mut t = db.begin();
    let top = t.add_module("top");
    t.set_top(Some(top)).unwrap();
    let other = t.add_module("other");
    let a = t.add_net("a", top).unwrap();
    let b = t.add_net("b", other).unwrap();
    let p = t.add_port(top, "p", None, PortDir::Input).unwrap();
    t.connect_port(p, Some(a)).unwrap();
    let q = t.add_port(other, "q", None, PortDir::Output).unwrap();
    t.connect_port(q, Some(b)).unwrap();
    let _ = t.commit("design");
    let s0 = db.snapshot();
    let mut tables = Tables::new(&s0);
    let rows = |t: &Tables, n: NetId| t.net_ports.get(n.raw()).collect::<Vec<u32>>();
    assert_eq!(rows(&tables, b), [q.raw()]);
    let mut t = db.begin();
    t.delete_modules(&[other]).unwrap();
    let _ = t.commit("delete");
    let s1 = db.snapshot();
    let dirty = db.changes_since(s0.epoch).unwrap();
    assert_eq!(dirty.ports, [q]);
    assert!(tables.patch(&s1.design, &dirty));
    assert_eq!(rows(&tables, b), Vec::<u32>::new());
    assert_eq!(rows(&tables, a), rows(&Tables::new(&s1), a));
    // The undo restores the module, its net and its port: the row of `b` has `q` again.
    db.undo().unwrap();
    db.discard_redo();
    let s2 = db.snapshot();
    let dirty = db.changes_since(s1.epoch).unwrap();
    assert_eq!(dirty.ports, [q]);
    assert!(tables.patch(&s2.design, &dirty));
    let fresh = Tables::new(&s2);
    for n in [a, b] {
        assert_eq!(rows(&tables, n), rows(&fresh, n), "net {}", n.raw());
    }
    assert_eq!(rows(&tables, b), [q.raw()]);
}
