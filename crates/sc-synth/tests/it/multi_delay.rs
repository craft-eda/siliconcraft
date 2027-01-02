//! Groups in the delay cover: a root on a group arrives by the arc of its own output, pass D
//! takes the group only where it arrives no later, the area passes only where every used root
//! meets its required time.

#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    clippy::cast_possible_truncation,
    reason = "tests; a, b, c are circuit nodes"
)]

use craft_bit::{BModuleId, BitIr, Lit};
use craft_core::id::LibCellId;
use sc_check::comb_cut;
use sc_synth::map::multi::find;
use sc_synth::timing::NoWire;
use sc_synth::{
    CellLine, Cover, CutRank, CutTimes, DelayInputs, DontUse, Fs, GroupMargin, MatchDelay,
    MatchLib, ModuleTimes, Relax, cover_timed_groups, enumerate_timed_slots,
};

use super::map::libs;

fn cell(name: &str) -> LibCellId {
    libs()
        .cell(&format!("sky130_fd_sc_hd__{name}"))
        .unwrap_or_else(|| panic!("no cell {name}"))
}

fn pin(cell: LibCellId, name: &str) -> u16 {
    let m = libs().master(cell);
    u16::try_from(m.pins.iter().position(|p| p.name == name).unwrap()).unwrap()
}

fn name(cell: LibCellId) -> String {
    libs()
        .master(cell)
        .name
        .trim_start_matches("sky130_fd_sc_hd__")
        .to_owned()
}

/// The library of exactly the cells in `keep`.
fn only(keep: &[&str]) -> MatchLib {
    let keep: Vec<String> = keep
        .iter()
        .map(|k| format!("sky130_fd_sc_hd__{k}"))
        .collect();
    let patterns: Vec<String> = (0..libs().cell_count())
        .map(|i| libs().master(LibCellId::new(i)).name.clone())
        .filter(|n| !keep.contains(n))
        .collect();
    MatchLib::new(libs(), &DontUse::new(&patterns).unwrap()).unwrap()
}

/// `s = a ^ b ^ c`, `co = maj(a, b, c)` as two outputs.
fn adder() -> (BitIr, BModuleId, Lit, Lit) {
    let (ir, m, _, s, co) = adder_in();
    (ir, m, s, co)
}

/// As [`adder`], with the three inputs.
fn adder_in() -> (BitIr, BModuleId, Vec<Lit>, Lit, Lit) {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let i: Vec<Lit> = (0..3).map(|k| ir.add_input(m, "i", k).unwrap()).collect();
    let x = ir.xor(m, i[0], i[1], None).unwrap();
    let s = ir.xor(m, x, i[2], None).unwrap();
    let ab = ir.and(m, i[0], i[1], None).unwrap();
    let ac = ir.and(m, i[0], i[2], None).unwrap();
    let bc = ir.and(m, i[1], i[2], None).unwrap();
    let t = ir.and(m, ab.not(), ac.not(), None).unwrap();
    let co = ir.and(m, t, bc.not(), None).unwrap().not();
    ir.add_output(m, "s", 0, s).unwrap();
    ir.add_output(m, "c", 0, co).unwrap();
    (ir, m, i, s, co)
}

/// A model whose arcs into the outputs `SUM` and `COUT` of `fa_1` are `sum` and `carry`
/// femtoseconds and whose other delays are the cell lines.
struct Arcs {
    inner: CellLine,
    sum: Fs,
    carry: Fs,
}

impl MatchDelay for Arcs {
    fn name(&self) -> &'static str {
        "arcs"
    }

    fn pin_delay(&self, cell: LibCellId, pin: u16, load_ff: f64) -> Option<Fs> {
        self.inner.pin_delay(cell, pin, load_ff)
    }

    fn arc_delay(&self, cell: LibCellId, from: u16, to: u16, load_ff: f64) -> Option<Fs> {
        let fa = self::cell("fa_1");
        if cell == fa && to == pin(fa, "SUM") {
            Some(self.sum)
        } else if cell == fa && to == pin(fa, "COUT") {
            Some(self.carry)
        } else {
            self.inner.arc_delay(cell, from, to, load_ff)
        }
    }

    fn fanout_delay(&self, load_ff: f64, cell: LibCellId) -> Fs {
        self.inner.fanout_delay(load_ff, cell)
    }

    fn c_ref_ff(&self) -> f64 {
        self.inner.c_ref_ff()
    }
}

/// The delay cover of `m` over `lib` with `model`, with the groups of the pair search, and the
/// outputs held to `req` (an output without an entry is unconstrained).
fn timed_with(
    ir: &BitIr,
    m: BModuleId,
    lib: &MatchLib,
    model: &dyn MatchDelay,
    req: Vec<(Lit, Fs)>,
) -> Cover {
    timed_arriving(ir, m, lib, model, Vec::new(), req)
}

/// As [`timed_with`], the inputs arriving at `inputs`.
fn timed_arriving(
    ir: &BitIr,
    m: BModuleId,
    lib: &MatchLib,
    model: &dyn MatchDelay,
    inputs: Vec<(Lit, Fs)>,
    req: Vec<(Lit, Fs)>,
) -> Cover {
    timed_guarded(ir, m, lib, model, inputs, req, None)
}

/// As [`timed_arriving`], with the slack `margin` that a group must leave at its roots.
fn timed_guarded(
    ir: &BitIr,
    m: BModuleId,
    lib: &MatchLib,
    model: &dyn MatchDelay,
    inputs: Vec<(Lit, Fs)>,
    req: Vec<(Lit, Fs)>,
    margin: Option<Fs>,
) -> Cover {
    let times = ModuleTimes {
        inputs,
        outputs: req,
        missing: 0,
        loads: Vec::new(),
    };
    let demands: Vec<Lit> = comb_cut(ir, m).outputs.iter().map(|o| o.1).collect();
    let cuts = enumerate_timed_slots(
        ir,
        m,
        &ir.nodes_of(m),
        6,
        8,
        lib,
        &CutTimes {
            model,
            wire: &NoWire,
            times: &times,
            demands: &demands,
            sink_caps: None,
            rank: CutRank::Arrival { area_slot: true },
        },
        true,
    );
    let groups = find(ir, &cuts, lib).0;
    assert!(groups.iter().any(|g| g.size >= 2), "{groups:?}");
    let t = DelayInputs {
        model,
        wire: &NoWire,
        times: &times,
        sink_caps: None,
        relax: Relax::PerOutput,
        group_margin: margin.map(|margin| GroupMargin {
            margin,
            any_family: false,
        }),
    };
    cover_timed_groups(ir, m, &cuts, lib, 2, &demands, &t, &groups).unwrap()
}

fn lib() -> MatchLib {
    only(&["fa_1", "xor2_1", "inv_1", "nand2_1", "nor2_1"])
}

fn names(c: &Cover) -> Vec<String> {
    let mut v: Vec<String> = c.gates.iter().map(|g| name(g.cell)).collect();
    v.sort();
    v
}

fn arrivals(c: &Cover) -> Vec<Fs> {
    c.timing
        .as_ref()
        .unwrap()
        .arrival
        .iter()
        .map(|a| a.1)
        .collect()
}

fn real() -> CellLine {
    CellLine::new(libs(), &lib(), 4.0, false)
}

#[test]
fn pass_d_takes_the_group_where_it_arrives_first_and_each_root_arrives_by_its_own_arc() {
    let (ir, m, s, co) = adder();
    let model = Arcs {
        inner: real(),
        sum: 1_000,
        carry: 2_000,
    };
    // Held to 0, every output is relaxed to its pass-D arrival, which the area passes keep.
    let c = timed_with(&ir, m, &lib(), &model, vec![(s, 0), (co, 0)]);
    assert_eq!(names(&c), ["fa_1"], "{:?}", c.gates);
    assert_eq!(c.gates[0].partners.len(), 1);
    assert_eq!(arrivals(&c), [1_000, 2_000]);
}

#[test]
fn pass_d_does_not_make_the_partner_later_than_its_best() {
    let (ir, m, s, co) = adder();
    // The sum is first through the group, the carry is faster through its own cells (470,527 fs).
    let model = Arcs {
        inner: real(),
        sum: 1_000,
        carry: 900_000,
    };
    let c = timed_with(&ir, m, &lib(), &model, vec![(s, 0), (co, 0)]);
    let fa: Vec<_> = c.gates.iter().filter(|g| name(g.cell) == "fa_1").collect();
    assert_eq!(fa.len(), 1, "{:?}", c.gates);
    assert!(fa[0].partners.is_empty(), "the carry output stays open");
    assert_eq!(arrivals(&c), [1_000, 470_527]);
}

#[test]
fn pass_d_keeps_the_cells_where_the_group_is_slower() {
    let (ir, m, s, co) = adder();
    let c = timed_with(&ir, m, &lib(), &real(), vec![(s, 0), (co, 0)]);
    assert!(!names(&c).contains(&"fa_1".to_owned()), "{:?}", names(&c));
    assert_eq!(arrivals(&c), [690_816, 470_527]);
}

#[test]
fn the_area_passes_take_the_group_where_every_root_meets_its_required_time() {
    let (ir, m, s, co) = adder();
    // `fa_1` arrives at 705,102 fs (sum) and 564,369 fs (carry), each by the arc of its output.
    let c = timed_with(
        &ir,
        m,
        &lib(),
        &real(),
        vec![(s, 1_000_000), (co, 1_000_000)],
    );
    assert_eq!(names(&c), ["fa_1"]);
    assert_eq!(arrivals(&c), [705_102, 564_369]);
}

#[test]
fn a_group_that_misses_a_required_time_is_refused() {
    let (ir, m, s, co) = adder();
    // The carry through `fa_1` is at 564,369 fs; its own cells reach 470,527 fs. The sum would
    // meet its time through the group, but the group is one cell for both.
    let c = timed_with(&ir, m, &lib(), &real(), vec![(s, 1_000_000), (co, 500_000)]);
    assert!(!names(&c).contains(&"fa_1".to_owned()), "{:?}", names(&c));
    assert!(arrivals(&c)[1] <= 500_000, "{:?}", arrivals(&c));
}

#[test]
fn a_group_whose_partner_misses_is_taken_for_the_root_that_meets() {
    let (ir, m, s, co) = adder();
    // Only the sum can use the group: the carry misses through it and keeps its cells. The
    // group is then a cell with one output used.
    let model = Arcs {
        inner: real(),
        sum: 100_000,
        carry: 900_000,
    };
    let c = timed_with(&ir, m, &lib(), &model, vec![(s, 700_000), (co, 500_000)]);
    let fa: Vec<_> = c.gates.iter().filter(|g| name(g.cell) == "fa_1").collect();
    assert_eq!(fa.len(), 1, "{:?}", names(&c));
    assert_eq!(fa[0].partners, []);
    assert_eq!(arrivals(&c)[0], 100_000);
    assert!(arrivals(&c)[1] <= 500_000);
}

/// The later arc of each input pin of the cell `name` to its outputs, in fs, by input pin: the
/// cell arcs the mapper reads.
fn worst_arcs(lib: &MatchLib, cell: LibCellId) -> Vec<(u16, Fs)> {
    let c = lib.multi_cells().iter().find(|c| c.cell == cell).unwrap();
    c.inputs
        .iter()
        .map(|&p| {
            let worst = c
                .arcs
                .iter()
                .filter(|a| a.from == p)
                .map(|a| (a.ps * 1000.0).round() as Fs)
                .max()
                .unwrap();
            (p, worst)
        })
        .collect()
}

/// The pin of the cell of `gate` that reads input `late`, and whether it is a fastest pin.
fn late_on_fastest_pin(lib: &MatchLib, gate: &sc_synth::Gate, late: Lit) -> bool {
    let c = lib
        .multi_cells()
        .iter()
        .find(|c| c.cell == gate.cell)
        .unwrap();
    let at = gate
        .inputs
        .iter()
        .position(|l| l.node() == late.node())
        .unwrap();
    let arcs = worst_arcs(lib, gate.cell);
    let mine = arcs.iter().find(|a| a.0 == c.inputs[at]).unwrap().1;
    mine == arcs.iter().map(|a| a.1).min().unwrap()
}

/// The pins of the full adder differ in speed (so the test can fail), and the model of the
/// counter tree reads the same ones.
#[test]
fn the_pins_of_the_full_adder_differ_in_speed() {
    let lib = only(&["fa_1", "ha_1", "inv_1"]);
    let arcs = worst_arcs(&lib, cell("fa_1"));
    assert!(arcs.iter().map(|a| a.1).min() < arcs.iter().map(|a| a.1).max());
    let model = sc_synth::tdm::CounterModel::from_lib(&lib).unwrap();
    let fastest = arcs.iter().map(|a| a.1).min().unwrap();
    let from_model = Fs::try_from(model.fa[2][0].max(model.fa[2][1])).unwrap();
    assert!(
        (fastest - from_model).abs() < 2_000,
        "{fastest} {from_model}"
    );
}

#[test]
fn the_late_input_of_a_full_adder_is_on_a_fastest_pin_whichever_leaf_it_is() {
    let lib = lib();
    for late in 0..3 {
        let (ir, m, inputs, s, co) = adder_in();
        let times = vec![(inputs[late], 300_000)];
        let c = timed_arriving(
            &ir,
            m,
            &lib,
            &real(),
            times,
            vec![(s, 5_000_000), (co, 5_000_000)],
        );
        let fa: Vec<_> = c.gates.iter().filter(|g| name(g.cell) == "fa_1").collect();
        assert_eq!(fa.len(), 1, "{late}: {:?}", names(&c));
        assert!(
            late_on_fastest_pin(&lib, fa[0], inputs[late]),
            "leaf {late}: {:?}",
            fa[0].inputs
        );
    }
}

/// `s = a ^ b`, `c = a & b`.
fn half() -> (BitIr, BModuleId, Vec<Lit>, Lit, Lit) {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = ir.add_input(m, "i", 0).unwrap();
    let b = ir.add_input(m, "i", 1).unwrap();
    let s = ir.xor(m, a, b, None).unwrap();
    let c = ir.and(m, a, b, None).unwrap();
    ir.add_output(m, "s", 0, s).unwrap();
    ir.add_output(m, "c", 0, c).unwrap();
    (ir, m, vec![a, b], s, c)
}

#[test]
fn the_late_input_of_a_half_adder_is_on_a_fastest_pin_whichever_leaf_it_is() {
    let lib = only(&["ha_1", "xor2_1", "inv_1", "nand2_1", "nor2_1", "and2_1"]);
    let mut seen = 0;
    for late in 0..2 {
        let (ir, m, inputs, s, co) = half();
        let c = timed_arriving(
            &ir,
            m,
            &lib,
            &CellLine::new(libs(), &lib, 4.0, false),
            vec![(inputs[late], 300_000)],
            vec![(s, 5_000_000), (co, 5_000_000)],
        );
        let ha: Vec<_> = c.gates.iter().filter(|g| name(g.cell) == "ha_1").collect();
        assert_eq!(ha.len(), 1, "{late}: {:?}", names(&c));
        assert!(
            late_on_fastest_pin(&lib, ha[0], inputs[late]),
            "leaf {late}: {:?}",
            ha[0].inputs
        );
        seen += 1;
    }
    assert_eq!(seen, 2);
}

#[test]
fn the_wiring_is_the_same_at_1_and_8_threads() {
    let lib = lib();
    let run = || {
        let (ir, m, i, s, co) = adder_in();
        let c = timed_arriving(
            &ir,
            m,
            &lib,
            &real(),
            vec![(i[2], 300_000)],
            vec![(s, 5_000_000), (co, 5_000_000)],
        );
        format!("{:?}", c.gates)
    };
    let one = craft_kernel::pool(1).unwrap().install(run);
    let eight = craft_kernel::pool(8).unwrap().install(run);
    assert_eq!(one, eight);
}

/// A model that adds `extra` fs to every pin delay of `target` and leaves the rest as the cell
/// lines have it.
struct Slow {
    inner: CellLine,
    target: LibCellId,
    extra: Fs,
}

impl MatchDelay for Slow {
    fn name(&self) -> &'static str {
        "slow"
    }

    fn pin_delay(&self, cell: LibCellId, pin: u16, load_ff: f64) -> Option<Fs> {
        let d = self.inner.pin_delay(cell, pin, load_ff)?;
        Some(if cell == self.target {
            d + self.extra
        } else {
            d
        })
    }

    fn arc_delay(&self, cell: LibCellId, from: u16, to: u16, load_ff: f64) -> Option<Fs> {
        self.inner.arc_delay(cell, from, to, load_ff)
    }

    fn fanout_delay(&self, load_ff: f64, cell: LibCellId) -> Fs {
        self.inner.fanout_delay(load_ff, cell)
    }

    fn c_ref_ff(&self) -> f64 {
        self.inner.c_ref_ff()
    }
}

/// A full adder over three leaves, the one at `gate_leaf` the AND of two inputs (a node with a
/// choice of cells: the cheap `and2_1`, slow in the model, or `nand2_1` and `inv_1`), the others
/// inputs. Returns the module, the other two leaves and the outputs.
fn adder_over_and(gate_leaf: usize) -> (BitIr, BModuleId, Vec<Lit>, Lit, Lit) {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let pq: Vec<Lit> = (0..2).map(|k| ir.add_input(m, "p", k).unwrap()).collect();
    let others: Vec<Lit> = (0..2).map(|k| ir.add_input(m, "o", k).unwrap()).collect();
    let g = ir.and(m, pq[0], pq[1], None).unwrap();
    let mut leaves = others.clone();
    leaves.insert(gate_leaf, g);
    let x = ir.xor(m, leaves[0], leaves[1], None).unwrap();
    let s = ir.xor(m, x, leaves[2], None).unwrap();
    let ab = ir.and(m, leaves[0], leaves[1], None).unwrap();
    let ac = ir.and(m, leaves[0], leaves[2], None).unwrap();
    let bc = ir.and(m, leaves[1], leaves[2], None).unwrap();
    let t = ir.and(m, ab.not(), ac.not(), None).unwrap();
    let co = ir.and(m, t, bc.not(), None).unwrap().not();
    ir.add_output(m, "s", 0, s).unwrap();
    ir.add_output(m, "c", 0, co).unwrap();
    (ir, m, others, s, co)
}

/// The required times of the delay cover go back through the pins that the wiring puts the
/// leaves on, not through the slots of the group: the cheap but slow cell of an early leaf is
/// refused when the pin it is wired to cannot take it, whichever slot the leaf has.
#[test]
fn the_required_time_of_a_leaf_is_that_of_the_pin_it_is_wired_to() {
    let lib = only(&["fa_1", "and2_1", "nand2_1", "inv_1", "xor2_1", "nor2_1"]);
    let mut with_group = 0;
    for extra in [100_000, 400_000] {
        let model = Slow {
            inner: CellLine::new(libs(), &lib, 4.0, false),
            target: cell("and2_1"),
            extra,
        };
        for gate_leaf in 0..3 {
            for late in 0..2 {
                let (ir, m, others, s, co) = adder_over_and(gate_leaf);
                let arriving = vec![(others[late], 300_000)];
                // Held to 0, every output is relaxed to its pass-D arrival; it must meet it.
                let d = timed_arriving(
                    &ir,
                    m,
                    &lib,
                    &model,
                    arriving.clone(),
                    vec![(s, 0), (co, 0)],
                );
                let at = arrivals(&d);
                for margin in [2_000, 60_000, 200_000] {
                    let req = vec![(s, at[0] + margin), (co, at[1] + margin)];
                    let c = timed_arriving(&ir, m, &lib, &model, arriving.clone(), req.clone());
                    let got = arrivals(&c);
                    assert!(
                        got[0] <= req[0].1 && got[1] <= req[1].1,
                        "extra {extra} leaf {gate_leaf} late {late} margin {margin}: {got:?} against {req:?}: {:?}",
                        names(&c)
                    );
                    with_group += usize::from(names(&c).contains(&"fa_1".to_owned()));
                }
            }
        }
    }
    assert!(with_group > 0, "no cover took the full adder");
}

/// The late input of a full adder is on a fastest pin when the required times bind: just above
/// what pass D reaches, so a wiring that is later on any output misses.
#[test]
fn the_late_input_of_a_full_adder_is_on_a_fastest_pin_under_binding_required_times() {
    let lib = lib();
    for late in 0..3 {
        let (ir, m, inputs, s, co) = adder_in();
        let times = vec![(inputs[late], 300_000)];
        let d = timed_arriving(&ir, m, &lib, &real(), times.clone(), vec![(s, 0), (co, 0)]);
        let at = arrivals(&d);
        let req = vec![(s, at[0] + 1_000), (co, at[1] + 1_000)];
        let c = timed_arriving(&ir, m, &lib, &real(), times, req.clone());
        let fa: Vec<_> = c.gates.iter().filter(|g| name(g.cell) == "fa_1").collect();
        assert_eq!(fa.len(), 1, "{late}: {:?}", names(&c));
        assert!(
            late_on_fastest_pin(&lib, fa[0], inputs[late]),
            "leaf {late}: {:?}",
            fa[0].inputs
        );
        let got = arrivals(&c);
        assert!(got[0] <= req[0].1 && got[1] <= req[1].1, "{got:?} {req:?}");
    }
}

/// The same for a half adder, and the pins of `ha_1` differ in speed in the fixture library, so
/// the test can fail.
#[test]
fn the_late_input_of_a_half_adder_is_on_a_fastest_pin_under_binding_required_times() {
    let lib = only(&["ha_1", "xor2_1", "inv_1", "nand2_1", "nor2_1", "and2_1"]);
    let arcs = worst_arcs(&lib, cell("ha_1"));
    assert!(
        arcs.iter().map(|a| a.1).min() < arcs.iter().map(|a| a.1).max(),
        "the pins of ha_1 do not differ in speed: {arcs:?}"
    );
    let model = CellLine::new(libs(), &lib, 4.0, false);
    for late in 0..2 {
        let (ir, m, inputs, s, co) = half();
        let times = vec![(inputs[late], 300_000)];
        let d = timed_arriving(&ir, m, &lib, &model, times.clone(), vec![(s, 0), (co, 0)]);
        let at = arrivals(&d);
        let req = vec![(s, at[0] + 1_000), (co, at[1] + 1_000)];
        let c = timed_arriving(&ir, m, &lib, &model, times, req.clone());
        let ha: Vec<_> = c.gates.iter().filter(|g| name(g.cell) == "ha_1").collect();
        assert_eq!(ha.len(), 1, "{late}: {:?}", names(&c));
        assert!(
            late_on_fastest_pin(&lib, ha[0], inputs[late]),
            "leaf {late}: {:?}",
            ha[0].inputs
        );
        let got = arrivals(&c);
        assert!(got[0] <= req[0].1 && got[1] <= req[1].1, "{got:?} {req:?}");
    }
}

/// The worst arrival of a demand after pass D.
fn pass_d_worst(c: &Cover) -> Fs {
    c.timing.as_ref().unwrap().worst[0]
}

#[test]
fn with_a_margin_pass_d_takes_no_group_and_a_later_pass_takes_one_that_leaves_the_margin() {
    let (ir, m, s, co) = adder();
    // The group is the faster cover (1,000 and 2,000 fs against 690,816 and 470,527 fs).
    let model = Arcs {
        inner: real(),
        sum: 1_000,
        carry: 2_000,
    };
    let req = vec![(s, 0), (co, 0)];
    // Pass D takes cells of one output, so the outputs are held to 690,816 and 470,527 fs. The
    // group leaves 689,816 and 468,527 fs there, more than the margin.
    let c = timed_guarded(&ir, m, &lib(), &model, Vec::new(), req, Some(400_000));
    assert_eq!(pass_d_worst(&c), 690_816);
    assert_eq!(names(&c), ["fa_1"], "{:?}", c.gates);
    assert_eq!(arrivals(&c), [1_000, 2_000]);
}

#[test]
fn a_cell_whose_family_has_another_drive_is_taken_by_pass_d_whatever_the_margin() {
    let (ir, m, s, co) = adder();
    let model = Arcs {
        inner: real(),
        sum: 1_000,
        carry: 2_000,
    };
    // The library of the test above with a second drive of the full adder: the steps after
    // the cover can size the cell, so the margin does not hold for it and pass D takes it.
    let two = only(&["fa_1", "fa_2", "xor2_1", "inv_1", "nand2_1", "nor2_1"]);
    assert!(!two.multi_one_drive(cell("fa_1")) && !two.multi_one_drive(cell("fa_2")));
    assert!(lib().multi_one_drive(cell("fa_1")));
    assert!(!lib().multi_one_drive(cell("xor2_1")));
    let req = vec![(s, 0), (co, 0)];
    let c = timed_guarded(&ir, m, &two, &model, Vec::new(), req, Some(400_000));
    assert_eq!(pass_d_worst(&c), 2_000);
    assert_eq!(names(&c), ["fa_1"], "{:?}", c.gates);
    assert_eq!(arrivals(&c), [1_000, 2_000]);
}

#[test]
fn a_group_that_leaves_less_than_the_margin_at_one_root_is_refused() {
    let (ir, m, s, co) = adder();
    let model = Arcs {
        inner: real(),
        sum: 1_000,
        carry: 2_000,
    };
    let req = vec![(s, 0), (co, 0)];
    // The carry is held to 470,527 fs, and the group leaves 468,527 fs there: less than the
    // margin. The sum keeps 689,816 fs and takes the cell for its output alone.
    let c = timed_guarded(
        &ir,
        m,
        &lib(),
        &model,
        Vec::new(),
        req.clone(),
        Some(469_000),
    );
    let fa: Vec<_> = c.gates.iter().filter(|g| name(g.cell) == "fa_1").collect();
    assert_eq!(fa.len(), 1, "{:?}", names(&c));
    assert!(
        fa[0].partners.is_empty(),
        "the carry is not an output of the cell"
    );
    assert_eq!(arrivals(&c), [1_000, 470_527]);
    // With a margin that the sum does not keep either, no root takes the cell.
    let c = timed_guarded(
        &ir,
        m,
        &lib(),
        &model,
        Vec::new(),
        req.clone(),
        Some(690_000),
    );
    assert!(!names(&c).contains(&"fa_1".to_owned()), "{:?}", names(&c));
    assert_eq!(arrivals(&c), [690_816, 470_527]);
    // One fs less of margin and the group is taken.
    let c = timed_guarded(&ir, m, &lib(), &model, Vec::new(), req, Some(468_527));
    assert_eq!(names(&c), ["fa_1"], "{:?}", c.gates);
}

#[test]
fn an_output_with_no_required_time_takes_the_group_whatever_the_margin() {
    let (ir, m, _, _) = adder();
    // No output is constrained: no root is inside a critical range.
    let c = timed_guarded(
        &ir,
        m,
        &lib(),
        &real(),
        Vec::new(),
        Vec::new(),
        Some(10_000_000),
    );
    assert_eq!(names(&c), ["fa_1"], "{:?}", c.gates);
}

#[test]
fn a_root_that_no_other_cell_implements_takes_the_group_inside_the_margin() {
    let (ir, m, s, co) = adder();
    // No cell of one output computes the sum: the library has no XOR cell.
    let lib = only(&["fa_1", "inv_1", "nand2_1", "nor2_1"]);
    let model = CellLine::new(libs(), &lib, 4.0, false);
    let c = timed_guarded(
        &ir,
        m,
        &lib,
        &model,
        Vec::new(),
        vec![(s, 0), (co, 0)],
        Some(10_000_000),
    );
    let fa: Vec<_> = c.gates.iter().filter(|g| name(g.cell) == "fa_1").collect();
    assert_eq!(fa.len(), 1, "{:?}", c.gates);
    // The carry has cells of its own and is inside the margin: it stays off the group.
    assert!(fa[0].partners.is_empty(), "{:?}", c.gates);
}

/// A full adder as the pass `tree_arrival` builds one (`tdm::gate_counter`: the sum is
/// `(a ^ b) ^ c` and the carry `a & b | c & (a ^ b)`), with the late input `late`.
fn counter_in(late: usize) -> (BitIr, BModuleId, Vec<Lit>, Lit, Lit) {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let i: Vec<Lit> = (0..3).map(|k| ir.add_input(m, "i", k).unwrap()).collect();
    // The plan puts the latest signal on the third input, the fast pin of the gates.
    let mut ins = [i[0], i[1], i[2]];
    ins.swap(late, 2);
    let (s, co) = {
        let mut sink = sc_synth::adders::BitSink::new(&mut ir, m, None);
        let s = sc_synth::tdm::gate_counter(&mut sink, false, ins, sc_synth::tdm::CounterOut::Sum)
            .unwrap();
        let co =
            sc_synth::tdm::gate_counter(&mut sink, false, ins, sc_synth::tdm::CounterOut::Carry)
                .unwrap();
        (s, co)
    };
    ir.add_output(m, "s", 0, s).unwrap();
    ir.add_output(m, "c", 0, co).unwrap();
    (ir, m, i, s, co)
}

/// The counters of the pass `tree_arrival` are full adder cells in the delay cover, and the late
/// input is on a fastest pin of the cell whatever its node number: the mapper binds the pins by
/// arrival, so the order of the gates decides no pin.
#[test]
fn the_late_input_of_a_counter_of_the_arrival_tree_is_on_a_fastest_pin() {
    let lib = lib();
    for late in 0..3 {
        let (ir, m, inputs, s, co) = counter_in(late);
        let times = vec![(inputs[late], 300_000)];
        let c = timed_arriving(
            &ir,
            m,
            &lib,
            &real(),
            times,
            vec![(s, 5_000_000), (co, 5_000_000)],
        );
        let fa: Vec<_> = c.gates.iter().filter(|g| name(g.cell) == "fa_1").collect();
        assert_eq!(fa.len(), 1, "{late}: {:?}", names(&c));
        assert!(
            late_on_fastest_pin(&lib, fa[0], inputs[late]),
            "leaf {late}: {:?}",
            fa[0].inputs
        );
    }
}
