//! The final adder from an arrival profile (`sc_synth::prefix_profile`).
#![allow(
    clippy::many_single_char_names,
    clippy::cast_precision_loss,
    clippy::cast_possible_wrap,
    clippy::cast_possible_truncation,
    reason = "test code over bit positions and widths"
)]

use sc_synth::adders::{AdderPorts, BuildError, build_adder_with, check_adder, graph_module};
use sc_synth::matchlib::npn::canonical;
use sc_synth::prefix::{AdderArch, PrefixGraph};
use sc_synth::prefix_enum::{Levels, Options, enumerate};
use sc_synth::prefix_profile::{
    Bounds, Candidate, EPSILON, GENERATE_TABLE, GateDelays, Gp, KEEP, OFFERED, ProfileFault,
    arrival_levels, candidates, choose_ranked, delay, fanout_sweep, leaves, levels_from,
    output_levels, profile_graphs, required_levels,
};
use sc_synth::{CellLine, MatchDelay};

use crate::common::fixture;

/// `unwrap` for a test, with the one place that panics.
trait Must<T> {
    fn must(self) -> T;
}

impl<T> Must<T> for Option<T> {
    fn must(self) -> T {
        match self {
            Some(v) => v,
            None => panic!("a value was expected"),
        }
    }
}

impl<T, E: std::fmt::Debug> Must<T> for Result<T, E> {
    fn must(self) -> T {
        match self {
            Ok(v) => v,
            Err(e) => panic!("{e:?}"),
        }
    }
}

/// The arrival profiles of the tests in the units of `GateDelays::units` (a level is 2), for `m`
/// positions.
fn profile(kind: &str, m: usize) -> Vec<u64> {
    let span = u64::from(m.max(2).ilog2()) + 1;
    (0..m)
        .map(|i| {
            let r = (i as u64 * span) / (m.max(2) as u64 - 1).max(1);
            2 * match kind {
                "ramp_up" => r,
                "ramp_down" => span - r,
                // The trapezoid of a counter tree: the middle arrives last.
                "trapezoid" => {
                    let t = (2 * i as u64 * span) / (m as u64).max(1);
                    t.min(2 * span - t)
                }
                "late_msb" if i >= m - m / 4 => 3 * span,
                "late_lsb" if i < m / 4 => 3 * span,
                _ => 0,
            }
        })
        .collect()
}

const KINDS: [&str; 6] = [
    "flat",
    "ramp_up",
    "ramp_down",
    "trapezoid",
    "late_msb",
    "late_lsb",
];

/// Every position's top cell covers exactly the positions `0..=i`.
fn covers(g: &PrefixGraph) -> bool {
    let m = g.positions();
    let mut span: Vec<(usize, usize)> = (0..m).map(|i| (i, i)).collect();
    for &(hi, lo) in &g.combs {
        let (h, l) = (span[hi], span[lo]);
        if l.1 + 1 != h.0 {
            return false;
        }
        span.push((l.0, h.1));
    }
    g.top.iter().enumerate().all(|(i, &c)| span[c] == (0, i))
}

/// One level in the units of `GateDelays::units` (one gate; a serial step is two levels).
const UNIT: u64 = 1;

fn bounds(d: &GateDelays, fanout: usize, fault: ProfileFault) -> Bounds<'_> {
    Bounds {
        delays: d,
        fanout,
        unit: UNIT,
        required: None,
        extra_levels: 1,
        // A small search: the tests check the properties of every graph, not the quality of the
        // search, which `the_default_search_reaches_the_levels_of_sklansky` and the bench measure.
        epsilon: 8,
        keep: 16,
        offered: OFFERED,
        fault,
    }
}

fn adds(g: &PrefixGraph, m: usize, name: &str) {
    let (ir, module, a, b, outs) = graph_module(g, m).must();
    let ports = AdderPorts {
        a: &a,
        b: &b,
        c: craft_bit::Lit::FALSE,
        outs: &outs,
    };
    let n = check_adder(&ir, module, &ports, name, 1).must();
    // Every pattern up to 16 inputs.
    assert_eq!(n, 1u64 << (2 * m).max(6), "{name} {m}");
}

#[test]
fn every_generated_graph_adds_exhaustively_up_to_16_bits() {
    let d = GateDelays::units();
    for m in 2..=8usize {
        for kind in KINDS {
            for fanout in [3usize, 4, 8] {
                let arrive = profile(kind, m);
                for c in candidates(&arrive, &bounds(&d, fanout, ProfileFault::None)) {
                    adds(&c.graph, m, kind);
                }
            }
        }
    }
}

#[test]
fn every_generated_graph_is_a_prefix_graph_from_2_to_130_positions() {
    // The enumeration of every width with the bounds of the adder (fanout 8, one track), a small
    // beam and the first level bound that has a graph.
    for m in 2..=130usize {
        let arrival = vec![0u32; m];
        let opts = Options {
            keep: Some(8),
            fanout: 8,
            one_track: true,
            ..Options::default()
        };
        let mut found = None;
        for level in m.ilog2()..=m as u32 + 2 {
            let required = vec![level.max(1); m];
            if let Some(f) = enumerate(
                Levels {
                    arrival: &arrival,
                    required: &required,
                },
                opts,
            ) {
                found = Some(f);
                break;
            }
        }
        let f = found.must();
        for g in &f.graphs {
            assert!(covers(g), "m {m}");
            assert!(g.max_readers() <= 8 && g.tracks() <= 1, "m {m}");
        }
    }
}

/// The first graph over the widths and profiles that has a cell with more readers than the
/// fanout or more than one wiring track.
fn bounds_hold(fault: ProfileFault, widths: &[usize], fanouts: &[usize]) -> Result<(), String> {
    let d = GateDelays::units();
    for &m in widths {
        for kind in KINDS {
            for &f in fanouts {
                let arrive = profile(kind, m);
                for g in profile_graphs(&arrive, &bounds(&d, f, fault)) {
                    if g.max_readers() > f {
                        return Err(format!("{kind} m {m} f {f}: readers {}", g.max_readers()));
                    }
                    if g.tracks() > 1 {
                        return Err(format!("{kind} m {m} f {f}: tracks {}", g.tracks()));
                    }
                }
            }
        }
    }
    Ok(())
}

#[test]
fn fanout_never_above_the_bound_and_no_wire_tracks() {
    let widths: Vec<usize> = (2..=24).collect();
    bounds_hold(ProfileFault::None, &widths, &[3, 8]).must();
    bounds_hold(ProfileFault::None, &[32, 53], &[8, 16]).must();
}

#[test]
fn the_bound_check_sees_a_builder_that_skips_the_bounds() {
    // Mutation `SkipBounds`: the enumeration gets no bound on the fanout or the tracks; the check
    // above must fail on it.
    let widths: Vec<usize> = (2..=40).collect();
    assert!(bounds_hold(ProfileFault::SkipBounds, &widths, &[3]).is_err());
}

/// A case with late most significant bits: the levels the late bit passes and the model delay of
/// the graph of least delay, and the same for the graphs of a flat profile.
fn late_case(fault: ProfileFault) -> (u32, u64, u32) {
    let d = GateDelays::units();
    let m = 32;
    let arrive: Vec<u64> = (0..m).map(|i| if i >= 24 { 10 } else { 0 }).collect();
    let real = leaves(&arrive, &d);
    let best = |graphs: Vec<PrefixGraph>| {
        graphs
            .into_iter()
            .min_by_key(|g| (delay(g, &real, &d), g.combs.len()))
            .must()
    };
    let g = best(profile_graphs(&arrive, &bounds(&d, 8, fault)));
    let flat = vec![0u64; m];
    let h = best(profile_graphs(&flat, &bounds(&d, 8, ProfileFault::None)));
    let late = |g: &PrefixGraph| (24..m).map(|i| levels_from(g, i)).max().must();
    (late(&g), delay(&g, &real, &d), late(&h))
}

#[test]
fn late_most_significant_bits_meet_fewer_levels() {
    let (late_levels, delay_late, equal_levels) = late_case(ProfileFault::None);
    assert!(
        late_levels < equal_levels,
        "levels {late_levels} against {equal_levels}"
    );
    let d = GateDelays::units();
    let arrive: Vec<u64> = (0..32).map(|i| if i >= 24 { 10 } else { 0 }).collect();
    let flat = profile_graphs(&vec![0u64; 32], &bounds(&d, 8, ProfileFault::None));
    let real = leaves(&arrive, &d);
    let equal_delay = flat.iter().map(|g| delay(g, &real, &d)).min().must();
    assert!(delay_late < equal_delay, "{delay_late} {equal_delay}");
}

#[test]
fn a_builder_that_ignores_the_profile_is_seen_by_the_late_case() {
    // Mutation `IgnoreProfile`: the graphs are those of equal arrivals, so the late bits pass as
    // many levels as in the graphs of the flat profile.
    let (late_levels, _, equal_levels) = late_case(ProfileFault::IgnoreProfile);
    assert_eq!(late_levels, equal_levels);
    let (built_levels, _, _) = late_case(ProfileFault::None);
    assert!(built_levels < late_levels);
}

#[test]
fn arrival_times_become_levels_of_one_carry_path() {
    let d = GateDelays::units();
    // The earliest bit is level 0 and a time is rounded up to a whole level of `unit`.
    assert_eq!(
        arrival_levels(&[10, 10, 11, 13, 14], 2),
        vec![0, 0, 1, 2, 2]
    );
    assert_eq!(arrival_levels(&[10, 11, 12], 4), vec![0, 1, 1]);
    assert_eq!(arrival_levels(&[], 2), Vec::<u32>::new());
    // A required time is the levels above the earliest arrival less the leaf generate and the sum
    // gate, rounded down, and 0 when it is needed too early.
    let lead = d.leaf_g + d.sum;
    assert_eq!(
        required_levels(&[lead + 10, lead + 11, lead], &[0, 5], &d, 2),
        vec![5, 5, 0]
    );
    assert_eq!(required_levels(&[1], &[0], &d, 2), vec![0]);
}

#[test]
fn each_output_gets_the_level_of_its_required_time() {
    let d = GateDelays::units();
    let m = 16;
    let lead = d.leaf_g + d.sum;
    // The four lowest outputs are needed at 6 levels, the others at 12.
    let level_of = |k: usize| if k < 4 { 6u32 } else { 12 };
    let times: Vec<u64> = (0..m)
        .map(|k| lead + UNIT * u64::from(level_of(k)))
        .collect();
    let arrive = vec![0u64; m];
    let mut b = bounds(&d, 8, ProfileFault::None);
    b.required = Some(&times);
    let graphs = profile_graphs(&arrive, &b);
    assert_ne!(graphs.len(), 0);
    for g in &graphs {
        for (k, l) in output_levels(g, &vec![0; m]).into_iter().enumerate() {
            assert!(l <= level_of(k), "output {k} at level {l}");
        }
    }
    // One bound for all outputs at the tighter level has no graph where the looser one has: the
    // outputs differ only by their required times.
    let all_tight: Vec<u64> = vec![lead + UNIT * 6; m];
    b.required = Some(&all_tight);
    assert_eq!(profile_graphs(&arrive, &b).len(), 0);
}

#[test]
fn the_levels_of_a_graph_follow_the_recurrence_of_held_and_spirkl() {
    // Ripple: the first cell reads input 0 as its low operand (2), then 2 for each low operand.
    let ripple = AdderArch::Ripple.graph(8);
    assert_eq!(output_levels(&ripple, &[0; 8]).last().copied(), Some(14));
    assert_eq!(output_levels(&ripple, &[0; 8])[0], 0);
    // A late high operand costs 1 and a late low operand 2.
    let g = PrefixGraph {
        combs: vec![(1, 0)],
        top: vec![0, 2],
    };
    assert_eq!(output_levels(&g, &[0, 5]), vec![0, 6]);
    assert_eq!(output_levels(&g, &[5, 0]), vec![5, 7]);
}

#[test]
fn the_offered_graphs_of_a_search_are_in_order_of_model_delay_under_the_arrivals() {
    let d = GateDelays::units();
    let arrive = profile("late_msb", 24);
    let graphs = profile_graphs(&arrive, &bounds(&d, 8, ProfileFault::None));
    let real = leaves(&arrive, &d);
    let first: Vec<u64> = graphs
        .iter()
        .take(OFFERED)
        .map(|g| delay(g, &real, &d))
        .collect();
    assert_eq!(first.len(), OFFERED);
    assert!(first.windows(2).all(|w| w[0] <= w[1]), "{first:?}");
}

#[test]
fn the_default_search_reaches_the_levels_of_sklansky() {
    // Equal arrivals, 32 positions and 16 readers: Sklansky has 10 levels of the recurrence; the
    // search with 64 graphs for each size stops at 11 (the measurement of `KEEP`).
    let d = GateDelays::units();
    let m = 32;
    let arrive = vec![0u64; m];
    let mut b = bounds(&d, 16, ProfileFault::None);
    b.epsilon = EPSILON;
    b.keep = KEEP;
    let sklansky = output_levels(&AdderArch::Sklansky.graph(m), &vec![0; m])
        .into_iter()
        .max()
        .must();
    assert_eq!(sklansky, 10);
    let least = profile_graphs(&arrive, &b)
        .iter()
        .map(|g| output_levels(g, &vec![0; m]).into_iter().max().must())
        .min()
        .must();
    assert!(least <= sklansky, "{least} levels");
}

#[test]
fn the_default_delta_reaches_fewer_levels_under_a_rising_and_falling_profile() {
    // The trapezoid of a counter tree at 32 positions and 8 readers: the least level the search
    // reaches is 19 with `Delta` 64 and 22 with `Delta` 8 (and the same with 16 or 256 graphs for
    // each size).
    let d = GateDelays::units();
    let m = 32;
    let arrive = profile("trapezoid", m);
    let arrival: Vec<u32> = arrive.iter().map(|&t| u32::try_from(t).must()).collect();
    let least = |epsilon: u32| {
        let mut b = bounds(&d, 8, ProfileFault::None);
        b.epsilon = epsilon;
        b.keep = KEEP;
        profile_graphs(&arrive, &b)
            .iter()
            .map(|g| output_levels(g, &arrival).into_iter().max().must())
            .min()
            .must()
    };
    assert_eq!(least(EPSILON), 19);
    assert_eq!(least(8), 22);
}

#[test]
fn the_number_of_graphs_offered_by_a_search_is_the_bound() {
    let d = GateDelays::units();
    let arrive = profile("late_msb", 16);
    let count = |offered: usize| {
        let mut b = bounds(&d, 4, ProfileFault::None);
        b.offered = offered;
        profile_graphs(&arrive, &b).len()
    };
    let (two, six) = (count(2), count(6));
    assert!(two < six, "{two} {six}");
    // Each search offers at most the bound: the sweep of 4, 2 and the next levels is at most
    // 3 searches of 2 levels each.
    assert!(two <= 3 * 2 * 2, "{two}");
}

#[test]
fn the_fanout_sweep_halves_the_bound_down_to_two() {
    assert_eq!(fanout_sweep(16), vec![16, 8, 4, 2]);
    assert_eq!(fanout_sweep(8), vec![8, 4, 2]);
    assert_eq!(fanout_sweep(5), vec![5, 2]);
    assert_eq!(fanout_sweep(3), vec![3]);
    assert_eq!(fanout_sweep(1), vec![1]);
    // The graphs of the smaller bounds are offered: at a bound of 16 some graph has at most 2
    // readers of a cell, which no graph of the least size at 16 readers has.
    let d = GateDelays::units();
    let graphs = profile_graphs(&profile("flat", 16), &bounds(&d, 16, ProfileFault::None));
    assert!(graphs.iter().any(|g| g.max_readers() <= 2));
}

#[test]
fn ranking_follows_the_gate_delay_and_not_the_depth() {
    let d = GateDelays::units();
    // Under a profile two graphs of the catalogue are in the other order by depth and by delay.
    let mut seen = 0;
    for m in [16usize, 24, 32] {
        for kind in KINDS {
            let arrive = profile(kind, m);
            let real = leaves(&arrive, &d);
            let graphs: Vec<PrefixGraph> = AdderArch::catalogue(m)
                .into_iter()
                .map(|a| a.graph(m))
                .filter(|g| g.max_readers() <= 8 && g.tracks() <= 1)
                .collect();
            for x in &graphs {
                for y in &graphs {
                    if x.depth() < y.depth() && delay(x, &real, &d) > delay(y, &real, &d) {
                        seen += 1;
                    }
                }
            }
        }
    }
    assert!(seen > 0, "no pair where depth misranks");
}

#[test]
fn the_delays_of_a_library_are_those_of_the_cells_of_the_functions() {
    let lib = fixture::match_lib();
    let libs = fixture::libs();
    let line = CellLine::new(libs, lib, 4.0, true);
    let pin = |c, p| {
        line.pin_delay(c, p, 0.0)
            .map(|x| u64::try_from(x).unwrap_or(0))
    };
    // The load of a net is a function of the cell that drives it: the identity of the cell is in
    // the number.
    let load = |c: craft_core::id::LibCellId, n: usize| u64::from(c.raw()) * 1000 + n as u64;
    let d = GateDelays::from_lib(lib, &pin, &load).must();
    assert!(d.leaf_p > d.leaf_g, "an xor is slower than an and: {d:?}");
    // The cell of the generate computes `g | p & g'` up to the NPN class, not a multiplexer.
    let cell = GateDelays::generate_cell(lib).must();
    let (k, tt) = lib.cell_function(cell).must();
    assert_eq!(k, 3);
    assert_eq!(canonical(tt, 3).0, canonical(GENERATE_TABLE, 3).0);
    let mux = 0xCA;
    assert_ne!(
        canonical(tt, 3).0,
        canonical(mux, 3).0,
        "the cell is a multiplexer"
    );
    // The three delays of the cell are the delays of its three pins.
    assert!(
        d.g_hi != d.g_lo || d.g_p != d.g_lo,
        "one delay for every pin: {d:?}"
    );
    // The load of each net is by its driver: the generate cell, the AND of the leaf generate and
    // of the prefix propagate (one cell), and the XOR of the leaf propagate.
    assert_eq!(d.load.cell_g[3], u64::from(cell.raw()) * 1000 + 3);
    assert_eq!(d.load.leaf_g, d.load.cell_p);
    assert_ne!(d.load.leaf_g, d.load.leaf_p);
    assert_ne!(d.load.leaf_g, d.load.cell_g);
    assert_ne!(GateDelays::units(), d);
}

#[test]
fn the_pins_of_the_generate_cell_take_their_delay_by_the_leaf_they_read() {
    let lib = fixture::match_lib();
    // The delay of a pin is its number, so the delay of a leaf names the pin that reads it.
    let by_pin = |_c, p: u16| Some(1000 * (u64::from(p) + 1));
    let d = GateDelays::from_lib(lib, &by_pin, &|_, _| 0).must();
    let all = lib.matches(GENERATE_TABLE, 3);
    let m = all
        .iter()
        .find(|m| m.in_neg == 0 && !m.out_neg)
        .or_else(|| all.first())
        .must();
    let mut pins = lib.var_pins(m.cell).must().to_vec();
    pins.sort_unstable();
    let of_leaf = |leaf: u8| {
        let slot = m.perm.iter().take(3).position(|&x| x == leaf).must();
        1000 * (u64::from(pins[slot]) + 1)
    };
    assert_eq!(
        (d.g_hi, d.g_p, d.g_lo),
        (of_leaf(0), of_leaf(1), of_leaf(2))
    );
}

#[test]
fn a_prefix_cell_reads_its_low_operand_through_two_gates_and_its_high_one_through_one() {
    let d = GateDelays::units();
    let (hi, lo) = (Gp { g: 5, p: 4 }, Gp { g: 3, p: 2 });
    // g = max(hi.g + 1, hi.p + 2, lo.g + 2), p = max(hi.p, lo.p) + 1 (Held and Spirkl, Fig. 1).
    assert_eq!(Gp::cell(hi, lo, &d), Gp { g: 6, p: 5 });
    // The low operand late: it is the one that costs two.
    assert_eq!(
        Gp::cell(Gp { g: 1, p: 0 }, Gp { g: 9, p: 8 }, &d),
        Gp { g: 11, p: 9 }
    );
    assert_eq!(
        Gp::cell(Gp { g: 9, p: 8 }, Gp { g: 1, p: 0 }, &d),
        Gp { g: 10, p: 9 }
    );
}

#[test]
fn a_net_with_many_readers_is_slower_than_one_with_few() {
    // The load term: Sklansky has cells that many cells read, Kogge-Stone has none; with a delay
    // per reader the gap of the two grows.
    let mut d = GateDelays::units();
    let m = 32;
    let leaf = leaves(&vec![0; m], &d);
    let sk = AdderArch::Sklansky.graph(m);
    let ks = AdderArch::KoggeStone.graph(m);
    let gap = |d: &GateDelays| delay(&sk, &leaf, d) as i64 - delay(&ks, &leaf, d) as i64;
    let before = gap(&d);
    let table: Vec<u64> = (0..=160u64).map(|n| 3 * n).collect();
    d.load.cell_g = table.clone();
    d.load.cell_p = table;
    assert!(gap(&d) > before + 30, "{} {before}", gap(&d));
    // A load on the leaves only does not change the gap by the cells' readers: the term is keyed
    // by the driver.
    let mut e = GateDelays::units();
    e.load.leaf_p = (0..=160u64).map(|n| 3 * n).collect();
    let spread = (gap(&e) - before).abs();
    assert!(spread < 30, "{spread}");
}

#[test]
fn a_graph_with_the_wrong_number_of_positions_is_an_error_not_a_panic() {
    let g = AdderArch::BrentKung.graph(5);
    let Err(d) = graph_module(&g, 4) else {
        panic!("a graph of 5 positions built an adder of 4")
    };
    assert_eq!(d.code().as_str(), "SYN0435");
    assert_eq!(
        d.message,
        "a graph of 5 positions cannot add operands of 4 positions"
    );
    // Through the builder: positions of the graph against the live positions of the operands.
    let mut ir = craft_bit::BitIr::new();
    let m = ir.add_module("m");
    let a: Vec<craft_bit::Lit> = (0..4).map(|i| ir.add_input(m, "a", i).must()).collect();
    let b: Vec<craft_bit::Lit> = (0..4).map(|i| ir.add_input(m, "b", i).must()).collect();
    let mut s = sc_synth::adders::BitSink::new(&mut ir, m, None);
    let r = build_adder_with(&mut s, &g, &a, &b, craft_bit::Lit::FALSE, true);
    assert!(matches!(
        r,
        Err(BuildError::Positions { graph: 5, live: 4 })
    ));
}

#[test]
fn max_readers_counts_the_cells_that_read_a_cell() {
    // Cells 0..3 are the leaves; cell 3 = (1, 0), cell 4 = (2, 0), cell 5 = (3, 0): the leaf 0 is
    // read three times, the leaves 1 and 2 and the cell 3 once.
    let g = PrefixGraph {
        combs: vec![(1, 0), (2, 0), (3, 0)],
        top: vec![0, 3, 4],
    };
    assert_eq!(g.max_readers(), 3);
    // A graph with no cell has no reader.
    let h = PrefixGraph {
        combs: Vec::new(),
        top: vec![0],
    };
    assert_eq!(h.max_readers(), 0);
    // The Kogge-Stone graph of 8 positions: every cell is read by two cells, a leaf by one more as
    // the high operand.
    assert_eq!(AdderArch::KoggeStone.graph(8).max_readers(), 3);
    assert_eq!(AdderArch::Ripple.graph(8).max_readers(), 1);
}

#[test]
fn the_ranking_by_the_kit_sees_every_regular_form_within_the_bounds() {
    let d = GateDelays::units();
    for m in [8usize, 24, 53] {
        for kind in KINDS {
            let arrive = profile(kind, m);
            let b = bounds(&d, 8, ProfileFault::None);
            let c = candidates(&arrive, &b);
            for a in AdderArch::catalogue(m) {
                let g = a.graph(m);
                if g.max_readers() <= 8 && g.tracks() <= 1 {
                    assert!(
                        c.iter().any(|x| x.arch == Some(a)),
                        "{kind} {m} {}",
                        a.name()
                    );
                }
            }
            // Every candidate meets the bounds and is a prefix graph.
            for x in &c {
                assert!(x.graph.max_readers() <= 8 && x.graph.tracks() <= 1);
                assert!(covers(&x.graph));
            }
            // The rank decides, not the model: the first candidate by one rank, the last by the
            // reverse.
            let n = c.len();
            let idx = |x: &Candidate| c.iter().position(|y| y.graph == x.graph).must();
            let first = choose_ranked(&arrive, &b, &|x| Some((idx(x) as u64, 0.0))).must();
            let last = choose_ranked(&arrive, &b, &|x| Some(((n - idx(x)) as u64, 0.0))).must();
            assert_eq!(first.graph, c[0].graph);
            assert_eq!(last.graph, c[n - 1].graph);
        }
    }
}

#[test]
fn the_graphs_are_the_same_at_one_and_eight_threads() {
    let d = GateDelays::units();
    let run = || {
        let mut out = Vec::new();
        for m in [24usize, 53] {
            for kind in KINDS {
                let c = candidates(&profile(kind, m), &bounds(&d, 8, ProfileFault::None));
                out.push(format!(
                    "{kind} {m} {:?}",
                    c.iter()
                        .map(|x| (x.model, x.graph.combs.clone()))
                        .collect::<Vec<_>>()
                ));
            }
        }
        out
    };
    let one = craft_kernel::run_at(1, run).must();
    let eight = craft_kernel::run_at(8, run).must();
    assert_eq!(one, eight);
    assert_eq!(one, run());
}
