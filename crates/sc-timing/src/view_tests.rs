//! Tests of the timer view on a hand-made netlist with a library whose delays are linear in
//! load, so every value is computed by hand.
//!
//! The netlist (`top`): `u1 = INV(a)`, `u2 = AND2(u1, b)`, flop `f1` on `clk` with `D = u2`,
//! `u3 = INV(f1/Q)` drives the output `y`. Every input pin has 1 fF. Every delay arc is
//! `d = 10 + 2 * load` ps (output slew 20 ps); the flop has setup 5 ps. The SDC: clock `clk`
//! of period 1000, input delay 100 on `a` and `b`, output delay 200 and `set_load 20` on `y`.
//!
//! By hand, in the gain regime: `u1/Y` 100 + 12 = 112; `u2/Y` 112 + 12 = 124; `f1/D` required
//! 1000 - 5 = 995, slack 871; `f1/Q` 12; `u3` drives 20 fF, gain 20 above the target 4: the
//! driver at gain 4 (18) plus two stages of the reference buffer (18 each): 54, `y` 66,
//! required 800, slack 734.

#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    clippy::many_single_char_names,
    reason = "test code: short net names of the hand-made netlists"
)]

use std::sync::Arc;

use craft_core::geom::Point;
use craft_core::id::{FootprintId, InstId, LibCellId, ModuleId, NetId};
use craft_db::library::{
    ArcKind, DelayKind, Fit, FittedDelay, FnVar, Footprint, Function, Library, Master, MasterClass,
    MasterPin, Nldm, PinDirection, PinThresholds, PinUse, Sense, SeqKind, Sequential, SlewFit,
    Symmetry, Table, TableVar, Thresholds, TimingArc,
};
use craft_db::{Db, LibSet, LoadedLib, MasterRef, PortDir, Txn};
use craft_kernel::Ctx;

use crate::view::State;
use crate::{GainView, Timing};

fn pin(name: &str, dir: PinDirection, function: Option<Function>) -> MasterPin {
    MasterPin {
        must_join_ports: Vec::new(),
        via_in_pin_only: false,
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
        antenna: craft_db::library::PinAntenna::default(),
        internal: Vec::new(),
        supply: None,
        related: craft_db::library::RelatedPins::default(),
        power_down: None,
        low_power: craft_db::library::PinLowPower::default(),
        pulse: craft_db::library::PinPulse::default(),
    }
}

fn truth_table(vars: &[u16], bits: u64) -> Function {
    Function::TruthTable {
        vars: vars.iter().map(|&p| FnVar::Pin(p)).collect(),
        bits,
    }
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
        fixed_mask: false,
        mask_shift: Vec::new(),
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
        vt_class: None,
        estimated: false,
        buses: Vec::new(),
        pins,
        obstructions: vec![],
        seq: None,
        arcs,
        family: None,
        footprint: FootprintId::new(0),
        io: None,
        frame: craft_db::library::MasterFrame::default(),
        leakage_nw: None,
        leakage_states: Vec::new(),
        low_power: craft_db::library::MasterLowPower::default(),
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
            pin("Y", Output, Some(truth_table(&[0, 1], 0b1000))),
        ],
        vec![
            delay_arc(0, 2, ArcKind::Combinational, Sense::Positive),
            delay_arc(1, 2, ArcKind::Combinational, Sense::Positive),
        ],
    );
    let buf = master(
        "BUF",
        vec![
            pin("A", Input, None),
            pin("Y", Output, Some(truth_table(&[0], 0b10))),
        ],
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
        clocked_on: Some(truth_table(&[0], 0b10)),
        next_state: Some(truth_table(&[1], 0b10)),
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
        vec![
            pin("A", Input, None),
            pin("Y", Output, Some(truth_table(&[0], 0b01))),
        ],
        vec![delay_arc(0, 1, ArcKind::Combinational, Sense::Negative)],
    );
    let mut masters = vec![and2, buf, dff, inv];
    if inv4 {
        let mut big = master(
            "INV4",
            vec![
                pin("A", Input, None),
                pin("Y", Output, Some(truth_table(&[0], 0b01))),
            ],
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
        fixed_mask: false,
        mask_shift: Vec::new(),
        rcx_rules: None,
        rc_model: None,
        extra: craft_db::library::LibraryExtra::default(),
        route: craft_db::library::RouteRules::default(),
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
        design_rules: craft_db::library::DesignRules::default(),
        wire_loads: craft_db::library::WireLoads::default(),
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

struct Fixture {
    db: Db,
    top: ModuleId,
    nets: [NetId; 7],
    insts: [InstId; 3],
}

fn leaf(t: &mut Txn<'_>, top: ModuleId, name: &str, cell: &str, pins: &[(&str, NetId)]) -> InstId {
    let c = t.design().libs.as_ref().unwrap().cell(cell).unwrap();
    let i = t
        .add_inst(craft_db::ROOT_SCOPE, name, top, MasterRef::LibCell(c))
        .unwrap();
    for &(p, n) in pins {
        let pin = t.add_pin(i, p).unwrap();
        t.connect(pin, Some(n)).unwrap();
    }
    i
}

/// The netlist of the module comment. `nets` are `a`, `b`, `clk`, `n1`, `n2`, `q`, `y`;
/// `insts` are `u1`, `u2`, `u3`.
fn fixture() -> Fixture {
    fixture_with(SDC)
}

/// The netlist of the module comment under the constraints `sdc`.
fn fixture_with(sdc: &str) -> Fixture {
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(libs()).unwrap();
    let top = t.add_module("top");
    t.set_top(Some(top)).unwrap();
    let net = |t: &mut Txn<'_>, name: &str, dir: Option<PortDir>| {
        let n = t.add_net(craft_db::ROOT_SCOPE, name, top).unwrap();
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
    let u3 = leaf(&mut t, top, "u3", "INV", &[("A", q), ("Y", y)]);
    let (cmds, _) = sc_io::sdc::read(sdc.as_bytes(), "t.sdc").unwrap();
    t.add_constraints("t.sdc", "default", cmds).unwrap();
    let _ = t.commit("fixture");
    Fixture {
        db,
        top,
        nets: [a, b, clk, n1, n2, q, y],
        insts: [u1, u2, u3],
    }
}

/// An environment with the timer knobs at their defaults.
fn env() -> craft_kernel::Env {
    use craft_api::knob::Knobs as _;
    let mut c = Ctx::new(Db::new());
    let mut knobs = craft_api::knob::KnobValues::new();
    for d in crate::TimingKnobs::defs()
        .into_iter()
        .chain(crate::WireKnobs::defs())
    {
        knobs.insert(d.name.clone(), d.default.clone());
    }
    c.env.knobs = knobs;
    c.env
}

/// Bits of a list of times, NaN as one pattern, for exact comparison.
fn bits(v: &[f64]) -> Vec<u64> {
    v.iter()
        .map(|x| if x.is_nan() { u64::MAX } else { x.to_bits() })
        .collect()
}

#[test]
fn boundary_is_the_hand_values_of_the_gain_regime() {
    // The numbers of the module comment as literals.
    let f = fixture();
    let env = env();
    let mut p_t = Timing::new(&f.db, &env).unwrap();
    let p = p_t.gain(&f.db, &env).unwrap();
    let [a, b, clk, _, n2, q, y] = f.nets.map(Some);
    let [u1, u2, u3] = f.insts;
    // The whole module: `clk` is on the ideal clock network and has no arrival; the flop is a
    // sink outside the gates (1 fF), `y` has the `set_load` of 20 fF.
    let m = p
        .boundary(f.top, &[u1, u2, u3], &[a, b, clk, q], &[n2, y], &env.job)
        .unwrap();
    assert_eq!(bits(&m.arrival), bits(&[100.0, 100.0, f64::NAN, 12.0]));
    assert_eq!(bits(&m.required), bits(&[995.0, 800.0]));
    assert_eq!(bits(&m.load_ff), bits(&[1.0, 20.0]));
    // The region `u1`, `u2`.
    let r = p
        .boundary(f.top, &[u1, u2], &[a, b], &[n2], &env.job)
        .unwrap();
    assert_eq!(bits(&r.arrival), bits(&[100.0, 100.0]));
    assert_eq!(bits(&r.required), bits(&[995.0]));
    assert_eq!(bits(&r.load_ff), bits(&[1.0]));
    // The region `u3`.
    let r = p.boundary(f.top, &[u3], &[q], &[y], &env.job).unwrap();
    assert_eq!(bits(&r.arrival), bits(&[12.0]));
    assert_eq!(bits(&r.required), bits(&[800.0]));
    assert_eq!(bits(&r.load_ff), bits(&[20.0]));
    // A net that is not asked for has no time.
    let r = p
        .boundary(f.top, &[u3], &[None], &[None], &env.job)
        .unwrap();
    assert_eq!(bits(&r.arrival), bits(&[f64::NAN]));
    assert_eq!(bits(&r.required), bits(&[f64::INFINITY]));
    assert_eq!(bits(&r.load_ff), bits(&[0.0]));
}

#[test]
fn net_slack_and_figures_are_the_hand_values_of_the_gain_regime() {
    let f = fixture();
    let env = env();
    let mut p_t = Timing::new(&f.db, &env).unwrap();
    let p = p_t.gain(&f.db, &env).unwrap();
    let [a, b, clk, n1, n2, q, y] = f.nets;
    // `u1/Y` 871, `u2/Y` 871, `y` 800 - (12 + 54) = 734, `b` 995 - 12 - 100 = 883.
    let s = p.net_slack(&[n1, n2, y, b, a, q, clk], &env.job).unwrap();
    assert_eq!(bits(&s[..4]), bits(&[871.0, 871.0, 734.0, 883.0]));
    let fig = p.figures().unwrap();
    assert_eq!(fig.wns_ps.map(f64::to_bits), Some(734.0f64.to_bits()));
    assert_eq!(fig.violators, 0);
    // The slack of an instance is the least over its output nets.
    let i = p.inst_slack(&[&[n1], &[n1, y], &[]], &env.job).unwrap();
    assert_eq!(bits(&i[..2]), bits(&[871.0, 734.0]));
    assert!(i[2].is_nan());
    assert!(!p.is_constant(n1));
}

/// The delay of the worst path is its arrival at the endpoint less the arrival at its first
/// pin, so it is the same at every clock period. By hand: the worst endpoint is `y` (slack
/// 734), its path starts at the clock pin of `f1` at 0 and arrives at 66. With no output delay
/// on `y` (slack 934) the worst endpoint is `f1/D` (slack 871): its path starts at the port `a`
/// at the input delay 100 and arrives at 124, a delay of 24.
#[test]
fn the_worst_path_delay_is_the_arrival_less_the_start_of_the_path_at_any_period() {
    let env = env();
    let delay = |sdc: &str| {
        let f = fixture_with(sdc);
        let mut t = Timing::new(&f.db, &env).unwrap();
        t.gain(&f.db, &env).unwrap().worst_path_delay_ps().unwrap()
    };
    assert_eq!(delay(SDC), Some(66.0));
    assert_eq!(
        delay(&SDC.replace("-period 1000", "-period 50")),
        Some(66.0)
    );
    let no_output_delay = SDC.replace("set_output_delay 200", "set_output_delay 0");
    assert_ne!(no_output_delay, SDC);
    assert_eq!(delay(&no_output_delay), Some(24.0));
    assert_eq!(
        delay(&no_output_delay.replace("-period 1000", "-period 100")),
        Some(24.0)
    );
}

/// The patch of the tables and the timer after a commit: the view equals a fresh one and
/// neither the tables nor the timer is built again.
#[test]
fn sync_patches_tables_without_rebuild() {
    let mut f = fixture();
    let env = env();
    let mut p_t = Timing::new(&f.db, &env).unwrap();
    let p = p_t.gain(&f.db, &env).unwrap();
    let [_, _, _, n1, _, _, y] = f.nets;
    let before = p.net_slack(&[n1, y], &env.job).unwrap();
    // Move the sink `u2/A` to a new net driven by a new buffer: the rows of `n1` change.
    let mut t = f.db.begin();
    let nb = t.add_net(craft_db::ROOT_SCOPE, "nb", f.top).unwrap();
    leaf(&mut t, f.top, "ub", "BUF", &[("A", n1), ("Y", nb)]);
    let pin = t.design().pins_of(f.insts[1])[0];
    t.connect(pin, Some(nb)).unwrap();
    let _ = t.commit("buffer");
    p.sync(&f.db, &env.job).unwrap();
    assert_eq!(p.table_rebuilds(), 0);
    assert!(p.timer_rebuilds().is_empty(), "{:?}", p.timer_rebuilds());
    let mut fresh_t = Timing::new(&f.db, &env).unwrap();
    let fresh = fresh_t.gain(&f.db, &env).unwrap();
    let live = [n1, nb, y];
    let got = p.net_slack(&live, &env.job).unwrap();
    assert_eq!(bits(&got), bits(&fresh.net_slack(&live, &env.job).unwrap()));
    assert_ne!(
        bits(&got[..1]),
        bits(&before[..1]),
        "the buffer costs delay"
    );
    // A boundary of the new state reads the patched rows: the sinks of `n1` outside the
    // region `u1` are the buffer's input pin now.
    let ask = |t: &mut GainView| {
        t.boundary(
            f.top,
            &[f.insts[0]],
            &[Some(f.nets[0])],
            &[Some(n1)],
            &env.job,
        )
        .unwrap()
    };
    let (a, b) = (ask(&mut *p), ask(&mut *fresh));
    assert_eq!(bits(&a.required), bits(&b.required));
    assert_eq!(bits(&a.load_ff), bits(&b.load_ff));
    assert_eq!(bits(&a.load_ff), bits(&[1.0]), "one buffer pin, 1 fF");
}

/// Two scenarios of one corner and one mode, the first with a hold check only: a late read
/// takes the scenarios with a setup check, so the figures, the slacks and the times equal
/// those of the one-scenario timer, and a violation is counted once.
#[test]
fn late_reads_skip_a_scenario_without_a_setup_check() {
    let tight = |db: &mut Db| {
        // `a` arrives after the clock edge: the endpoint `f1/D` violates by 129 ps.
        let (cmds, _) = sc_io::sdc::read(
            b"set_units -time ps -capacitance fF\nset_input_delay 1100 -clock clk -add_delay [get_ports a]\n",
            "tight.sdc",
        )
        .unwrap();
        let mut t = db.begin();
        t.add_constraints("tight.sdc", "default", cmds).unwrap();
        let _ = t.commit("tight");
    };
    let mut one = fixture();
    tight(&mut one.db);
    let mut two = fixture();
    tight(&mut two.db);
    let corner = two.db.snapshot().design.corners[0].name.clone();
    let scenario = |name: &str, setup: bool| craft_db::ScenarioDef {
        name: name.to_owned(),
        corner: corner.clone(),
        mode: "default".to_owned(),
        setup,
        hold: true,
    };
    let mut t = two.db.begin();
    t.set_scenarios(vec![scenario("hold_only", false), scenario("both", true)])
        .unwrap();
    let _ = t.commit("scenarios");
    let env = env();
    let mut p1_t = Timing::new(&one.db, &env).unwrap();
    let p1 = p1_t.gain(&one.db, &env).unwrap();
    let mut p2_t = Timing::new(&two.db, &env).unwrap();
    let p2 = p2_t.gain(&two.db, &env).unwrap();
    assert_eq!(p2.scenarios(), vec![crate::Scenario(1)]);
    let want = p1.figures().unwrap();
    assert_eq!(want.violators, 1, "the fixture violates once");
    assert!(want.tns_ps < 0.0);
    assert_eq!(p2.figures().unwrap(), want, "a violation is counted once");
    let nets = one.nets;
    let s = p2.net_slack(&nets, &env.job).unwrap();
    assert_eq!(bits(&s), bits(&p1.net_slack(&nets, &env.job).unwrap()));
    let outs: [&[NetId]; 2] = [&[nets[3]], &[nets[3], nets[6]]];
    assert_eq!(
        bits(&p2.inst_slack(&outs, &env.job).unwrap()),
        bits(&p1.inst_slack(&outs, &env.job).unwrap())
    );
    let [a, b, clk, _, n2, q, y] = nets.map(Some);
    let [u1, u2, u3] = one.insts;
    let ask = |p: &mut GainView| {
        p.boundary(one.top, &[u1, u2, u3], &[a, b, clk, q], &[n2, y], &env.job)
            .unwrap()
    };
    let (x, y) = (ask(&mut *p2), ask(&mut *p1));
    assert_eq!(bits(&x.arrival), bits(&y.arrival));
    assert_eq!(bits(&x.required), bits(&y.required));
    assert_eq!(bits(&x.load_ff), bits(&y.load_ff));
}

/// A knob the regime fixes that is given another value is one `APP1439` note of the view,
/// kept after a sync; a knob at the value of the regime, or not given, has none.
#[test]
fn a_given_knob_the_regime_fixes_is_app1439_of_every_view() {
    let mut f = fixture();
    let mut e = env();
    let mut p_t = Timing::new(&f.db, &e).unwrap();
    let p = p_t.gain(&f.db, &e).unwrap();
    assert!(p.notes().iter().all(|n| n.code().as_str() != "APP1439"));
    e.knobs.insert(
        "timing.wire".into(),
        craft_api::knob::KnobValue::Str("none".into()),
    );
    e.knobs.mark_given("timing.wire");
    e.knobs.insert(
        "timing.buffered".into(),
        craft_api::knob::KnobValue::Str("on".into()),
    );
    e.knobs.mark_given("timing.buffered");
    let mut p_t = Timing::new(&f.db, &e).unwrap();
    let p = p_t.gain(&f.db, &e).unwrap();
    let fixes = |p: &GainView| -> Vec<String> {
        p.notes()
            .iter()
            .filter(|n| n.code().as_str() == "APP1439")
            .map(|n| n.message.clone())
            .collect()
    };
    let want = vec![
        "the step times with the model `m1`, which fixes `timing.buffered` at \"off\"; the value `on` given for the step is not used".to_owned(),
    ];
    assert_eq!(fixes(p), want);
    assert_eq!(p.model_notes().len(), 1, "the regime notes alone");
    let mut t = f.db.begin();
    let top = f.top;
    t.add_net(craft_db::ROOT_SCOPE, "extra", top).unwrap();
    let _ = t.commit("edit");
    p.sync(&f.db, &e.job).unwrap();
    assert_eq!(fixes(p), want, "the notes survive a sync");
}

/// A root net that an instance of another module reads leaves the module: the sinks behind
/// the instance, in the flat net, count for its required time and load. `top` holds `u1 =
/// INV(a)` and the instance `s` of `sub`, which holds `g = INV(i)` and drives `y`; `n1` is read
/// by `s` only, so without the module-instance rule it has no sink.
#[test]
fn a_root_net_read_by_a_module_instance_has_the_sinks_behind_it() {
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(libs()).unwrap();
    let top = t.add_module("top");
    t.set_top(Some(top)).unwrap();
    let sub = t.add_module("sub");
    let port = |t: &mut Txn<'_>, m: ModuleId, name: &str, dir: PortDir| {
        let n = t.add_net(craft_db::ROOT_SCOPE, name, m).unwrap();
        let p = t.add_port(m, name, None, dir).unwrap();
        t.connect_port(p, Some(n)).unwrap();
        n
    };
    let i = port(&mut t, sub, "i", PortDir::Input);
    let o = port(&mut t, sub, "o", PortDir::Output);
    leaf(&mut t, sub, "g", "INV", &[("A", i), ("Y", o)]);
    let a = port(&mut t, top, "a", PortDir::Input);
    port(&mut t, top, "b", PortDir::Input);
    port(&mut t, top, "clk", PortDir::Input);
    let y = port(&mut t, top, "y", PortDir::Output);
    let n1 = t.add_net(craft_db::ROOT_SCOPE, "n1", top).unwrap();
    let u1 = leaf(&mut t, top, "u1", "INV", &[("A", a), ("Y", n1)]);
    let s = t
        .add_inst(craft_db::ROOT_SCOPE, "s", top, MasterRef::Module(sub))
        .unwrap();
    for (pin, net) in [("i", n1), ("o", y)] {
        let q = t.add_pin(s, pin).unwrap();
        t.connect(q, Some(net)).unwrap();
    }
    let (cmds, _) = sc_io::sdc::read(SDC.as_bytes(), "t.sdc").unwrap();
    t.add_constraints("t.sdc", "default", cmds).unwrap();
    let _ = t.commit("design");
    let env = env();
    let mut p_t = Timing::new(&db, &env).unwrap();
    let p = p_t.gain(&db, &env).unwrap();
    let r = p
        .boundary(top, &[u1], &[Some(a)], &[Some(n1)], &env.job)
        .unwrap();
    // The sink is `g/A` (1 fF) behind the instance; `g` drives the 20 fF of `y` in the tree
    // regime (54 ps), and `y` is required at 1000 - 200.
    assert_eq!(bits(&r.load_ff), bits(&[1.0]));
    assert_eq!(bits(&r.required), bits(&[746.0]));
}

#[test]
fn a_net_the_timer_lacks_is_tim0824() {
    let f = fixture();
    let env = env();
    let mut p_t = Timing::new(&f.db, &env).unwrap();
    let p = p_t.gain(&f.db, &env).unwrap();
    let e = p
        .boundary(f.top, &[], &[Some(NetId::new(999))], &[], &env.job)
        .unwrap_err();
    assert_eq!(e.code().as_str(), "TIM0824", "{e:?}");
}

#[test]
fn values_are_bit_identical_at_1_8_and_16_threads() {
    let f = fixture();
    let env = env();
    let all = f.nets;
    let run = |threads| {
        craft_kernel::run_at(threads, || {
            let mut p_t = Timing::new(&f.db, &env).unwrap();
            let p = p_t.gain(&f.db, &env).unwrap();
            let s = bits(&p.net_slack(&all, &env.job).unwrap());
            (s, p.figures().unwrap())
        })
    };
    let one = run(1);
    assert_eq!(one, run(8));
    assert_eq!(one, run(16));
}

/// A trial overlay with `u1` placed: the one cell of the fixture that has a position.
fn overlay_of(f: &Fixture) -> craft_db::PlacementOverlay {
    use craft_core::geom::Rect;
    let snap = f.db.snapshot();
    let die = Rect::new(Point { x: 0, y: 0 }, Point { x: 1000, y: 1000 });
    let mut o = craft_db::PlacementOverlay::new(
        die,
        die,
        Vec::new(),
        Vec::new(),
        usize::try_from(snap.design.insts.len()).unwrap(),
        snap.design.generation,
    );
    o.place(
        f.insts[0],
        Point { x: 10, y: 10 },
        craft_core::geom::Orient::N,
    );
    o
}

#[test]
fn regime_follows_the_positions_read() {
    use crate::{Regime, regime};
    let f = fixture();
    let snap = f.db.snapshot();
    // No cell has a position at the committed placement: the gain regime.
    let committed = craft_db::DesignPlacement::of(f.db.id(), &snap);
    assert_eq!(regime(&snap.design, &committed), Regime::Gain);
    // A trial overlay with one placed cell: the placed regime.
    assert_eq!(regime(&snap.design, &overlay_of(&f)), Regime::Placed);
}

fn rules() -> crate::Rules {
    crate::Rules {
        fanout_fallback: None,
        margin: crate::drc::LimitMargin::of_percent(0.0, 0.0),
    }
}

/// A value holds the state of the last read: a placed read after a gain read builds the placed
/// view (one timer), the next placed read syncs it, and a gain read builds the gain view again.
#[test]
fn a_view_read_in_the_other_state_is_built_again() {
    let f = fixture();
    let env = env();
    let overlay = overlay_of(&f);
    let mut t = Timing::new(&f.db, &env).unwrap();
    t.gain(&f.db, &env).unwrap();
    assert!(matches!(t.state, State::Gain(_)));
    assert_eq!(
        t.placed(&f.db, &overlay, rules(), &env.job)
            .unwrap()
            .0
            .built,
        1
    );
    assert!(matches!(t.state, State::Placed(_)));
    assert_eq!(
        t.placed(&f.db, &overlay, rules(), &env.job)
            .unwrap()
            .0
            .built,
        1
    );
    t.gain(&f.db, &env).unwrap();
    assert!(matches!(t.state, State::Gain(_)));
}

/// A gain value is not served to the next step: the manager builds it again, so the notes of the
/// step are those of its env.
#[test]
fn a_gain_value_is_not_reused_across_a_step() {
    use craft_kernel::Analyses;
    let f = fixture();
    let (mut an, mut env) = (Analyses::new(), env());
    let key = crate::TimingKey::of(&env).unwrap();
    let mut l = an
        .lease::<Timing>(&f.db, &mut env, (), key.clone())
        .unwrap();
    let notes = l.gain(&f.db, &env).unwrap().notes().to_vec();
    assert!(notes.iter().all(|n| n.code().as_str() != "APP1439"));
    an.give_back(&f.db, l);
    an.end_of_step(&f.db, &|n| n == "timing");
    // The next step gives `timing.buffered` a value the gain regime does not use; it is no part
    // of the key.
    env.knobs.insert(
        "timing.buffered".into(),
        craft_api::knob::KnobValue::Str("on".into()),
    );
    env.knobs.mark_given("timing.buffered");
    an.begin_step(&f.db);
    let mut l = an.lease::<Timing>(&f.db, &mut env, (), key).unwrap();
    let notes = l.gain(&f.db, &env).unwrap().notes().to_vec();
    assert!(
        notes.iter().any(|n| n.code().as_str() == "APP1439"),
        "{notes:?}"
    );
}

/// A rules read of a netlist with no position (the pass `logical_trees`) is of the placed setup: the
/// delays come from the tables, never from the gain model, which times a net above the gain
/// target as an ideal tree and so hides the overload the check looks for. `u3` drives the 20 fF
/// of `y`: the worst slack is 734 ps in the gain model (see the head of the file) and 738 ps
/// with the tables.
#[test]
fn a_rules_read_on_an_unplaced_netlist_times_with_the_tables_not_the_gain_model() {
    use crate::{El, Scenario};
    let f = fixture();
    let env = env();
    let snap = f.db.snapshot();
    let at = craft_db::DesignPlacement::of(f.db.id(), &snap);
    let wns = |t: &mut crate::Timer| {
        let guard = t.timing_ready(Scenario(0)).unwrap();
        guard.ready().wns_tns(El::Late).0
    };
    let mut gain = Timing::new(&f.db, &env).unwrap();
    assert_eq!(
        wns(gain.gain(&f.db, &env).unwrap().timer_mut()),
        Some(734.0)
    );
    let mut t = Timing::new(&f.db, &env).unwrap();
    let (p, _) = t.placed(&f.db, &at, rules(), &env.job).unwrap();
    assert_eq!(wns(p.timer()), Some(738.0));
}

/// The region reads of the placed view are those of the timer of the repair commands, not of
/// the gain model: on the netlist with no position (no wire) the output `y` has the slack 738
/// of the tables (734 under the gain model), the leaf `n1` of the region `u2` arrives at its
/// pin at 112, and the root `n2` has the required time and the pin of the flop.
#[test]
fn the_placed_view_gives_the_region_reads_of_the_placed_timer() {
    use crate::RegionTimer as _;
    let f = fixture();
    let env = env();
    let mut t = Timing::new(&f.db, &env).unwrap();
    let (mut p, _) = crate::PlacedRegions::new(&mut t, &f.db, rules(), &env.job).unwrap();
    let [_, b, _, n1, n2, q, y] = f.nets;
    let [_, u2, u3] = f.insts;
    let slack = p.inst_slack(&[&[y], &[n2]], &env.job).unwrap();
    assert_eq!(bits(&slack), bits(&[738.0, 871.0]));
    let r = p
        .boundary(f.top, &[u2], &[Some(n1), Some(b)], &[Some(n2)], &env.job)
        .unwrap();
    assert_eq!(bits(&r.arrival), bits(&[112.0, 100.0]));
    assert_eq!(bits(&r.required), bits(&[995.0]));
    assert_eq!(bits(&r.load_ff), bits(&[1.0]));
    let r = p
        .boundary(f.top, &[u3], &[Some(q)], &[Some(y)], &env.job)
        .unwrap();
    assert_eq!(bits(&r.arrival), bits(&[12.0]));
    assert_eq!(bits(&r.required), bits(&[800.0]));
    assert_eq!(bits(&r.load_ff), bits(&[20.0]));
    assert!(!p.is_constant(n2));
    assert_eq!(p.figures().unwrap().wns_ps, Some(738.0));
    assert!(!p.on_clock_network(u3).unwrap());
}

/// The late times of a vertex by hand, on the placed timer of the fixture: `u2/A` arrives at
/// 112 and `u2/B` at 100, and both are required at 995 less the 12 of `u2`. Over the whole
/// graph the two times agree with the slack: an edge with both has `required - arrival` at or
/// below its slack (equal at a vertex with one tag), and a vertex with no slack has an edge
/// with no arrival (`-inf`) or no required time (`+inf`).
#[test]
fn the_late_times_of_a_vertex_are_its_latest_arrival_and_its_earliest_required_time() {
    use crate::types::{El, Scenario, VertexId};
    let f = fixture();
    let env = env();
    let mut t = Timing::new(&f.db, &env).unwrap();
    let snap = f.db.snapshot();
    let at = craft_db::DesignPlacement::of(f.db.id(), &snap);
    let (view, _) = t.placed(&f.db, &at, rules(), &env.job).unwrap();
    let guard = view.timer().timing_ready(Scenario(0)).unwrap();
    let tr = guard.ready();
    let tm = tr.timer();
    let pins = snap.design.pins_of(f.insts[1]);
    let pin_named = |name: &str| {
        let m = snap.design.libs.as_ref().unwrap().master(
            match *snap.design.insts.master.get(f.insts[1].raw()) {
                MasterRef::LibCell(c) => c,
                MasterRef::Module(_) => unreachable!(),
            },
        );
        let k = m.pins.iter().position(|p| p.name == name).unwrap();
        pins.iter()
            .copied()
            .find(|&q| {
                tm.pin_vertex(q)
                    .is_some_and(|v| usize::from(tm.vertex_info(v).pin) == k)
            })
            .and_then(|q| tm.pin_vertex(q))
            .unwrap()
    };
    let (arr_a, req_a) = tr.late_times(pin_named("A"));
    let (arr_b, req_b) = tr.late_times(pin_named("B"));
    let (arr_y, req_y) = tr.late_times(pin_named("Y"));
    assert_eq!(bits(&arr_a), bits(&[112.0, 112.0]));
    assert_eq!(bits(&arr_b), bits(&[100.0, 100.0]));
    assert_eq!(bits(&req_a), bits(&[983.0, 983.0]));
    assert_eq!(bits(&req_b), bits(&[983.0, 983.0]));
    assert_eq!(bits(&arr_y), bits(&[124.0, 124.0]));
    assert_eq!(bits(&req_y), bits(&[995.0, 995.0]));
    let mut with_slack = 0;
    let mut without = 0;
    for x in 0..tm.graph().vertices() {
        let v = VertexId(u32::try_from(x).unwrap());
        let (arr, req) = tr.late_times(v);
        if let Some(s) = tr.slack(v, El::Late) {
            with_slack += 1;
            for rf in 0..2 {
                if s[rf].is_finite() {
                    assert!(arr[rf].is_finite() && req[rf].is_finite(), "vertex {x}");
                    assert!(req[rf] - arr[rf] <= s[rf], "vertex {x}");
                }
            }
        } else {
            without += 1;
            for rf in 0..2 {
                assert!(
                    arr[rf] == f64::NEG_INFINITY || req[rf] == f64::INFINITY,
                    "vertex {x}: {arr:?} {req:?}"
                );
            }
        }
    }
    // The clock pin and the clock port have no late slack; the data pins have one.
    assert!(with_slack >= 8 && without >= 1, "{with_slack} {without}");
}

/// The timer of the repair steps as a value of the analysis manager, on the small sky130 design
/// of `incr::tests` (needs `SC_SKY130_HD`).
mod placed_reads {
    #![allow(clippy::unwrap_used, reason = "test code")]
    use craft_core::id::LibCellId;
    use craft_db::{Db, DesignPlacement, MasterRef};
    use craft_kernel::{Analyses, Env};

    use crate::drc::LimitMargin;
    use crate::incr::SKIP_DIRTY_NET;
    use crate::incr::edit::tests::{PINS, inst, slacks, timer};
    use crate::incr::tests::{chain, common};
    use crate::{Rules, Timing, TimingKey, WireKnobs};

    fn cell(name: &str) -> LibCellId {
        common::sky130()
            .cell(&format!("sky130_fd_sc_hd__{name}"))
            .unwrap()
    }

    /// Commits the resize of the instance `i` to the cell `to`.
    fn resize(db: &mut Db, i: &str, to: &str) {
        let inst = inst(db, i);
        let mut x = db.begin();
        x.set_master(inst, MasterRef::LibCell(cell(to))).unwrap();
        let _ = x.commit("resize");
    }

    /// What a command that leases the timer reads: the slacks of the named pins, once the request
    /// has served the value.
    fn read(an: &mut Analyses, env: &mut Env, db: &Db) -> Vec<u64> {
        let key = TimingKey {
            tk: crate::timer::tests::knobs(),
            wk: WireKnobs::default(),
            bound: 11,
            per_call: false,
            self_check: false,
            unit: None,
        };
        let rules = Rules {
            fanout_fallback: None,
            margin: LimitMargin::of_percent(0.0, 0.0),
        };
        let mut l = an.lease::<Timing>(db, env, (), key).unwrap();
        let snap = db.snapshot();
        let at = DesignPlacement::of(db.id(), &snap);
        let out = {
            let (p, _) = l.placed(db, &at, rules, &env.job).unwrap();
            let t = p.timer();
            t.update(&Timing::meter(&env.job)).unwrap();
            slacks(t, &PINS)
        };
        an.give_back(db, l);
        out
    }

    /// A kept timer synced through the manager reads what a fresh timer reads; the same sync that
    /// leaves one dirty net out reads another value for some net. So the comparison with a fresh
    /// build is the one that catches a sync that misses a net.
    #[test]
    fn a_sync_that_skips_one_dirty_net_differs_from_a_fresh_timer() {
        let mut differs = Vec::new();
        for skip in [None, Some(0), Some(1), Some(2)] {
            let (mut db, _) = chain();
            let (mut an, mut env) = (Analyses::new(), Env::default());
            read(&mut an, &mut env, &db);
            an.end_of_step(&db, &|n| n == "timing");
            // A resize changes the load of the nets of the pins of the cell.
            resize(&mut db, "g3", "inv_4");
            resize(&mut db, "g1", "inv_2");
            an.begin_step(&db);
            SKIP_DIRTY_NET.with(|s| s.set(skip));
            let got = read(&mut an, &mut env, &db);
            SKIP_DIRTY_NET.with(|s| s.set(None));
            let want = slacks(&mut timer(&db, &crate::timer::tests::knobs()), &PINS);
            match skip {
                None => assert!(got == want, "the unmutated sync differs from a fresh timer"),
                Some(k) => differs.push((k, got != want)),
            }
        }
        assert!(
            differs.iter().any(|d| d.1),
            "no skipped net changed a value: {differs:?}"
        );
    }

    /// The codes of the notes that the first `placed` call of a holder gets.
    fn notes_of_a_holder(an: &mut Analyses, env: &mut Env, db: &Db) -> Vec<String> {
        let key = TimingKey {
            tk: crate::timer::tests::knobs(),
            wk: WireKnobs::default(),
            bound: 11,
            per_call: false,
            self_check: false,
            unit: None,
        };
        let rules = Rules {
            fanout_fallback: None,
            margin: LimitMargin::of_percent(0.0, 0.0),
        };
        let mut l = an.lease::<Timing>(db, env, (), key).unwrap();
        let snap = db.snapshot();
        let at = DesignPlacement::of(db.id(), &snap);
        let (_, notes) = l.placed(db, &at, rules, &env.job).unwrap();
        let codes = notes.iter().map(|n| n.code().as_str().to_owned()).collect();
        an.give_back(db, l);
        codes
    }

    /// The notes of the placed timer are raised once per step: by the holder that builds it,
    /// or by the first holder of a step that got the timer from the step before. A second
    /// holder of the same step (the next pass of one command) gets none, so a command with
    /// several passes does not repeat them (the notes of the values come again only when an
    /// edit changed them). Mutation: set `notes_due` when a lease comes back
    /// (`Analysis::settle`) and the second holder of each step gets the notes again.
    #[test]
    fn the_notes_of_a_kept_timer_are_raised_once_per_step() {
        let (db, _) = chain();
        let (mut an, mut env) = (Analyses::new(), Env::default());
        let built = notes_of_a_holder(&mut an, &mut env, &db);
        assert!(!built.is_empty(), "the build of the chain raises notes");
        let second = notes_of_a_holder(&mut an, &mut env, &db);
        assert_eq!(second, Vec::<String>::new(), "second holder of the step");
        an.end_of_step(&db, &|n| n == "timing");
        an.begin_step(&db);
        let next = notes_of_a_holder(&mut an, &mut env, &db);
        assert_eq!(next, built, "first holder of the next step");
        let again = notes_of_a_holder(&mut an, &mut env, &db);
        assert_eq!(
            again,
            Vec::<String>::new(),
            "second holder of the next step"
        );
        let stats = an.stats();
        let timing = stats.iter().find(|(n, _)| *n == "timing").unwrap().1;
        assert_eq!(timing.builds, 1, "the timer is built once: {timing:?}");
    }

    /// `run.self_check` reaches the timer through the key of the analysis: with it on, the end of
    /// the step checks the resolutions that edits kept against one global resolution and fails
    /// on a difference (`TIM0609`); with it off, the same kept resolution is not checked. (A
    /// fault of the log makes an edit keep what it should not.)
    #[test]
    fn run_self_check_reaches_the_timer_and_fails_the_step_on_a_kept_resolution_that_differs() {
        use crate::cons::fault::{Fault, set};
        use crate::incr::edit::tests::{add_sdc_rows, insert_buffer};

        let step = |on: bool| -> Vec<String> {
            let (mut db, _) = chain();
            add_sdc_rows(
                &mut db,
                "set_false_path -through [get_cells -filter \"full_name =~ y*\" *]\n",
                &["y*", "get_cells*"],
            );
            let mut an = Analyses::new();
            let mut env = super::env();
            env.knobs.insert(
                "run.self_check".to_owned(),
                craft_api::knob::KnobValue::Bool(on),
            );
            // The fixture has no port locations, so it is timed without wires.
            env.knobs.insert(
                "timing.wire".into(),
                craft_api::knob::KnobValue::Str("none".into()),
            );
            env.knobs.mark_given("timing.wire");
            let key = TimingKey::of(&env).unwrap();
            assert_eq!(key.self_check, on);
            let rules = Rules {
                fanout_fallback: None,
                margin: LimitMargin::of_percent(0.0, 0.0),
            };
            let read = |an: &mut Analyses, env: &mut Env, db: &Db| {
                let mut l = an.lease::<Timing>(db, env, (), key.clone()).unwrap();
                let snap = db.snapshot();
                let at = DesignPlacement::of(db.id(), &snap);
                l.placed(db, &at, rules, &env.job).unwrap();
                an.give_back(db, l);
            };
            read(&mut an, &mut env, &db);
            // The fault keeps the resolution after a cell the pattern `y*` names comes.
            let _fault = set(Fault::GuardFalse);
            insert_buffer(&mut db, "y1", &[("g3", "A")]);
            an.begin_step(&db);
            read(&mut an, &mut env, &db);
            an.finish_step(&db, &mut env)
                .iter()
                .map(|d| d.code().as_str().to_owned())
                .collect()
        };
        assert_eq!(step(true), ["TIM0609"]);
        assert_eq!(step(false), Vec::<String>::new());
    }

    /// A step that patched a resolution is checked in full at its end (`run.self_check`): the
    /// values of the patched timer against a fresh build. A patch that leaves a value stale (the
    /// rule that marks the endpoints of a `-to` list is off) fails the step with `TIM0601`; the
    /// same patch with the rule on, or with the knob off, gives no diagnostic. The last read of
    /// the step may leave work pending (a second edit that `placed` synced and nobody read, the
    /// partial mode): the check brings the timer up to date first, so it never finds a value
    /// stale that the next reader would have computed.
    #[test]
    fn run_self_check_fails_the_step_on_a_patched_resolution_with_wrong_values() {
        use crate::cons::fault::{Fault, set};
        use crate::incr::patch_tests::{CELLS_OF_G5, false_path, fixture, join_input_net};

        #[derive(Clone, Copy)]
        enum Last {
            Placed,
            /// A second edit after the one that patched, synced by `placed` on the same lease
            /// and not read: its marks stay pending.
            SecondEdit,
            /// The partial mode with the required times pending.
            Partial,
        }
        let step = |on: bool, fault: Option<Fault>, last: Last| -> Vec<String> {
            let mut db = fixture();
            crate::incr::edit::tests::add_sdc_rows(&mut db, &false_path(CELLS_OF_G5, "-to"), &[]);
            let mut an = Analyses::new();
            let mut env = super::env();
            env.knobs.insert(
                "run.self_check".to_owned(),
                craft_api::knob::KnobValue::Bool(on),
            );
            env.knobs.insert(
                "timing.wire".into(),
                craft_api::knob::KnobValue::Str("none".into()),
            );
            env.knobs.mark_given("timing.wire");
            let key = TimingKey::of(&env).unwrap();
            let rules = Rules {
                fanout_fallback: None,
                margin: LimitMargin::of_percent(0.0, 0.0),
            };
            let mut l = an.lease::<Timing>(&db, &mut env, (), key.clone()).unwrap();
            let snap = db.snapshot();
            l.placed(&db, &DesignPlacement::of(db.id(), &snap), rules, &env.job)
                .unwrap();
            an.give_back(&db, l);
            let _fault = fault.map(set);
            join_input_net(&mut db);
            an.begin_step(&db);
            let mut l = an.lease::<Timing>(&db, &mut env, (), key.clone()).unwrap();
            for edit in 0..2 {
                if edit == 1 {
                    if !matches!(last, Last::SecondEdit) {
                        break;
                    }
                    crate::incr::edit::tests::insert_buffer(&mut db, "b2", &[("g2", "A")]);
                }
                let snap = db.snapshot();
                let at = DesignPlacement::of(db.id(), &snap);
                let (p, _) = l.placed(&db, &at, rules, &env.job).unwrap();
                if matches!(last, Last::Partial) {
                    p.timer()
                        .bring_partial(&[], &[], 0, u32::MAX, &env.job)
                        .unwrap();
                }
            }
            an.give_back(&db, l);
            an.finish_step(&db, &mut env)
                .iter()
                .map(|d| d.code().as_str().to_owned())
                .collect()
        };
        for last in [Last::Placed, Last::SecondEdit, Last::Partial] {
            assert_eq!(step(true, None, last), Vec::<String>::new());
        }
        assert_eq!(
            step(true, Some(Fault::PatchToUnmarked), Last::Placed),
            ["TIM0601"]
        );
        assert_eq!(
            step(false, Some(Fault::PatchToUnmarked), Last::Placed),
            Vec::<String>::new()
        );
    }
}
