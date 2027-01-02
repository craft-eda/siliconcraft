//! The bottom-up enumeration of prefix graphs (`sc_synth::prefix_enum`, Roy et al. TCAD 2014).
//!
//! The sizes of the paper are Tables I to III (uniform arrivals, `n` bits at `L` levels) and
//! Table VI and Fig. 15 (a bound on the fanout) of \[@roy14adder\]. The cells that this code
//! reproduces are asserted equal; the cells it does not are pinned at what it finds and never
//! below the size that the paper proves least, so a change that moves one is seen.
#![allow(
    clippy::many_single_char_names,
    reason = "test code over bit positions and widths"
)]

use sc_synth::prefix::PrefixGraph;
use sc_synth::prefix_enum::{Found, Levels, MAX_LEVEL, Options, enumerate, restriction_points};

/// The settings of the paper for uniform arrivals: `Delta = 3`, `R = 1`, every graph kept and the
/// prefix structure restriction at the points of `restriction_points`.
fn paper() -> Options {
    Options {
        structure: true,
        ..Options::default()
    }
}

fn uniform(n: usize, level: u32, opts: Options) -> Option<Found> {
    let arrival = vec![0u32; n];
    let required = vec![level; n];
    enumerate(
        Levels {
            arrival: &arrival,
            required: &required,
        },
        opts,
    )
}

fn size(n: usize, level: u32, opts: Options) -> Option<usize> {
    uniform(n, level, opts).map(|f| f.size)
}

fn some<T>(x: Option<T>) -> T {
    match x {
        Some(v) => v,
        None => panic!("no graph"),
    }
}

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

/// The level of every output of a graph from the arrival levels of its inputs.
fn output_levels(g: &PrefixGraph, arrival: &[u32]) -> Vec<u32> {
    let mut lv: Vec<u32> = arrival.to_vec();
    for &(hi, lo) in &g.combs {
        lv.push(1 + lv[hi].max(lv[lo]));
    }
    g.top.iter().map(|&c| lv[c]).collect()
}

/// The most levels on a path from input `pos` to an output.
fn levels_from(g: &PrefixGraph, pos: usize) -> u32 {
    let m = g.positions();
    let mut longest: Vec<Option<u32>> = vec![None; m + g.combs.len()];
    longest[pos] = Some(0);
    for (k, &(hi, lo)) in g.combs.iter().enumerate() {
        let from = [hi, lo].into_iter().filter_map(|x| longest[x]).max();
        longest[m + k] = from.map(|v| v + 1);
    }
    g.top.iter().filter_map(|&c| longest[c]).max().unwrap_or(0)
}

#[test]
fn table_i_of_the_paper_is_reproduced() {
    // n, L = ceil(log2 n), the size of the paper.
    for &(n, l, s) in &[(16usize, 4u32, 31usize), (24, 5, 45), (32, 5, 74)] {
        assert_eq!(size(n, l, paper()), Some(s), "n {n}");
    }
    // 128 bits: the restriction on all columns (the point of a power of two at `log2 n` levels;
    // the other points of `paper()` only add run time).
    let all = Options {
        restrict_below: Some(128),
        ..Options::default()
    };
    assert_eq!(size(128, 7, all), Some(364));
}

#[test]
fn wide_table_i_of_the_paper_is_reproduced() {
    for &(n, l, s) in &[(48usize, 6u32, 102usize), (64, 6, 167)] {
        assert_eq!(size(n, l, paper()), Some(s), "n {n}");
    }
}

#[test]
fn the_optimum_graphs_of_a_power_of_two_width_are_all_found() {
    // With no limit on the graphs kept, the optimum sets at `log2 n` levels have 2, 8 and 768
    // graphs (n = 32, 64, 128); they are distinct graphs that cover.
    for &(n, l, count) in &[(32usize, 5u32, 2usize), (64, 6, 8), (128, 7, 768)] {
        let f = some(uniform(
            n,
            l,
            Options {
                restrict_below: Some(n),
                ..Options::default()
            },
        ));
        assert_eq!(f.graphs.len(), count, "n {n}");
        for (k, g) in f.graphs.iter().enumerate() {
            assert!(covers(g));
            assert_eq!(g.combs.len(), f.size);
            assert!(!f.graphs[..k].contains(g), "a graph twice");
        }
    }
}

#[test]
fn table_ii_of_the_paper_is_reproduced_at_16_bits() {
    for &(l, s) in &[(5u32, 25usize), (6, 24), (7, 23), (8, 22)] {
        assert_eq!(size(16, l, paper()), Some(s), "L {l}");
    }
}

#[test]
fn wide_table_ii_of_the_paper_is_reproduced_at_32_bits() {
    for &(l, s) in &[(6u32, 56usize), (7, 55), (8, 54), (9, 53)] {
        assert_eq!(size(32, l, paper()), Some(s), "L {l}");
    }
}

#[test]
fn wide_table_ii_of_the_paper_is_reproduced_at_64_bits_and_7_levels() {
    // The paper removes the structure restriction after 32 bits for levels above log2 n: 126 nodes,
    // in 402 graphs.
    let paper_rule = Options {
        restrict_below: Some(32),
        ..Options::default()
    };
    let f = some(uniform(64, 7, paper_rule));
    assert_eq!(f.size, 126);
    assert_eq!(f.graphs.len(), 402);
}

#[test]
fn table_iii_of_the_paper_is_reproduced() {
    // n = N_Z(L) bits at L levels give the least size s_min = 2 n - 2 - L.
    for &(n, l, s) in &[
        (7usize, 3u32, 9usize),
        (12, 4, 18),
        (20, 5, 33),
        (33, 6, 58),
    ] {
        assert_eq!(s, 2 * n - 2 - l as usize);
        assert_eq!(size(n, l, paper()), Some(s), "n {n}");
    }
}

#[test]
fn a_bound_on_the_fanout_gives_the_sizes_of_table_vi_and_fig_15() {
    let fan = |n: usize, mfo: usize, epsilon: u32| {
        let l = n.next_power_of_two().ilog2();
        uniform(
            n,
            l,
            Options {
                fanout: mfo,
                epsilon,
                ..Options::default()
            },
        )
    };
    // Table VI: 8 bits with the bounds 2 and 3, 16 bits with the bound 2 (Fig. 15: the graph of
    // 42 nodes needs `Delta = 12`, as the paper says: it is not found with 3).
    assert_eq!(fan(8, 2, 3).map(|f| f.size), Some(14));
    assert_eq!(fan(8, 3, 3).map(|f| f.size), Some(13));
    assert_eq!(fan(16, 2, 12).map(|f| f.size), Some(42));
    assert!(fan(16, 2, 3).is_none());
    // 16 bits with the bound 4: the paper has 35, this code finds 34 and no explanation is known.
    // Every graph found is checked against the bound (`max_readers`, the count of readers that
    // gives the sizes above), an independent port of the algorithm finds 34 too, and no `Delta`
    // below 3 finds a graph.
    let f = some(fan(16, 4, 3));
    assert_eq!(f.size, 34);
    for g in &f.graphs {
        assert!(covers(g));
        assert!(g.max_readers() <= 4);
    }
    assert!(fan(16, 4, 2).is_none());
}

/// Checks every graph of a result against the bounds that it was asked for.
fn check(found: &Found, arrival: &[u32], required: &[u32], mfo: usize, one_track: bool) {
    assert_ne!(found.graphs.len(), 0);
    for g in &found.graphs {
        assert!(covers(g));
        assert_eq!(g.combs.len(), found.size);
        for (i, l) in output_levels(g, arrival).into_iter().enumerate() {
            assert!(
                l <= required[i],
                "bit {i} at level {l} above {}",
                required[i]
            );
        }
        assert!(g.max_readers() <= mfo, "{} readers", g.max_readers());
        if one_track {
            assert!(g.tracks() <= 1, "{} tracks", g.tracks());
        }
    }
}

#[test]
fn every_graph_meets_the_levels_the_fanout_and_the_tracks() {
    for n in [5usize, 9, 16, 23, 32] {
        for mfo in [3usize, 4, 8] {
            for one_track in [false, true] {
                // Inputs arriving at levels 0 to 3, required levels from the least feasible.
                let arrival: Vec<u32> = (0..n)
                    .map(|i| u32::try_from(i * 7 % 4).unwrap_or(0))
                    .collect();
                let top = arrival.iter().copied().max().unwrap_or(0);
                for level in top + 1..top + 4 + n.ilog2() * 2 {
                    let required = vec![level; n];
                    let opts = Options {
                        keep: Some(16),
                        fanout: mfo,
                        one_track,
                        ..Options::default()
                    };
                    let f = enumerate(
                        Levels {
                            arrival: &arrival,
                            required: &required,
                        },
                        opts,
                    );
                    if let Some(f) = f {
                        check(&f, &arrival, &required, mfo, one_track);
                        break;
                    }
                }
            }
        }
    }
}

#[test]
fn a_late_input_gets_fewer_levels_than_an_early_one() {
    // 16 bits at 5 levels, the top input late by 4 levels: it passes one cell, where it passes
    // more in every graph of the flat profile at the same level bound.
    let mut arrival = vec![0u32; 16];
    arrival[15] = 4;
    let flat = vec![0u32; 16];
    let l = 5;
    let late = some(enumerate(
        Levels {
            arrival: &arrival,
            required: &[l; 16],
        },
        Options::default(),
    ));
    check(&late, &arrival, &[l; 16], usize::MAX, false);
    let early = some(enumerate(
        Levels {
            arrival: &flat,
            required: &[l; 16],
        },
        Options::default(),
    ));
    let late_most = late
        .graphs
        .iter()
        .map(|g| levels_from(g, 15))
        .max()
        .unwrap_or(0);
    let early_most = early
        .graphs
        .iter()
        .map(|g| levels_from(g, 15))
        .max()
        .unwrap_or(0);
    // The late input joins the last cell only in every graph; in the graphs of the flat profile at
    // the same bound it passes more.
    assert_eq!(late_most, 1);
    assert!(early_most >= 2, "{early_most}");
}

#[test]
fn only_the_first_node_of_a_chain_takes_an_input_as_its_low_operand() {
    // `R = 1` (Lemma 2 of the paper): a node whose high operand is a node has a node below it.
    for n in [4usize, 8, 13, 16] {
        let l = n.next_power_of_two().ilog2() + 1;
        let f = some(uniform(n, l, Options::default()));
        for g in &f.graphs {
            let m = g.positions();
            for &(hi, lo) in &g.combs {
                if hi >= m {
                    assert!(lo >= m, "a chain node reads an input as its low operand");
                }
            }
        }
    }
}

#[test]
fn the_graphs_are_the_same_at_one_and_eight_threads() {
    let run = || {
        let f = some(uniform(24, 5, paper()));
        format!(
            "{} {:?}",
            f.size,
            f.graphs.iter().map(|g| g.combs.clone()).collect::<Vec<_>>()
        )
    };
    let one = craft_kernel::run_at(1, run).unwrap_or_else(|d| panic!("{}", d.message));
    let eight = craft_kernel::run_at(8, run).unwrap_or_else(|d| panic!("{}", d.message));
    assert_eq!(one, eight);
    assert_eq!(one, run());
}

#[test]
fn the_restriction_points_are_all_columns_the_power_of_two_below_and_its_half() {
    assert_eq!(restriction_points(20), vec![20, 16, 8]);
    assert_eq!(restriction_points(33), vec![33, 32, 16]);
    assert_eq!(restriction_points(64), vec![64, 32, 16]);
    assert_eq!(restriction_points(5), vec![5, 4]);
    assert_eq!(restriction_points(2), vec![2]);
    assert_eq!(restriction_points(1), Vec::<usize>::new());
}

#[test]
fn a_search_over_its_budget_is_given_up() {
    // 20 bits at 5 levels hold more than 100 graphs; with room for 100 the search gives up and
    // with the default budget it finds the paper's 33.
    let tight = Options {
        max_graphs: 100,
        restrict_below: Some(8),
        ..Options::default()
    };
    assert!(uniform(20, 5, tight).is_none());
    let roomy = Options {
        max_graphs: 1_000_000,
        ..tight
    };
    assert_eq!(size(20, 5, roomy), Some(33));
}

#[test]
fn the_levels_follow_the_steps_of_the_operands() {
    // The recurrence of Held and Spirkl: a low operand adds 2 and a high operand 1. Every graph
    // of 8 bits found at 6 levels has no output above 6 in it, and none exists at 5.
    let steps = Options {
        hi_step: 1,
        lo_step: 2,
        ..Options::default()
    };
    assert!(size(8, 5, steps).is_none());
    let f = some(uniform(8, 6, steps));
    for g in &f.graphs {
        let mut lv = vec![0u32; 8];
        for &(hi, lo) in &g.combs {
            lv.push((lv[hi] + 1).max(lv[lo] + 2));
        }
        assert!(g.top.iter().all(|&c| lv[c] <= 6));
    }
    // With a step of 1 for both, 3 levels are enough for 8 bits.
    assert!(size(8, 3, Options::default()).is_some());
}

#[test]
fn widths_and_levels_above_the_limit_are_refused_and_never_overflow() {
    let run = |arrival: Vec<u32>, required: Vec<u32>, opts: Options| {
        enumerate(
            Levels {
                arrival: &arrival,
                required: &required,
            },
            opts,
        )
    };
    let top = MAX_LEVEL;
    // A level or a width above the limit.
    assert!(run(vec![top + 1; 4], vec![top; 4], Options::default()).is_none());
    assert!(run(vec![0; 4], vec![top + 1; 4], Options::default()).is_none());
    assert!(
        run(
            vec![0; top as usize + 1],
            vec![1; top as usize + 1],
            Options::default()
        )
        .is_none()
    );
    // Levels at the limit: a node would be above it, and a step as large as a level can be.
    assert!(run(vec![top; 3], vec![top; 3], Options::default()).is_none());
    let huge = Options {
        lo_step: u32::MAX,
        hi_step: u32::MAX,
        ..Options::default()
    };
    assert!(run(vec![0; 3], vec![top; 3], huge).is_none());
    // Just inside: one node of the least levels.
    assert!(run(vec![top - 1; 2], vec![top; 2], Options::default()).is_some());
}

#[test]
fn the_restriction_of_the_paper_cannot_reach_the_zero_deficiency_size_at_20_bits() {
    // The paper restricts the prefix structure up to the power of two below `n` for a level bound
    // above `log2 n`. Under the restriction on `2^k` columns an output of a zero-deficiency graph
    // is at level `2k - 2` or more at column `2^k - 2`, so the least size `2 n - 2 - L` needs the
    // restriction on fewer columns. At 20 bits and 5 levels (the zero-deficiency size is 33): 16
    // columns give 34, 8 columns give 33. The same holds for Table III at 54 bits (7 levels, 99)
    // and 88 bits (8 levels, 166), Table I at 96 bits (222) and Table II at 64 bits and 8 levels
    // (118), which need the restriction on fewer columns than the paper's point: those searches
    // hold more than 10^8 graphs here, and the text of the paper gives no bound that shortens
    // them, so those cells are not reproducible from the text.
    let at = |columns: usize| {
        size(
            20,
            5,
            Options {
                restrict_below: Some(columns),
                ..Options::default()
            },
        )
    };
    assert_eq!(at(16), Some(34));
    assert_eq!(at(8), Some(33));
    assert_eq!(2 * 20 - 2 - 5, 33);
}

#[test]
fn the_restriction_ends_at_its_columns_and_a_later_column_takes_any_node() {
    // Restriction on the columns below 4: column 3 is the aligned blocks (3:2) and (3:0), and
    // its base node is (3:0). Column 4 is free, so it may take (3:2) as its non-trivial operand
    // and make (4:2); with Lemma 4 applied above the restriction it could not.
    let f = some(uniform(
        8,
        7,
        Options {
            restrict_below: Some(4),
            epsilon: 8,
            band: 100_000,
            ..Options::default()
        },
    ));
    let has = |g: &PrefixGraph| {
        let mut span: Vec<(usize, usize)> = (0..8).map(|i| (i, i)).collect();
        for &(hi, lo) in &g.combs {
            span.push((span[hi].0, span[lo].1));
        }
        span.contains(&(4, 2))
    };
    assert!(f.graphs.iter().any(&has) || f.band.iter().any(|(_, g)| has(g)));
}
