//! Groups in the delay cover: a root on a group arrives by the arc of its own output, pass D
//! takes the group only where it arrives no later, the area passes only where every used root
//! meets its required time.

#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    clippy::cast_possible_truncation,
    reason = "tests; a, b, c are circuit nodes"
)]

use sc_bit::{BModuleId, BitIr, Lit};
use sc_check::comb_cut;
use sc_core::id::LibCellId;
use sc_synth::map::multi::find;
use sc_synth::timing::NoWire;
use sc_synth::{
    CellLine, Cover, CutRank, CutTimes, DelayRun, DontUse, Fs, MapOpts, MatchDelay, MatchLib,
    ModuleTimes, Relax, Timed, cover_timed_groups, enumerate_timed_slots, map_design_timed,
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
    (ir, m, s, co)
}

/// A model whose arcs into the outputs `SUM` and `COUT` of `fa_1` are `sum` and `carry`
/// femtoseconds and whose other delays are the cell lines.
struct Arcs {
    inner: CellLine,
    sum: Fs,
    carry: Fs,
}

impl MatchDelay for Arcs {
    fn name(&self) -> &str {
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
    let times = ModuleTimes {
        inputs: Vec::new(),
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
    assert!(groups.iter().any(|g| g.size == 3), "{groups:?}");
    let t = Timed {
        model,
        wire: &NoWire,
        times: &times,
        sink_caps: None,
        relax: Relax::PerOutput,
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
    // The forward check covers every output: each demand is held to a time and meets it.
    let t = c.timing.as_ref().unwrap();
    assert_eq!(t.arrival.len(), 2);
    assert!(t.arrival.iter().zip(&t.required).all(|(a, r)| a.1 <= r.1));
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
    assert!(fa[0].partners.is_empty());
    assert_eq!(arrivals(&c)[0], 100_000);
    assert!(arrivals(&c)[1] <= 500_000);
}

/// Six modules with a growing number of full adders.
fn adders_design() -> BitIr {
    let mut ir = BitIr::new();
    for k in 0..6u32 {
        let m = ir.add_module(&format!("m{k}"));
        let i: Vec<Lit> = (0..3 * (k + 1))
            .map(|j| ir.add_input(m, "i", j).unwrap())
            .collect();
        for (n, w) in i.chunks(3).enumerate() {
            let x = ir.xor(m, w[0], w[1], None).unwrap();
            let s = ir.xor(m, x, w[2], None).unwrap();
            let ab = ir.and(m, w[0], w[1], None).unwrap();
            let ac = ir.and(m, w[0], w[2], None).unwrap();
            let bc = ir.and(m, w[1], w[2], None).unwrap();
            let t = ir.and(m, ab.not(), ac.not(), None).unwrap();
            let c = ir.and(m, t, bc.not(), None).unwrap().not();
            ir.add_output(m, "s", n as u32, s).unwrap();
            ir.add_output(m, "c", n as u32, c).unwrap();
        }
    }
    ir
}

#[test]
fn the_delay_map_takes_groups_only_with_the_knob_and_does_not_depend_on_the_thread_count() {
    let ir = adders_design();
    let model = CellLine::new(libs(), super::map::match_lib(), 4.0, true);
    let times: Vec<(BModuleId, ModuleTimes)> = ir
        .modules()
        .into_iter()
        .map(|m| (m, ModuleTimes::default()))
        .collect();
    let (ir_r, model_r, times_r) = (&ir, &model, &times);
    let run = |on: bool| {
        move || {
            let mut db = super::map::new_db();
            let mut t = db.begin();
            let delay = DelayRun {
                model: model_r,
                wire: &NoWire,
                times: times_r,
                rank: CutRank::Arrival { area_slot: true },
                relax: Relax::PerOutput,
            };
            let opts = MapOpts {
                multi_output: on,
                ..MapOpts::default()
            };
            let out = map_design_timed(
                ir_r,
                super::map::match_lib(),
                libs(),
                &opts,
                &mut t,
                Some(&delay),
                &|_, _| {},
            )
            .unwrap();
            (out.pairs, out.stats.clone(), format!("{:?}", out.timing))
        }
    };
    let off = run(false)();
    assert_eq!((off.0.taken, off.0.taken_pairs), (0, 0));
    let first = sc_kernel::determinism_check(run(true));
    assert_eq!((first.0.taken, first.0.taken_pairs), (21, 21));
    assert!(
        first.1.gates < off.1.gates,
        "{} {}",
        first.1.gates,
        off.1.gates
    );
    for threads in [1, 8] {
        assert_eq!(
            sc_kernel::pool(threads).unwrap().install(run(true)),
            first,
            "{threads}"
        );
    }
}
