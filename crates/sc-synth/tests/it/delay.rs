//! The delay cover (`cover_timed`): arrivals computed by hand from the cell lines, exact in
//! femtoseconds, on hand-made libraries whose cells have fitted lines `p + g*h`; the fanout
//! term; required times kept by the area-recovery passes; relaxed outputs.

#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    clippy::cast_possible_truncation,
    reason = "tests; a, b, c, d are circuit inputs"
)]

use std::sync::Arc;

use sc_bit::{BModuleId, BitIr, Lit};
use sc_core::geom::Point;
use sc_core::id::{FootprintId, LibCellId};
use sc_db::library::{
    ArcKind, DelayKind, Fit, FittedDelay, FnVar, Footprint, Function, Library, Master, MasterClass,
    MasterPin, Nldm, PinDirection, PinUse, Sense, Symmetry, TimingArc,
};
use sc_db::{LibSet, LoadedLib};
use sc_synth::codes::{SYN0411, SYN0413};
use sc_synth::timing::NoWire;
use sc_synth::{
    CellGain, CellLine, Cover, CutRank, CutTimes, DelayInputs, DontUse, FS_INF, Fs, MatchDelay,
    MatchLib, ModuleTimes, Relax, cover, cover_timed, enumerate_priced, enumerate_timed,
};

// ---- a library of cells with lines ------------------------------------------------------------

fn fit(p: f64, g: f64) -> Fit {
    Fit {
        a_ps: p,
        b_ps: g,
        c: 0.0,
        e_ps: 0.0,
        rms_ps: 0.0,
        max_ps: 0.0,
        samples: 0,
        clamped: 0,
        slew_lo_ps: 0.0,
        slew_hi_ps: 0.0,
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

/// A cell with inputs `A`, `B`, ... of capacitance `cap` and output `Y` of function `bits`;
/// the arc from input `i` has the line `lines[i]` (parasitic, effort) on both edges.
fn comb(name: &str, area: f64, k: u8, bits: u64, cap: f64, lines: &[(f64, f64)]) -> Master {
    let mut pins: Vec<MasterPin> = (0..k)
        .map(|i| {
            pin(
                &char::from(b'A' + i).to_string(),
                PinDirection::Input,
                cap,
                None,
            )
        })
        .collect();
    let vars = (0..u16::from(k)).map(FnVar::Pin).collect();
    pins.push(pin(
        "Y",
        PinDirection::Output,
        0.0,
        Some(Function::TruthTable { vars, bits }),
    ));
    let arcs = (0..u16::from(k))
        .map(|i| {
            let (p, g) = lines[usize::from(i)];
            TimingArc {
                from: i,
                to: u16::from(k),
                kind: ArcKind::Combinational,
                sense: Sense::Non,
                when: None,
                tables: Arc::new(Nldm::default()),
                fit: Some(Arc::new(FittedDelay {
                    rise: Some(fit(p, g)),
                    fall: Some(fit(p, g)),
                    rise_slew: None,
                    fall_slew: None,
                })),
                sdf: None,
            }
        })
        .collect();
    Master {
        fixed_mask: false,
        mask_shift: Vec::new(),
        name: name.into(),
        class: MasterClass::Core,
        size: Point { x: 1, y: 1 },
        site: None,
        symmetry: Symmetry::default(),
        area_um2: Some(area),
        dont_use: false,
        special: Vec::new(),
        has_liberty: true,
        liberty_footprint: None,
        vt_class: None,
        estimated: false,
        buses: Vec::new(),
        pins,
        obstructions: Vec::new(),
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

fn libset(mut masters: Vec<Master>) -> LibSet {
    masters.sort_by(|a, b| a.name.cmp(&b.name));
    let members = (0..masters.len())
        .map(|i| LibCellId::new(u32::try_from(i).unwrap()))
        .collect();
    let library = Library {
        fixed_mask: false,
        mask_shift: Vec::new(),
        route: sc_db::library::RouteRules::default(),
        name: "built".into(),
        dbu_per_micron: 1000,
        manufacturing_grid: 5,
        delay: DelayKind::Liberty,
        ref_slew: None,
        thresholds: sc_db::library::Thresholds::default(),
        design_rules: sc_db::library::DesignRules::default(),
        wire_loads: sc_db::library::WireLoads::default(),
        nom_voltage_v: None,
        operating_conditions: Vec::new(),
        default_operating_conditions: None,
        source_units: None,
        inputs: Vec::new(),
        layers: Vec::new(),
        sites: Vec::new(),
        masters,
        families: Vec::new(),
        footprints: vec![Footprint { members }],
    };
    LibSet::from_libraries(
        "tt",
        vec![LoadedLib {
            path: "built.sclib".into(),
            digest: [0; 32],
            library: Arc::new(library),
        }],
    )
    .unwrap()
}

const AND2: u64 = 0b1000;
const AND4: u64 = 0x8000;
const INV: u64 = 0b01;
const BUF: u64 = 0b10;

/// At gain 4: INV 25 ps, AND2 30 ps on both pins (10 + 5 * 4), AND4 90 ps (10 + 20 * 4),
/// BUF 25 ps. AND4 is cheaper than three AND2 and slower than two levels of them.
fn lib_and4(cap: f64) -> LibSet {
    libset(vec![
        comb("INV", 1.0, 1, INV, cap, &[(5.0, 5.0)]),
        comb("BUF", 1.0, 1, BUF, cap, &[(5.0, 5.0)]),
        comb("AND2", 2.0, 2, AND2, cap, &[(10.0, 5.0); 2]),
        comb("AND4", 3.0, 4, AND4, cap, &[(10.0, 20.0); 4]),
    ])
}

fn ps(x: i64) -> Fs {
    x * 1000
}

fn timed(
    ir: &BitIr,
    m: BModuleId,
    libs: &LibSet,
    times: &ModuleTimes,
    fanout_term: bool,
) -> Result<Cover, sc_api::diag::Diagnostic> {
    timed_caps(ir, m, libs, times, fanout_term, None)
}

/// [`timed`] with the capacitance of the sink of each demand of `comb_cut`.
fn timed_caps(
    ir: &BitIr,
    m: BModuleId,
    libs: &LibSet,
    times: &ModuleTimes,
    fanout_term: bool,
    sink_caps: Option<&[f64]>,
) -> Result<Cover, sc_api::diag::Diagnostic> {
    let lib = MatchLib::new(libs, &DontUse::none()).unwrap();
    let model = CellLine::new(libs, &lib, 4.0, fanout_term);
    let cuts = enumerate_priced(ir, m, 6, 8, &lib);
    let demands: Vec<Lit> = sc_check::comb_cut(ir, m)
        .outputs
        .iter()
        .map(|o| o.1)
        .collect();
    let t = DelayInputs {
        model: &model,
        wire: &NoWire,
        times,
        sink_caps,
        relax: Relax::PerOutput,
    };
    cover_timed(ir, m, &cuts, &lib, 2, &demands, &t)
}

fn names(libs: &LibSet, c: &Cover) -> Vec<String> {
    let mut v: Vec<String> = c
        .gates
        .iter()
        .map(|g| libs.master(g.cell).name.clone())
        .collect();
    v.sort();
    v
}

/// `o = (a & b) & (c & d)`.
fn and4_tree() -> (BitIr, BModuleId, [Lit; 4], Lit) {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let i = [0, 1, 2, 3].map(|k| ir.add_input(m, "i", k).unwrap());
    let ab = ir.and(m, i[0], i[1], None).unwrap();
    let cd = ir.and(m, i[2], i[3], None).unwrap();
    let o = ir.and(m, ab, cd, None).unwrap();
    ir.add_output(m, "o", 0, o).unwrap();
    (ir, m, i, o)
}

fn required(o: Lit, r: Fs) -> ModuleTimes {
    ModuleTimes {
        inputs: Vec::new(),
        outputs: vec![(o, r)],
        missing: 0,
        loads: Vec::new(),
    }
}

// ---- tests ------------------------------------------------------------------------------------

#[test]
fn the_cell_line_is_exact_per_pin_in_femtoseconds() {
    let libs = lib_and4(0.0);
    let lib = MatchLib::new(&libs, &DontUse::none()).unwrap();
    let model = CellLine::new(&libs, &lib, 4.0, true);
    let cell = |n: &str| {
        (0..libs.cell_count())
            .map(LibCellId::new)
            .find(|c| libs.master(*c).name == n)
            .unwrap()
    };
    assert_eq!(model.pin_delay(cell("AND2"), 1, 0.0), Some(ps(30)));
    assert_eq!(model.pin_delay(cell("AND4"), 3, 0.0), Some(ps(90)));
    assert_eq!(model.pin_delay(cell("INV"), 0, 0.0), Some(ps(25)));
    // The output pin has no arc.
    assert_eq!(model.pin_delay(cell("AND2"), 2, 0.0), None);
    assert_eq!(model.stage(), ps(25));
}

#[test]
fn the_reference_buffer_is_a_buffer_not_the_smaller_inverter() {
    // The NPN class of a buffer holds the inverter. INV is smaller (area 0.5) and faster
    // (10 + 2 * 4 = 18 ps) than BUF (25 ps): the stage must still be BUF's.
    let libs = libset(vec![
        comb("INV", 0.5, 1, INV, 1.0, &[(10.0, 2.0)]),
        comb("BUF", 1.0, 1, BUF, 1.0, &[(5.0, 5.0)]),
        comb("AND2", 2.0, 2, AND2, 1.0, &[(10.0, 5.0); 2]),
    ]);
    let lib = MatchLib::new(&libs, &DontUse::none()).unwrap();
    assert_eq!(CellLine::new(&libs, &lib, 4.0, true).stage(), ps(25));
    // Without a buffer, two inverters a stage.
    let libs = libset(vec![
        comb("INV", 0.5, 1, INV, 1.0, &[(10.0, 2.0)]),
        comb("AND2", 2.0, 2, AND2, 1.0, &[(10.0, 5.0); 2]),
    ]);
    let lib = MatchLib::new(&libs, &DontUse::none()).unwrap();
    assert_eq!(CellLine::new(&libs, &lib, 4.0, true).stage(), ps(36));
}

#[test]
fn a_cell_without_a_delay_is_syn0413_where_the_area_cover_works() {
    // AND2 has no arc on pin B: the delay cover has no candidate for `a & b`.
    let mut and2 = comb("AND2", 2.0, 2, AND2, 0.0, &[(10.0, 5.0); 2]);
    and2.arcs.truncate(1);
    let libs = libset(vec![comb("INV", 1.0, 1, INV, 0.0, &[(5.0, 5.0)]), and2]);
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let x = ir.and(m, a, b, None).unwrap();
    ir.add_output(m, "o", 0, x).unwrap();
    let e = timed(&ir, m, &libs, &ModuleTimes::default(), true).unwrap_err();
    assert_eq!(e.code(), SYN0413);
    assert!(e.message.contains("1 of the cells"), "{}", e.message);
}

#[test]
fn unconstrained_the_area_passes_keep_the_area_cover() {
    let (ir, m, _, o) = and4_tree();
    let libs = lib_and4(0.0);
    let run = timed(&ir, m, &libs, &ModuleTimes::default(), true).unwrap();
    let t = run.timing.as_ref().unwrap();
    // Pass D: two levels of AND2.
    assert_eq!(t.worst[0], ps(60));
    // Recovery with an infinite required time: the AND4, as the area cover.
    assert_eq!(names(&libs, &run), ["AND4"]);
    assert_eq!(t.arrival, [(o, ps(90))]);
    assert_eq!(t.required, [(o, FS_INF)]);
    let lib = MatchLib::new(&libs, &DontUse::none()).unwrap();
    let area = cover(&ir, m, &enumerate_priced(&ir, m, 6, 8, &lib), &lib).unwrap();
    assert_eq!(run.gates, area.gates);
}

#[test]
fn a_required_time_keeps_the_fast_tree_through_recovery() {
    let (ir, m, _, o) = and4_tree();
    let libs = lib_and4(0.0);
    let run = timed(&ir, m, &libs, &required(o, ps(60)), true).unwrap();
    let t = run.timing.as_ref().unwrap();
    assert_eq!(names(&libs, &run), ["AND2", "AND2", "AND2"]);
    assert_eq!(t.arrival, [(o, ps(60))]);
    assert_eq!(t.relaxed, 0);
    assert_eq!(t.worst, [ps(60), ps(60), ps(60), ps(60)]);
    assert_eq!(run.area, 6.0);
    // Between the two, at 90 ps, the AND4 fits again.
    let run = timed(&ir, m, &libs, &required(o, ps(90)), true).unwrap();
    assert_eq!(names(&libs, &run), ["AND4"]);
}

#[test]
fn an_output_that_pass_d_cannot_meet_is_relaxed_to_its_arrival() {
    let (ir, m, _, o) = and4_tree();
    let libs = lib_and4(0.0);
    let run = timed(&ir, m, &libs, &required(o, ps(50)), true).unwrap();
    let t = run.timing.as_ref().unwrap();
    assert_eq!(t.relaxed, 1);
    assert_eq!(t.required, [(o, ps(60))]);
    assert_eq!(t.arrival, [(o, ps(60))]);
    assert_eq!(names(&libs, &run), ["AND2", "AND2", "AND2"]);
}

/// Two outputs: `o = (a & b) & (c & d)` and `p = a & b`. Pass D arrives at 60 ps and 30 ps.
fn tree_and_pair() -> (BitIr, BModuleId, Lit, Lit) {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let i = [0, 1, 2, 3].map(|k| ir.add_input(m, "i", k).unwrap());
    let ab = ir.and(m, i[0], i[1], None).unwrap();
    let cd = ir.and(m, i[2], i[3], None).unwrap();
    let o = ir.and(m, ab, cd, None).unwrap();
    ir.add_output(m, "o", 0, o).unwrap();
    ir.add_output(m, "p", 0, ab).unwrap();
    (ir, m, o, ab)
}

fn sorted(v: &[(Lit, Fs)]) -> Vec<(u32, Fs)> {
    let mut v: Vec<_> = v.iter().map(|e| (e.0.raw(), e.1)).collect();
    v.sort_unstable();
    v
}

fn relaxed_cover(relax: Relax, req: Vec<(Lit, Fs)>) -> (Cover, LibSet) {
    let (ir, m, _, _) = tree_and_pair();
    relaxed_cover_of(&ir, m, relax, req)
}

fn relaxed_cover_of(
    ir: &BitIr,
    m: BModuleId,
    relax: Relax,
    mut req: Vec<(Lit, Fs)>,
) -> (Cover, LibSet) {
    req.sort_by_key(|e| e.0.raw());
    let libs = lib_and4(0.0);
    let lib = MatchLib::new(&libs, &DontUse::none()).unwrap();
    let model = CellLine::new(&libs, &lib, 4.0, true);
    let cuts = enumerate_priced(ir, m, 6, 8, &lib);
    let demands: Vec<Lit> = sc_check::comb_cut(ir, m)
        .outputs
        .iter()
        .map(|o| o.1)
        .collect();
    let times = ModuleTimes {
        inputs: Vec::new(),
        outputs: req,
        missing: 0,
        loads: Vec::new(),
    };
    let t = DelayInputs {
        model: &model,
        wire: &NoWire,
        times: &times,
        sink_caps: None,
        relax,
    };
    (
        cover_timed(ir, m, &cuts, &lib, 2, &demands, &t).unwrap(),
        libs,
    )
}

#[test]
fn relaxing_by_the_worst_slack_moves_every_required_time_by_the_largest_miss() {
    let (_, _, o, p) = tree_and_pair();
    // `o` misses 50 ps by 10 ps (pass D gives 60 ps); `p` has 30 ps, which its AND2 meets
    // exactly.
    let req = vec![(o, ps(50)), (p, ps(30))];
    let (per, libs) = relaxed_cover(Relax::PerOutput, req.clone());
    let t = per.timing.as_ref().unwrap();
    assert_eq!(t.relaxed, 1);
    assert_eq!(sorted(&t.required), sorted(&[(o, ps(60)), (p, ps(30))]));
    let (slack, _) = relaxed_cover(Relax::Slack, req);
    let t = slack.timing.as_ref().unwrap();
    // The count is of missed outputs; the met output is held 10 ps later too, not to the
    // 60 ps of the latest arrival.
    assert_eq!(t.relaxed, 1);
    assert_eq!(sorted(&t.required), sorted(&[(o, ps(60)), (p, ps(40))]));
    assert_eq!(t.latest_miss, (ps(60), ps(50)));
    assert_eq!(names(&libs, &per), ["AND2", "AND2", "AND2"]);
    assert!(slack.area <= per.area);
}

#[test]
fn relaxing_by_the_worst_slack_does_nothing_when_every_output_is_met() {
    let (_, _, o, p) = tree_and_pair();
    let req = vec![(o, ps(90)), (p, ps(30))];
    let (per, _) = relaxed_cover(Relax::PerOutput, req.clone());
    let (slack, _) = relaxed_cover(Relax::Slack, req.clone());
    assert_eq!(per.gates, slack.gates);
    assert_eq!(
        sorted(&slack.timing.as_ref().unwrap().required),
        sorted(&req)
    );
    assert_eq!(
        sorted(&per.timing.unwrap().required),
        sorted(&slack.timing.unwrap().required)
    );
}

#[test]
fn a_later_required_time_moves_by_the_worst_slack_too() {
    let (_, _, o, p) = tree_and_pair();
    let req = vec![(o, ps(50)), (p, ps(500))];
    let (slack, _) = relaxed_cover(Relax::Slack, req);
    assert_eq!(
        sorted(&slack.timing.unwrap().required),
        sorted(&[(o, ps(60)), (p, ps(510))])
    );
}

#[test]
fn an_output_with_no_required_time_stays_unconstrained_when_another_misses() {
    let (_, _, o, p) = tree_and_pair();
    let req = vec![(o, ps(50)), (p, FS_INF)];
    let (slack, _) = relaxed_cover(Relax::Slack, req);
    assert_eq!(
        sorted(&slack.timing.unwrap().required),
        sorted(&[(o, ps(60)), (p, FS_INF)])
    );
}

/// Two cones on their own inputs: `o` is the AND of eight inputs as a tree of AND2 (pass D:
/// three levels, 90 ps), `q` the AND of four inputs as a tree (pass D: 60 ps; one AND4 has half
/// the area and arrives at 90 ps).
fn wide_and_narrow() -> (BitIr, BModuleId, Lit, Lit) {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let i: Vec<Lit> = (0..12).map(|k| ir.add_input(m, "i", k).unwrap()).collect();
    let mut and = |a: Lit, b: Lit| ir.and(m, a, b, None).unwrap();
    let l1 = [
        and(i[0], i[1]),
        and(i[2], i[3]),
        and(i[4], i[5]),
        and(i[6], i[7]),
    ];
    let l2 = [and(l1[0], l1[1]), and(l1[2], l1[3])];
    let o = and(l2[0], l2[1]);
    let q1 = [and(i[8], i[9]), and(i[10], i[11])];
    let q = and(q1[0], q1[1]);
    ir.add_output(m, "o", 0, o).unwrap();
    ir.add_output(m, "q", 0, q).unwrap();
    (ir, m, o, q)
}

fn arrival_of(c: &Cover, x: Lit) -> Fs {
    let t = c.timing.as_ref().unwrap();
    t.arrival.iter().find(|e| e.0 == x).unwrap().1
}

#[test]
fn a_met_output_keeps_the_worst_slack_of_pass_d_through_the_area_recovery() {
    let (ir, m, o, q) = wide_and_narrow();
    // `o` misses 80 ps by 10 ps; `q` meets 60 ps exactly. Moved by the 10 ps, `q` is held to
    // 70 ps, which the AND4 (90 ps) does not meet: the tree stays and `q` ends with a slack of
    // 0, above the -10 ps of `o`. Held to the latest arrival (90 ps) it would take the AND4
    // and end 30 ps late, below the worst slack of pass D.
    let req = vec![(o, ps(80)), (q, ps(60))];
    let (slack, libs) = relaxed_cover_of(&ir, m, Relax::Slack, req.clone());
    let t = slack.timing.as_ref().unwrap();
    assert_eq!(sorted(&t.required), sorted(&[(o, ps(90)), (q, ps(70))]));
    assert_eq!(arrival_of(&slack, o), ps(90));
    assert_eq!(arrival_of(&slack, q), ps(60));
    assert!(!names(&libs, &slack).contains(&"AND4".to_owned()));
    for (x, r) in &req {
        assert!(
            arrival_of(&slack, *x) - r <= ps(10),
            "below the worst slack"
        );
    }
    // The test fault of the latest arrival does exactly that.
    let (latest, _) = relaxed_cover_of(&ir, m, Relax::Latest, req);
    assert_eq!(arrival_of(&latest, q), ps(90));
}

#[test]
fn a_met_output_gives_area_back_up_to_the_worst_slack_of_pass_d() {
    let (ir, m, o, q) = wide_and_narrow();
    // `o` misses 60 ps by 30 ps, so `q` may arrive 30 ps after its 60 ps: the AND4 is taken.
    // Relaxed per output, `q` is held to its own 60 ps and keeps the tree.
    let req = vec![(o, ps(60)), (q, ps(60))];
    let (slack, libs) = relaxed_cover_of(&ir, m, Relax::Slack, req.clone());
    let (per, _) = relaxed_cover_of(&ir, m, Relax::PerOutput, req);
    assert_eq!(arrival_of(&slack, q), ps(90));
    assert_eq!(arrival_of(&per, q), ps(60));
    assert_eq!(
        names(&libs, &slack).iter().filter(|n| *n == "AND4").count(),
        1
    );
    assert!(!names(&libs, &per).contains(&"AND4".to_owned()));
    assert!(slack.area < per.area);
}

#[test]
fn arrivals_are_exact_per_pin_on_a_chain() {
    // AND2 with a fast pin A (30 ps) and a slow pin B (60 ps); no AND4. A chain
    // `o = ((a & b) & c) & d` with `d` arriving at 100 ps. A symmetric cell takes its leaves in
    // ascending node order (the lower node on pin A): `a & b` arrives at 60 ps (`b` on pin B),
    // `(a & b) & c` at 120 ps (`c` on pin A, `a & b` on pin B), `o` at max(100 + 30, 120 + 60)
    // = 180 ps (`d` on pin A).
    let libs = libset(vec![
        comb("INV", 1.0, 1, INV, 0.0, &[(5.0, 5.0)]),
        comb("AND2", 2.0, 2, AND2, 0.0, &[(10.0, 5.0), (40.0, 5.0)]),
    ]);
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let i = [0, 1, 2, 3].map(|k| ir.add_input(m, "i", k).unwrap());
    let ab = ir.and(m, i[0], i[1], None).unwrap();
    let abc = ir.and(m, ab, i[2], None).unwrap();
    let o = ir.and(m, abc, i[3], None).unwrap();
    ir.add_output(m, "o", 0, o).unwrap();
    let times = ModuleTimes {
        inputs: vec![(i[3], ps(100))],
        outputs: vec![(o, ps(180))],
        missing: 0,
        loads: Vec::new(),
    };
    let run = timed(&ir, m, &libs, &times, true).unwrap();
    let t = run.timing.as_ref().unwrap();
    assert_eq!(t.arrival, [(o, ps(180))]);
    assert_eq!(t.worst[0], ps(180));
    assert_eq!(t.relaxed, 0);
    let root = run.gates.iter().find(|g| g.root == o).unwrap();
    assert_eq!(root.inputs, [i[3], abc], "pin A, then pin B");
}

#[test]
fn a_high_fanout_node_pays_for_its_buffer_tree() {
    // `x = a & b` read by 20 outputs: the load is 20 C_ref = 20 fF on an AND2 of 1 fF, a gain
    // of 20: 4^3 >= 20 > 4^2, so the ideal tree has two stages of the 25 ps buffer.
    let libs = lib_and4(1.0);
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let x = ir.and(m, a, b, None).unwrap();
    for k in 0..20 {
        ir.add_output(m, "o", k, x).unwrap();
    }
    let with = timed(&ir, m, &libs, &ModuleTimes::default(), true).unwrap();
    let t = with.timing.as_ref().unwrap();
    assert!(t.arrival.iter().all(|e| *e == (x, ps(30 + 2 * 25))));
    let without = timed(&ir, m, &libs, &ModuleTimes::default(), false).unwrap();
    let t = without.timing.as_ref().unwrap();
    assert!(t.arrival.iter().all(|e| *e == (x, ps(30))));
}

#[test]
fn every_used_node_meets_its_required_time_on_random_circuits() {
    // Required times at the pass-D arrival: the recovery passes must keep every output at or
    // before its time (a forward check raises SYN0411 otherwise). A mixed library with
    // inverting cells of other lines and areas, so that inverter phases change in the passes.
    let libs = mixed_lib();
    for seed in 0..40u64 {
        let (ir, m) = random_ands(seed, 40);
        let free = timed(&ir, m, &libs, &ModuleTimes::default(), true).unwrap();
        let ft = free.timing.as_ref().unwrap();
        let outputs: Vec<(Lit, Fs)> = {
            let mut v: Vec<(Lit, Fs)> = ft.arrival.iter().map(|(l, _)| (*l, ft.worst[0])).collect();
            v.sort_by_key(|e| e.0.raw());
            v.dedup();
            v
        };
        let times = ModuleTimes {
            inputs: Vec::new(),
            outputs,
            missing: 0,
            loads: Vec::new(),
        };
        let run = timed(&ir, m, &libs, &times, true).unwrap_or_else(|d| {
            assert_ne!(d.code(), SYN0411, "seed {seed}: {}", d.message);
            panic!("{d:#?}")
        });
        let t = run.timing.as_ref().unwrap();
        for ((l, a), (_, r)) in t.arrival.iter().zip(&t.required) {
            assert!(a <= r, "seed {seed}: literal {} at {a} > {r}", l.raw());
        }
    }
}

/// Four inputs and `gates` ANDs over everything so far, some inverted, the last four outputs.
fn random_ands(seed: u64, gates: usize) -> (BitIr, BModuleId) {
    let mut s = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let mut next = move || {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        s
    };
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let mut pool: Vec<Lit> = (0..4).map(|i| ir.add_input(m, "i", i).unwrap()).collect();
    for _ in 0..gates {
        let a = pool[(next() % pool.len() as u64) as usize];
        let mut b = pool[(next() % pool.len() as u64) as usize];
        while b.node() == a.node() {
            b = pool[(next() % pool.len() as u64) as usize];
        }
        let a = if next() & 1 == 1 { a.not() } else { a };
        let g = ir.and(m, a, b, None).unwrap();
        pool.push(g);
    }
    let n = pool.len();
    for (bit, l) in pool[n - 4..].iter().enumerate() {
        ir.add_output(m, "o", bit as u32, *l).unwrap();
    }
    (ir, m)
}

/// Inverting and non-inverting cells of other lines and areas, so that inverter phases change
/// in the recovery passes.
fn mixed_lib() -> LibSet {
    libset(vec![
        comb("INV", 0.7, 1, INV, 1.0, &[(6.0, 4.0)]),
        comb("BUF", 1.2, 1, BUF, 1.0, &[(9.0, 4.0)]),
        comb("AND2", 2.0, 2, AND2, 1.0, &[(12.0, 6.0), (16.0, 6.0)]),
        comb("NAND2", 1.4, 2, 0b0111, 1.0, &[(7.0, 5.0), (9.0, 5.0)]),
        comb("NOR2", 1.6, 2, 0b0001, 1.2, &[(9.0, 7.0), (11.0, 7.0)]),
        comb("OR2", 2.1, 2, 0b1110, 1.0, &[(14.0, 6.0); 2]),
        comb("AND4", 3.0, 4, AND4, 1.0, &[(10.0, 20.0); 4]),
        comb(
            "NAND3",
            2.2,
            3,
            0x7F,
            1.0,
            &[(9.0, 8.0), (10.0, 8.0), (12.0, 8.0)],
        ),
    ])
}

#[test]
fn an_inverter_option_is_judged_on_the_arrival_the_other_phase_has_now() {
    // Outputs in both phases of a node, each with its own required time (its unconstrained
    // arrival plus a slack). The exact pass may slow a leaf of node `n` within the required
    // time the leaf has from the direct implementation of phase `q` of `n`; when it then
    // offers phase `1 - q` as an inverter on `q`, that option must read the arrival of `q` from
    // the leaves as they are now, not the arrival of the forward pass before the exact pass.
    // On the stale arrival the inverter looks in time and the forward check fails (SYN0411):
    // without the refresh at the start of each visit in `exact_timed`, the first cover to fail
    // is seed 1, 10 gates, slack 15 ps.
    let libs = mixed_lib();
    for seed in 0..200u64 {
        for gates in [6usize, 10, 16] {
            let (ir, m) = random_two_phase(seed, gates);
            let free = timed(&ir, m, &libs, &ModuleTimes::default(), true).unwrap();
            let ft = free.timing.as_ref().unwrap();
            for slack in [5i64, 15, 30] {
                let mut outputs: Vec<(Lit, Fs)> = ft
                    .arrival
                    .iter()
                    .zip(0i64..)
                    .map(|((l, a), k)| {
                        (*l, a + ps(slack * ((i64::try_from(seed).unwrap() + k) % 3)))
                    })
                    .collect();
                outputs.sort_by_key(|e| e.0.raw());
                outputs.dedup_by_key(|e| e.0.raw());
                let times = ModuleTimes {
                    inputs: Vec::new(),
                    outputs,
                    missing: 0,
                    loads: Vec::new(),
                };
                let run = timed(&ir, m, &libs, &times, true).unwrap_or_else(|d| {
                    panic!(
                        "seed {seed}, {gates} gates, slack {slack} ps: {:?} {}",
                        d.code(),
                        d.message
                    )
                });
                let t = run.timing.as_ref().unwrap();
                assert_eq!(t.relaxed, 0, "seed {seed}");
                for ((l, a), (_, r)) in t.arrival.iter().zip(&t.required) {
                    assert!(a <= r, "seed {seed}: literal {} at {a} > {r}", l.raw());
                }
            }
        }
    }
}

/// Four inputs and `gates` ANDs over everything so far, either input inverted; two to five of
/// the last nodes are outputs, in one phase or in both.
fn random_two_phase(seed: u64, gates: usize) -> (BitIr, BModuleId) {
    let mut s = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let mut next = move || {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        s
    };
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let mut pool: Vec<Lit> = (0..4).map(|i| ir.add_input(m, "i", i).unwrap()).collect();
    for _ in 0..gates {
        let a = pool[(next() % pool.len() as u64) as usize];
        let mut b = pool[(next() % pool.len() as u64) as usize];
        while b.node() == a.node() {
            b = pool[(next() % pool.len() as u64) as usize];
        }
        let a = if next() & 1 == 1 { a.not() } else { a };
        let b = if next() & 1 == 1 { b.not() } else { b };
        let g = ir.and(m, a, b, None).unwrap();
        pool.push(g);
    }
    let n = pool.len();
    let k = 2 + (next() % 4) as usize;
    let mut bit = 0u32;
    for l in &pool[n - k..] {
        let r = next() % 3;
        if r != 1 {
            ir.add_output(m, "o", bit, *l).unwrap();
            bit += 1;
        }
        if r != 0 {
            ir.add_output(m, "o", bit, l.not()).unwrap();
            bit += 1;
        }
    }
    (ir, m)
}

// ---- cuts ranked by arrival -------------------------------------------------------------------

/// The cuts of `m` (keep `keep`) ranked as `rank` says, for the demands of `comb_cut`.
fn timed_cuts(ir: &BitIr, m: BModuleId, libs: &LibSet, keep: u16, rank: CutRank) -> sc_synth::Cuts {
    timed_cuts_caps(ir, m, libs, keep, rank, None)
}

/// [`timed_cuts`] with the capacitance of the sink of each demand of `comb_cut`.
fn timed_cuts_caps(
    ir: &BitIr,
    m: BModuleId,
    libs: &LibSet,
    keep: u16,
    rank: CutRank,
    sink_caps: Option<&[f64]>,
) -> sc_synth::Cuts {
    let lib = MatchLib::new(libs, &DontUse::none()).unwrap();
    let model = CellLine::new(libs, &lib, 4.0, true);
    let demands: Vec<Lit> = sc_check::comb_cut(ir, m)
        .outputs
        .iter()
        .map(|o| o.1)
        .collect();
    let none = ModuleTimes::default();
    let t = CutTimes {
        model: &model,
        wire: &NoWire,
        times: &none,
        demands: &demands,
        sink_caps,
        rank,
    };
    enumerate_timed(ir, m, &ir.nodes_of(m), 6, keep, &lib, &t)
}

/// [`timed`] on the given cuts.
fn timed_on(
    ir: &BitIr,
    m: BModuleId,
    libs: &LibSet,
    cuts: &sc_synth::Cuts,
    times: &ModuleTimes,
) -> Cover {
    let lib = MatchLib::new(libs, &DontUse::none()).unwrap();
    let model = CellLine::new(libs, &lib, 4.0, true);
    let demands: Vec<Lit> = sc_check::comb_cut(ir, m)
        .outputs
        .iter()
        .map(|o| o.1)
        .collect();
    let t = DelayInputs {
        model: &model,
        wire: &NoWire,
        times,
        sink_caps: None,
        relax: Relax::PerOutput,
    };
    cover_timed(ir, m, cuts, &lib, 2, &demands, &t).unwrap()
}

const AND3: u64 = 0x80;
const SLOT: CutRank = CutRank::Arrival { area_slot: true };

#[test]
fn ranking_by_arrival_keeps_the_fast_cut_that_ranking_by_area_drops() {
    // The chain `o = ((a & b) & c) & d`, two cuts kept per node. AND2 30 ps (area 2), AND3
    // 50 ps (2.5), AND4 40 ps (6). `abc`: {a, b, c} by AND3 at 50 ps, area flow 2.5. `o`:
    // {abc, d} at 50 + 30 = 80 ps and {ab, c, d} at 30 + 50 = 80 ps, both of area flow 4.5;
    // {a, b, c, d} at 40 ps, area flow 6. By area the AND4 is the third cut and dropped: pass
    // D reaches 80 ps. By arrival it is first: 40 ps.
    let libs = libset(vec![
        comb("INV", 1.0, 1, INV, 0.0, &[(5.0, 5.0)]),
        comb("BUF", 1.0, 1, BUF, 0.0, &[(5.0, 5.0)]),
        comb("AND2", 2.0, 2, AND2, 0.0, &[(10.0, 5.0); 2]),
        comb("AND3", 2.5, 3, AND3, 0.0, &[(10.0, 10.0); 3]),
        comb("AND4", 6.0, 4, AND4, 0.0, &[(8.0, 8.0); 4]),
    ]);
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let i = [0, 1, 2, 3].map(|k| ir.add_input(m, "i", k).unwrap());
    let ab = ir.and(m, i[0], i[1], None).unwrap();
    let abc = ir.and(m, ab, i[2], None).unwrap();
    let o = ir.and(m, abc, i[3], None).unwrap();
    ir.add_output(m, "o", 0, o).unwrap();
    let lib = MatchLib::new(&libs, &DontUse::none()).unwrap();
    let free = ModuleTimes::default();

    let area = enumerate_priced(&ir, m, 6, 2, &lib);
    let run = timed_on(&ir, m, &libs, &area, &free);
    assert_eq!(run.timing.as_ref().unwrap().worst[0], ps(80));

    let ids = |ls: &[Lit]| ls.iter().map(|l| l.node().raw()).collect::<Vec<u32>>();
    for rank in [SLOT, CutRank::Arrival { area_slot: false }] {
        let cuts = timed_cuts(&ir, m, &libs, 2, rank);
        let kept: Vec<(Vec<u32>, Fs)> = cuts
            .mappable(o.node())
            .iter()
            .map(|c| (c.leaves().iter().map(|l| l.raw()).collect(), c.arrival()))
            .collect();
        assert_eq!(
            kept,
            [(ids(&i), ps(40)), (ids(&[i[3], abc]), ps(80))],
            "{rank:?}"
        );
        assert_eq!(cuts.mappable(abc.node())[0].arrival(), ps(50));
        let run = timed_on(&ir, m, &libs, &cuts, &free);
        assert_eq!(run.timing.as_ref().unwrap().worst[0], ps(40), "{rank:?}");
    }
}

#[test]
fn the_area_slot_keeps_the_area_cover_that_ranking_by_arrival_drops() {
    // `o = (a & b) & (c & d)`, two cuts kept per node. AND2 30 ps (area 2), AND3 35 ps (2.5),
    // AND4 90 ps (3). By arrival `o` ranks {ab, cd} (60 ps) and {a, b, cd} (65 ps) before the
    // AND4 (90 ps): without the slot the unconstrained recovery ends at AND3 + AND2 (4.5); with
    // the slot the AND4 takes the place of the second cut and the recovery gives the area
    // cover.
    let libs = libset(vec![
        comb("INV", 1.0, 1, INV, 0.0, &[(5.0, 5.0)]),
        comb("BUF", 1.0, 1, BUF, 0.0, &[(5.0, 5.0)]),
        comb("AND2", 2.0, 2, AND2, 0.0, &[(10.0, 5.0); 2]),
        comb("AND3", 2.5, 3, AND3, 0.0, &[(15.0, 5.0); 3]),
        comb("AND4", 3.0, 4, AND4, 0.0, &[(10.0, 20.0); 4]),
    ]);
    let (ir, m, i, o) = and4_tree();
    let lib = MatchLib::new(&libs, &DontUse::none()).unwrap();
    let free = ModuleTimes::default();
    let area = cover(&ir, m, &enumerate_priced(&ir, m, 6, 2, &lib), &lib).unwrap();
    assert_eq!(names(&libs, &area), ["AND4"]);

    let only = timed_cuts(&ir, m, &libs, 2, CutRank::Arrival { area_slot: false });
    let arr: Vec<Fs> = only
        .mappable(o.node())
        .iter()
        .map(sc_synth::Cut::arrival)
        .collect();
    assert_eq!(arr, [ps(60), ps(65)]);
    assert_eq!(
        only.mappable(o.node())[1].leaves()[..2],
        [i[0].node(), i[1].node()]
    );
    let run = timed_on(&ir, m, &libs, &only, &free);
    assert_eq!(names(&libs, &run), ["AND2", "AND3"]);
    assert_eq!(run.area, 4.5);

    let slot = timed_cuts(&ir, m, &libs, 2, SLOT);
    let arr: Vec<Fs> = slot
        .mappable(o.node())
        .iter()
        .map(sc_synth::Cut::arrival)
        .collect();
    assert_eq!(arr, [ps(60), ps(90)]);
    // The area flow of a node is the least of its kept cuts, not that of the first.
    assert_eq!(slot.flow(o.node()), 3.0);
    assert_eq!(only.flow(o.node()), 4.5);
    let run = timed_on(&ir, m, &libs, &slot, &free);
    assert_eq!(run.gates, area.gates);
    assert_eq!(run.timing.as_ref().unwrap().worst[0], ps(60));
    // One cut kept: the cut of the fanins wins over the area slot.
    let one = timed_cuts(&ir, m, &libs, 1, SLOT);
    assert_eq!(one.mappable(o.node()).len(), 1);
    assert_eq!(one.mappable(o.node())[0].arrival(), ps(60));
}

#[test]
fn a_cut_whose_cell_needs_an_inverter_arrives_one_inverter_later() {
    // No AND2: `a & b` is NAND2 (30 ps) and the inverter (25 ps). Sources at 7 ps and 100 ps:
    // the cut arrives at 100 + 30 + 25 ps.
    let libs = libset(vec![
        comb("INV", 1.0, 1, INV, 0.0, &[(5.0, 5.0)]),
        comb("NAND2", 2.0, 2, 0b0111, 0.0, &[(10.0, 5.0); 2]),
    ]);
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let x = ir.and(m, a, b, None).unwrap();
    ir.add_output(m, "o", 0, x).unwrap();
    let lib = MatchLib::new(&libs, &DontUse::none()).unwrap();
    let model = CellLine::new(&libs, &lib, 4.0, true);
    let times = ModuleTimes {
        inputs: vec![(a, ps(7)), (b, ps(100))],
        outputs: Vec::new(),
        missing: 0,
        loads: Vec::new(),
    };
    let t = CutTimes {
        model: &model,
        wire: &NoWire,
        times: &times,
        demands: &[x],
        sink_caps: None,
        rank: SLOT,
    };
    let cuts = enumerate_timed(&ir, m, &ir.nodes_of(m), 6, 8, &lib, &t);
    assert_eq!(cuts.mappable(x.node())[0].arrival(), ps(155));
}

#[test]
fn ranking_by_arrival_always_keeps_the_cut_of_the_fanins() {
    let libs = mixed_lib();
    for seed in 0..40u64 {
        let (ir, m) = random_two_phase(seed, 30);
        for keep in [1u16, 2, 3] {
            for rank in [SLOT, CutRank::Arrival { area_slot: false }] {
                let cuts = timed_cuts(&ir, m, &libs, keep, rank);
                for n in cuts.nodes() {
                    let kept = cuts.mappable(n);
                    if kept.is_empty() {
                        continue;
                    }
                    assert!(kept.len() <= usize::from(keep));
                    let fanins: Vec<_> = ir.fanins(n).iter().map(|f| f.node()).collect();
                    assert!(
                        kept.iter()
                            .any(|c| c.leaves().iter().all(|l| fanins.contains(l))),
                        "seed {seed}, keep {keep}, {rank:?}, node {}",
                        n.raw()
                    );
                }
                // The cover finds an implementation of every demand on them.
                let _ = timed_on(&ir, m, &libs, &cuts, &ModuleTimes::default());
            }
        }
    }
}

#[test]
fn a_leaf_arrival_in_the_ranking_includes_its_buffer_tree() {
    // As in `a_high_fanout_node_pays_for_its_buffer_tree`: `x = a & b` has 20 outputs and
    // `y = x & c` reads it, 21 sinks of 1 fF on an AND2 of 1 fF, two stages of the 25 ps
    // buffer. The cut {c, x} of `y` arrives at 30 + 2 * 25 + 30 ps.
    let libs = lib_and4(1.0);
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let c = ir.add_input(m, "c", 0).unwrap();
    let x = ir.and(m, a, b, None).unwrap();
    for k in 0..20 {
        ir.add_output(m, "o", k, x).unwrap();
    }
    let y = ir.and(m, x, c, None).unwrap();
    ir.add_output(m, "y", 0, y).unwrap();
    let cuts = timed_cuts(&ir, m, &libs, 8, SLOT);
    let fanin = cuts
        .mappable(y.node())
        .iter()
        .find(|k| k.leaves() == [c.node(), x.node()])
        .unwrap();
    assert_eq!(fanin.arrival(), ps(110));
}

#[test]
fn a_cut_point_sink_is_priced_at_its_own_capacitance() {
    // `x = a & b` read by 20 outputs whose pins are 0.1 fF each: 2 fF on an AND2 of 1 fF is
    // below the gain 4, so no buffer tree; at C_ref = 1 fF each it would need two stages.
    let libs = lib_and4(1.0);
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let x = ir.and(m, a, b, None).unwrap();
    for k in 0..20 {
        ir.add_output(m, "o", k, x).unwrap();
    }
    let caps = [0.1; 20];
    let run = timed_caps(&ir, m, &libs, &ModuleTimes::default(), true, Some(&caps)).unwrap();
    let t = run.timing.as_ref().unwrap();
    assert!(
        t.arrival.iter().all(|e| *e == (x, ps(30))),
        "{:?}",
        t.arrival
    );
    // Six sinks of 3 fF each (18 fF, gain 18) need two stages again.
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let x = ir.and(m, a, b, None).unwrap();
    for k in 0..6 {
        ir.add_output(m, "o", k, x).unwrap();
    }
    let caps = [3.0; 6];
    let run = timed_caps(&ir, m, &libs, &ModuleTimes::default(), true, Some(&caps)).unwrap();
    let t = run.timing.as_ref().unwrap();
    assert!(
        t.arrival.iter().all(|e| *e == (x, ps(30 + 2 * 25))),
        "{:?}",
        t.arrival
    );
}

#[test]
fn the_ranking_prices_a_cut_point_sink_as_the_cover_does() {
    // As in `a_leaf_arrival_in_the_ranking_includes_its_buffer_tree`, with output pins of
    // 0.1 fF: `x` drives 2 fF of outputs and one AND2 pin (1 fF), a gain of 3, no tree. The
    // cut {c, x} of `y` arrives at 30 + 30 ps.
    let libs = lib_and4(1.0);
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let c = ir.add_input(m, "c", 0).unwrap();
    let x = ir.and(m, a, b, None).unwrap();
    for k in 0..20 {
        ir.add_output(m, "o", k, x).unwrap();
    }
    let y = ir.and(m, x, c, None).unwrap();
    ir.add_output(m, "y", 0, y).unwrap();
    let caps = [0.1; 21];
    let cuts = timed_cuts_caps(&ir, m, &libs, 8, SLOT, Some(&caps));
    let fanin = cuts
        .mappable(y.node())
        .iter()
        .find(|k| k.leaves() == [c.node(), x.node()])
        .unwrap();
    assert_eq!(fanin.arrival(), ps(60));
}

// ---- the two phases of a node chosen together, under required times ---------------------------

/// At gain 4: INV 25 ps, NAND3 30 ps, NOR3 70 ps; areas 3, 6 and 5.
fn lib_nand3_nor3() -> LibSet {
    libset(vec![
        comb("INV", 3.0, 1, INV, 0.0, &[(5.0, 5.0)]),
        comb("NAND3", 6.0, 3, 0x7F, 0.0, &[(10.0, 5.0); 3]),
        comb("NOR3", 5.0, 3, 0x01, 0.0, &[(30.0, 10.0); 3]),
    ])
}

/// `x = a & b & c` needed as `x` and `!x`, and `!a`, `!b`, `!c` needed on their own.
fn and3_both_phases() -> (BitIr, BModuleId, [Lit; 5]) {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let [a, b, c] = [0, 1, 2].map(|k| ir.add_input(m, "i", k).unwrap());
    let ab = ir.and(m, a, b, None).unwrap();
    let x = ir.and(m, ab, c, None).unwrap();
    let outs = [x, x.not(), a.not(), b.not(), c.not()];
    for (k, l) in outs.iter().enumerate() {
        ir.add_output(m, "o", k as u32, *l).unwrap();
    }
    (ir, m, outs)
}

fn both_phases_with(x: Fs, not_x: Fs) -> (Cover, LibSet) {
    let (ir, m, outs) = and3_both_phases();
    let libs = lib_nand3_nor3();
    let mut outputs = vec![
        (outs[0], x),
        (outs[1], not_x),
        (outs[2], ps(25)),
        (outs[3], ps(25)),
        (outs[4], ps(25)),
    ];
    outputs.sort_by_key(|e| e.0.raw());
    let times = ModuleTimes {
        inputs: Vec::new(),
        outputs,
        missing: 0,
        loads: Vec::new(),
    };
    let c = timed(&ir, m, &libs, &times, false).unwrap();
    (c, libs)
}

#[test]
fn the_phase_swap_is_taken_when_the_required_times_allow_it() {
    // `x` as nor3 of the inverted inputs arrives at 25 + 70 = 95 ps and `!x` through the
    // inverter at 120 ps; the nand3 pair gives `!x` at 30 ps and `x` at 55 ps for 1 um2 more.
    let (c, libs) = both_phases_with(ps(200), ps(200));
    assert_eq!(names(&libs, &c), ["INV", "INV", "INV", "INV", "NOR3"]);
    assert_eq!(c.area, 17.0);
    let t = c.timing.as_ref().unwrap();
    assert_eq!(t.relaxed, 0);
    assert!(t.arrival.iter().all(|(_, a)| *a <= ps(200)));
}

#[test]
fn the_phase_swap_is_refused_when_it_would_break_a_required_time() {
    // The same circuit with `x` and `!x` due at 60 ps: the swap would arrive at 95 ps and
    // 120 ps, so the nand3 and its inverter (30 ps and 55 ps) stay.
    let (c, libs) = both_phases_with(ps(60), ps(60));
    assert_eq!(names(&libs, &c), ["INV", "INV", "INV", "INV", "NAND3"]);
    assert_eq!(c.area, 18.0);
    let t = c.timing.as_ref().unwrap();
    assert_eq!(t.relaxed, 0);
    assert!(t.arrival.iter().all(|(_, a)| *a <= ps(60)));
    // `x` through the inverter arrives at 55 ps.
    assert_eq!(t.arrival.iter().map(|e| e.1).max(), Some(ps(55)));
}

#[test]
fn the_phase_swap_is_judged_on_what_the_other_users_ask_not_on_the_old_inverter() {
    // `x` is due at 120 ps and `!x` at 200 ps. The cover before the swap has `!x` as the nand3
    // and `x` through the inverter, so the required time of `!x` that the backward pass found
    // is 120 - 25 = 95 ps, the inverter's own share. The swap gives `x` 95 ps (nor3) and `!x`
    // 120 ps through the inverter: both fit, so it is taken (limit 175 ps, not 70).
    let (c, libs) = both_phases_with(ps(120), ps(200));
    assert_eq!(names(&libs, &c), ["INV", "INV", "INV", "INV", "NOR3"]);
    assert_eq!(c.area, 17.0);
    let t = c.timing.as_ref().unwrap();
    assert_eq!(t.relaxed, 0);
    assert_eq!(t.arrival.iter().map(|e| e.1).max(), Some(ps(120)));
}

#[test]
fn the_phase_swap_is_refused_when_the_phase_behind_the_inverter_would_be_late() {
    // `x` is due at 200 ps and `!x` at 100 ps: nor3 would give `x` at 95 ps, in time, but `!x`
    // through the inverter at 120 ps, which is late. The `req[p] - inverter` term refuses it.
    let (c, libs) = both_phases_with(ps(200), ps(100));
    assert_eq!(names(&libs, &c), ["INV", "INV", "INV", "INV", "NAND3"]);
    assert_eq!(c.area, 18.0);
    let t = c.timing.as_ref().unwrap();
    assert_eq!(t.relaxed, 0);
    // `x` through the inverter at 55 ps, `!x` at 30 ps.
    assert_eq!(t.arrival.iter().map(|e| e.1).max(), Some(ps(55)));
}

// ---- the table line and the span wire -----------------------------------------------------

#[test]
fn the_table_line_reads_the_load_where_the_cell_line_does_not() {
    use sc_synth::TableLine;
    let libs = lib_and4(1.0);
    let lib = MatchLib::new(&libs, &DontUse::none()).unwrap();
    let cell_line = CellLine::new(&libs, &lib, 4.0, false);
    let table = TableLine::new(&libs, &lib);
    let and2 = (0..libs.cell_count())
        .map(LibCellId::new)
        .find(|c| libs.master(*c).name == "AND2")
        .unwrap();
    // AND2 is 10 + 5 * gain with the input capacitance 1, so the load is the gain.
    assert_eq!(table.pin_delay(and2, 1, 4.0), Some(ps(30)));
    assert_eq!(table.pin_delay(and2, 1, 8.0), Some(ps(50)));
    assert_eq!(cell_line.pin_delay(and2, 1, 8.0), Some(ps(30)));
    // The output pin has no arc, and the table line has no fanout term.
    assert_eq!(table.pin_delay(and2, 2, 4.0), None);
    assert_eq!(table.fanout_delay(1000.0, and2), 0);
}

#[test]
fn a_wire_per_sink_grows_with_the_sinks() {
    use sc_synth::{NetShape, SpanWire, WireModel};
    let w = SpanWire {
        um_per_sink: 10.0,
        r_kohm_per_um: 0.002,
        c_ff_per_um: 0.1,
    };
    let net = |sinks| NetShape {
        sinks,
        pin_cap_ff: 1.0,
    };
    assert_eq!(w.net(&net(0)), None);
    let (a, b) = (w.net(&net(1)).unwrap(), w.net(&net(4)).unwrap());
    assert!((a.cap_ff - 1.0).abs() < 1e-12 && (b.cap_ff - 4.0).abs() < 1e-12);
    assert!((b.res_kohm - 0.08).abs() < 1e-12);
}

// ---- the line at the load ---------------------------------------------------------------------

const NAND2: u64 = 0b0111;

/// NAND2 in two sizes of one family (pins of 1 fF and 4 fF, `10 + 5 h` on both pins), an AND2
/// with an inner stage (`26 + h`), an inverter (`5 + 5 h`) and a buffer (25 ps at gain 4).
fn lib_sizes() -> LibSet {
    libset(vec![
        comb("INV", 1.0, 1, INV, 1.0, &[(5.0, 5.0)]),
        comb("BUF", 2.0, 1, BUF, 1.0, &[(5.0, 5.0)]),
        comb("NAND2", 2.0, 2, NAND2, 1.0, &[(10.0, 5.0); 2]),
        comb("NAND2_4", 8.0, 2, NAND2, 4.0, &[(10.0, 5.0); 2]),
        comb("AND2", 3.0, 2, AND2, 1.0, &[(26.0, 1.0); 2]),
    ])
}

fn cell_named(libs: &LibSet, n: &str) -> LibCellId {
    (0..libs.cell_count())
        .map(LibCellId::new)
        .find(|c| libs.master(*c).name == n)
        .unwrap()
}

fn line_at(libs: &LibSet, how: CellGain, fanout_term: bool) -> CellLine {
    let lib = MatchLib::new(libs, &DontUse::none()).unwrap();
    CellLine::new(libs, &lib, 4.0, fanout_term).priced_at(how, libs, &lib)
}

#[test]
fn a_cell_is_priced_at_the_gain_of_its_load_between_one_and_the_target() {
    let libs = lib_sizes();
    let nand = cell_named(&libs, "NAND2");
    let load = line_at(&libs, CellGain::Load, false);
    // 2 fF on a pin of 1 fF is gain 2; half a fF is held at gain 1; 4 fF is the target.
    assert_eq!(load.pin_delay(nand, 0, 2.0), Some(ps(20)));
    assert_eq!(load.pin_delay(nand, 0, 0.5), Some(ps(15)));
    assert_eq!(load.pin_delay(nand, 0, 4.0), Some(ps(30)));
    // No load is a load too: an output with no sink is held at gain 1, not priced at the
    // target gain.
    assert_eq!(load.pin_delay(nand, 0, 0.0), Some(ps(15)));
    // The model as built does not read the load.
    let target = line_at(&libs, CellGain::Target, false);
    for c in [0.5, 2.0, 4.0, 64.0] {
        assert_eq!(target.pin_delay(nand, 0, c), Some(ps(30)), "{c}");
    }
}

#[test]
fn a_load_the_family_reaches_is_priced_at_the_target_gain() {
    let libs = lib_sizes();
    let nand = cell_named(&libs, "NAND2");
    let load = line_at(&libs, CellGain::Load, false);
    // 16 fF is gain 4 of the largest NAND2 (4 fF): a larger cell of the family takes the load.
    for c in [5.0, 10.0, 16.0] {
        assert_eq!(load.pin_delay(nand, 0, c), Some(ps(30)), "{c}");
    }
}

#[test]
fn a_load_above_the_largest_cell_of_the_family_is_priced_on_the_line_of_that_cell() {
    let libs = lib_sizes();
    let nand = cell_named(&libs, "NAND2");
    let alone = line_at(&libs, CellGain::Load, false);
    // 32 fF on the 4 fF pin of the largest NAND2: gain 8, 10 + 5 * 8.
    assert_eq!(alone.pin_delay(nand, 0, 32.0), Some(ps(50)));
    assert_eq!(alone.pin_delay(nand, 0, 64.0), Some(ps(90)));
    // A cell with no larger one is its own largest: the AND2 at gain 8.
    assert_eq!(
        alone.pin_delay(cell_named(&libs, "AND2"), 0, 8.0),
        Some(ps(34))
    );
}

#[test]
fn with_the_fanout_term_a_load_above_the_reach_is_the_tree_of_the_gain_timer() {
    let libs = lib_sizes();
    let nand = cell_named(&libs, "NAND2");
    let tree = line_at(&libs, CellGain::Load, true);
    assert_eq!(tree.stage(), ps(25));
    // The timer's gain mode has a tree above the target times the unit of the family (16 fF)
    // and never the largest cell alone: the root at gain 4 (30 ps) plus the stages of
    // `ideal_tree_stages`. Gain 8 of the largest cell: one stage, 55 ps; the cell alone would
    // be 50 ps, a price the timer that judges the cover does not confirm.
    assert_eq!(tree.pin_delay(nand, 0, 32.0), Some(ps(55)));
    // Just above the reach the step is one whole stage, as in the timer.
    assert_eq!(tree.pin_delay(nand, 0, 16.0), Some(ps(30)));
    assert_eq!(tree.pin_delay(nand, 0, 17.0), Some(ps(55)));
    // Gain 16: still one stage. Gain 32: two.
    assert_eq!(tree.pin_delay(nand, 0, 64.0), Some(ps(55)));
    assert_eq!(tree.pin_delay(nand, 0, 128.0), Some(ps(80)));
    // A cell that is its own family (AND2, 1 fF) above its reach has the price of the model
    // as built: its line at the target gain and the stages counted from the cell itself.
    let and2 = cell_named(&libs, "AND2");
    let target = line_at(&libs, CellGain::Target, true);
    for c in [5.0, 8.0, 16.0, 17.0, 64.0] {
        assert_eq!(
            tree.pin_delay(and2, 0, c),
            Some(target.pin_delay(and2, 0, c).unwrap() + target.fanout_delay(c, and2)),
            "{c}"
        );
    }
    // The pin delay carries the tree, so the fanout term adds nothing.
    assert_eq!(tree.fanout_delay(64.0, nand), 0);
    // The model as built counts the stages from the cell itself: gain 64, two stages.
    assert_eq!(target.fanout_delay(64.0, nand), ps(50));
}

/// `o = a & b`, covered with `model` under the required time `r`.
fn and2_cover(libs: &LibSet, how: CellGain, r: Fs) -> Vec<String> {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let o = ir.and(m, a, b, None).unwrap();
    ir.add_output(m, "o", 0, o).unwrap();
    let lib = MatchLib::new(libs, &DontUse::none()).unwrap();
    let model = CellLine::new(libs, &lib, 4.0, false).priced_at(how, libs, &lib);
    let cuts = enumerate_priced(&ir, m, 6, 8, &lib);
    let times = required(o, r);
    let t = DelayInputs {
        model: &model,
        wire: &NoWire,
        times: &times,
        sink_caps: None,
        relax: Relax::PerOutput,
    };
    let c = cover_timed(&ir, m, &cuts, &lib, 2, &[o], &t).unwrap();
    names(libs, &c)
}

#[test]
fn on_a_net_of_one_sink_two_single_stage_cells_beat_the_cell_with_an_inner_stage() {
    let libs = lib_sizes();
    // At the target gain the AND2 is 30 ps and the NAND2 with its inverter 30 + 25 ps.
    assert_eq!(and2_cover(&libs, CellGain::Target, ps(30)), ["AND2"]);
    // The output has one sink of 1 fF: the NAND2 is 15 ps and the inverter 10 ps at gain 1,
    // the AND2 27 ps.
    assert_eq!(and2_cover(&libs, CellGain::Load, ps(25)), ["INV", "NAND2"]);
}
