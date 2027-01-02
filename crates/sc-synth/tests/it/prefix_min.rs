//! The minimum-size prefix graph at a depth and fanout bound (`sc_synth::prefix_min`).

use sc_synth::adders::{AdderPorts, adder_module, check_adder};
use sc_synth::prefix::{AdderArch, PrefixGraph};
use sc_synth::prefix_min::{LevelRule, MIN_FANOUT, min_size, min_size_from, min_size_uncloned};

const RULES: [LevelRule; 2] = [LevelRule::Fixed, LevelRule::BitWise];
const BOUNDS: [u32; 13] = [2, 3, 4, 5, 6, 7, 8, 10, 12, 16, 24, 32, 64];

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

/// The number of nodes that read each cell (a leaf is a cell).
fn readers(g: &PrefixGraph) -> Vec<usize> {
    let mut r = vec![0; g.positions() + g.combs.len()];
    for &(hi, lo) in &g.combs {
        r[hi] += 1;
        r[lo] += 1;
    }
    r
}

/// A bound as an index.
fn wide(x: u32) -> usize {
    usize::try_from(x).unwrap_or(usize::MAX)
}

/// The readers an input may have at the bound `fanout`: the bound, except at the bound 2, where
/// the paper lets an input go beyond it (Sec. IV-C) and the copies of the cloning give it up
/// to 4.
fn leaf_limit(fanout: u32) -> u32 {
    if fanout == 2 { 4 } else { fanout }
}

/// No prefix node has more readers than `fanout`, no input more than `leaf_limit`, and every
/// output is inside the level bound of its rule.
fn bounds_hold(g: &PrefixGraph, fanout: u32, rule: LevelRule) -> Result<(), String> {
    let positions = g.positions();
    let counts = readers(g);
    let (leaves, nodes) = counts.split_at(positions);
    let node = nodes.iter().copied().max().unwrap_or(0);
    let leaf = leaves.iter().copied().max().unwrap_or(0);
    if node > wide(fanout) || leaf > wide(leaf_limit(fanout)) {
        return Err(format!("fanout {node} (input {leaf}) above {fanout}"));
    }
    let levels = g.cell_levels();
    for (i, &top) in g.top.iter().enumerate() {
        if levels[top] > rule.bound(positions, i) {
            return Err(format!(
                "output {i} at level {} above {}",
                levels[top],
                rule.bound(positions, i)
            ));
        }
    }
    Ok(())
}

/// The nodes of a graph as (most significant, least significant) positions, highest first.
fn spans(g: &PrefixGraph) -> Vec<(usize, usize)> {
    let positions = g.positions();
    let mut sp: Vec<(usize, usize)> = (0..positions).map(|i| (i, i)).collect();
    for &(hi, lo) in &g.combs {
        sp.push((sp[hi].0, sp[lo].1));
    }
    let mut nodes = sp.split_off(positions);
    nodes.sort_unstable_by(|a, b| b.cmp(a));
    nodes
}

#[test]
fn every_min_size_adder_is_the_sum_on_every_pattern_up_to_16_input_bits() {
    let mut archs = Vec::new();
    for bitwise in [false, true] {
        for fanout in [2u8, 3, 4, 5, 6, 8, 12, 16, 32] {
            archs.push(AdderArch::MinSize { fanout, bitwise });
        }
    }
    for arch in archs {
        // 8 bits and no carry-in, 7 bits and a carry-in are 16 inputs: every pattern.
        for (width, cin) in (1..=8)
            .map(|w| (w, false))
            .chain((1..=7).map(|w| (w, true)))
        {
            let (ir, m, a, b, c, outs) = adder_module(arch, width, cin).unwrap();
            let ports = AdderPorts {
                a: &a,
                b: &b,
                c,
                outs: &outs,
            };
            let inputs = 2 * width + usize::from(cin);
            let done = check_adder(&ir, m, &ports, &arch.name(), 1).unwrap();
            assert!(done >= 1u64 << inputs, "{} {width} {cin}", arch.name());
        }
        // Wider adders on seeded patterns.
        for width in [24usize, 33, 64] {
            let (ir, m, a, b, c, outs) = adder_module(arch, width, true).unwrap();
            let ports = AdderPorts {
                a: &a,
                b: &b,
                c,
                outs: &outs,
            };
            check_adder(&ir, m, &ports, &arch.name(), 7).unwrap();
        }
    }
}

#[test]
fn the_check_of_the_adder_fails_on_a_graph_that_is_not_an_adder() {
    // The oracle can fail: a minimum-size adder with two outputs swapped is not the sum.
    let (ir, m, a, b, c, outs) = adder_module(
        AdderArch::MinSize {
            fanout: 8,
            bitwise: false,
        },
        6,
        false,
    )
    .unwrap();
    let mut wrong = outs.clone();
    wrong.swap(1, 2);
    let ports = AdderPorts {
        a: &a,
        b: &b,
        c,
        outs: &wrong,
    };
    let err = check_adder(&ir, m, &ports, "swapped", 1).unwrap_err();
    assert!(err.message.contains("not the sum"), "{}", err.message);
}

#[test]
fn depth_and_fanout_bounds_hold_for_every_width_and_bound() {
    for rule in RULES {
        for fanout in BOUNDS {
            for m in 2..=130usize {
                let g = min_size(m, fanout, rule).expect("a graph keeps the bounds");
                assert!(covers(&g), "{rule:?} f{fanout} m{m}");
                if let Err(e) = bounds_hold(&g, fanout, rule) {
                    panic!("{rule:?} f{fanout} m{m}: {e}");
                }
                // The graph before cloning keeps the level bound as well.
                if let Some(u) = min_size_uncloned(m, fanout, rule) {
                    assert!(covers(&u), "uncloned {rule:?} f{fanout} m{m}");
                    let levels = u.cell_levels();
                    for (i, &top) in u.top.iter().enumerate() {
                        assert!(
                            levels[top] <= rule.bound(m, i),
                            "uncloned {rule:?} f{fanout} m{m} output {i}"
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn a_graph_never_has_fewer_nodes_than_the_bound_of_snir() {
    // A prefix graph over n inputs with s nodes and depth d has s + d >= 2 n - 2 (Snir 1986).
    for rule in RULES {
        for fanout in BOUNDS {
            for m in 2..=130usize {
                let g = min_size(m, fanout, rule).expect("a graph keeps the bounds");
                assert!(
                    g.combs.len() + wide(g.depth()) >= 2 * m - 2,
                    "{rule:?} f{fanout} m{m}"
                );
            }
        }
    }
}

#[test]
fn a_bound_below_the_least_is_not_built() {
    assert_eq!(MIN_FANOUT, 2);
    for fanout in [0u32, 1] {
        assert!(min_size_uncloned(32, fanout, LevelRule::Fixed).is_none());
        assert!(min_size_from(32, fanout, 8, LevelRule::Fixed).is_none());
        assert!(min_size(32, fanout, LevelRule::Fixed).is_none());
    }
}

/// Table I of Roy, Choudhury, Puri and Pan (TCAD 35(5), 2016), "size of the prefix graphs",
/// the columns "our approach" (no cloning): n, mfo, bit-wise level restriction, fixed level
/// restriction; then the size of this implementation for the same cells.
#[rustfmt::skip]
const TABLE_I: &[(usize, u32, usize, usize, usize, usize)] = &[
    (32, 4, 92, 92, 90, 89),
    (32, 6, 86, 88, 81, 83),
    (32, 8, 83, 85, 78, 81),
    (32, 12, 81, 83, 76, 78),
    (32, 16, 79, 79, 74, 74),
    (64, 4, 227, 228, 219, 216),
    (64, 6, 214, 218, 197, 205),
    (64, 8, 207, 213, 192, 198),
    (64, 10, 202, 209, 184, 194),
    (64, 12, 198, 203, 180, 188),
    (64, 16, 194, 199, 178, 183),
    (64, 32, 185, 189, 169, 171),
    (96, 4, 337, 337, 295, 288),
    (96, 6, 317, 325, 261, 285),
    (96, 8, 307, 318, 258, 271),
    (96, 16, 289, 312, 242, 269),
    (96, 32, 278, 311, 235, 269),
    (128, 4, 536, 539, 512, 505),
    (128, 6, 507, 518, 462, 482),
    (128, 8, 488, 504, 447, 466),
    (128, 16, 455, 470, 413, 426),
    (128, 32, 433, 451, 390, 409),
    (128, 64, 416, 436, 373, 384),
];

#[test]
fn table_i_of_the_paper_against_this_implementation() {
    for &(n, f, paper_bw, ours_bw, paper_fx, ours_fx) in TABLE_I {
        let bw = min_size_uncloned(n, f, LevelRule::BitWise)
            .unwrap()
            .combs
            .len();
        let fx = min_size_uncloned(n, f, LevelRule::Fixed)
            .unwrap()
            .combs
            .len();
        assert_eq!((bw, fx), (ours_bw, ours_fx), "n {n} mfo {f}");
        // Within a fifth above the paper's size; the gaps for the bounds from 4 up are not
        // reproducible from the text of the paper (see the design page).
        assert!(
            bw * 5 <= paper_bw * 6 && fx * 5 <= paper_fx * 6,
            "n {n} mfo {f}"
        );
    }
}

#[test]
fn the_sixteen_bit_graphs_of_figure_6_have_the_paper_sizes_and_6a_differs_at_positions_12_and_13() {
    // Fig. 6(a): n = 16, level 4, fanout 4: 34 nodes. The count is the paper's; the nodes are
    // not all the figure's. Positions 12 and 13 are here 12:8, 12:0 and 13:12, 13:10, 13:6,
    // 13:0 where the figure has 12:10, 12:6, 12:0 and 13:12, 13:8, 13:0: the figure rebuilds
    // position 13 at an odd bound of 3 for the fanout 4, which the text does not give (it says
    // the odd bound is half the fanout) and which moves the fanout-4 cells of Table I away.
    let a = min_size_uncloned(16, 4, LevelRule::Fixed).unwrap();
    assert_eq!(a.combs.len(), 34);
    let sp = spans(&a);
    let column =
        |c: usize| -> Vec<(usize, usize)> { sp.iter().copied().filter(|s| s.0 == c).collect() };
    assert_eq!(column(13), vec![(13, 12), (13, 10), (13, 6), (13, 0)]);
    assert_eq!(column(12), vec![(12, 8), (12, 0)]);
    // The other positions are the figure's.
    assert_eq!(column(15), vec![(15, 14), (15, 12), (15, 8), (15, 0)]);
    assert_eq!(column(14), vec![(14, 12), (14, 8), (14, 0)]);
    assert_eq!(column(11), vec![(11, 10), (11, 8), (11, 0)]);
    // Fig. 6(b): fanout 8: 31 nodes (the optimum of the unbounded graph).
    assert_eq!(
        min_size_uncloned(16, 8, LevelRule::Fixed)
            .unwrap()
            .combs
            .len(),
        31
    );
    // Fig. 6(c): the graph of (b) cut down to fanout 4 by cloning: 33 nodes.
    assert_eq!(
        min_size_from(16, 4, 8, LevelRule::Fixed)
            .unwrap()
            .combs
            .len(),
        33
    );
}

/// The fanout bound 2 of Table I (n, paper size for both level rules, our size for the bit-wise
/// and the fixed rule) and the bound 3, which the paper does not tabulate (our sizes only).
#[rustfmt::skip]
const SMALL_BOUNDS: &[(usize, u32, Option<usize>, usize, usize)] = &[
    (32, 2, Some(114), 114, 114),
    (64, 2, Some(290), 290, 290),
    // The paper has 417 at 96 positions with the fixed rule too; this code has 413.
    (96, 2, Some(417), 417, 413),
    (128, 2, Some(706), 706, 706),
    (32, 3, None, 110, 110),
    (64, 3, None, 282, 282),
    (96, 3, None, 409, 304),
    (128, 3, None, 690, 690),
];

#[test]
fn the_bounds_two_and_three_are_built_by_the_even_seed_and_keep_every_bound() {
    for &(n, f, paper, ours_bw, ours_fx) in SMALL_BOUNDS {
        for (rule, ours) in [(LevelRule::BitWise, ours_bw), (LevelRule::Fixed, ours_fx)] {
            let g = min_size_uncloned(n, f, rule).unwrap();
            assert_eq!(g.combs.len(), ours, "n {n} f{f} {rule:?}");
            bounds_hold(&g, f, rule).unwrap();
            assert!(covers(&g));
        }
        // The paper's number is ours in every cell but 96 positions with the fixed rule.
        if let Some(p) = paper {
            assert_eq!(ours_bw, p);
            assert!(ours_fx == p || (n, f) == (96, 2));
        }
    }
}

/// Tables II and III of the paper, "size improvement by prefix node cloning" on 64 and 128
/// bits: n, target mfo, mfo of the graph before cloning, then bit-wise and fixed sizes of the
/// paper and of this implementation.
#[rustfmt::skip]
const TABLE_II_III: &[(usize, u32, u32, [usize; 4])] = &[
    (64, 4, 8, [223, 226, 204, 212]),
    (64, 4, 12, [220, 222, 195, 204]),
    (64, 4, 16, [220, 221, 198, 200]),
    (64, 4, 32, [215, 220, 191, 194]),
    (64, 6, 12, [207, 210, 186, 193]),
    (64, 6, 16, [205, 207, 188, 192]),
    (64, 6, 32, [199, 200, 181, 180]),
    (64, 8, 16, [202, 204, 183, 187]),
    (64, 8, 32, [195, 197, 176, 178]),
    (128, 4, 8, [526, 533, 472, 493]),
    (128, 4, 12, [521, 528, 463, 474]),
    (128, 4, 16, [514, 518, 457, 466]),
    (128, 4, 32, [498, 508, 439, 452]),
    (128, 4, 64, [485, 508, 423, 436]),
    (128, 6, 12, [490, 500, 440, 458]),
    (128, 6, 16, [481, 491, 432, 443]),
    (128, 6, 32, [467, 474, 417, 428]),
    (128, 6, 64, [451, 466, 358, 405]),
    (128, 8, 16, [471, 478, 424, 434]),
    (128, 8, 32, [455, 465, 406, 422]),
    (128, 8, 64, [442, 453, 392, 399]),
];

#[test]
fn tables_ii_and_iii_of_the_paper_against_this_implementation() {
    for &(n, target, from, [_, ours_bw, _, ours_fx]) in TABLE_II_III {
        let bw = min_size_from(n, target, from, LevelRule::BitWise).unwrap();
        let fx = min_size_from(n, target, from, LevelRule::Fixed).unwrap();
        assert_eq!(
            (bw.combs.len(), fx.combs.len()),
            (ours_bw, ours_fx),
            "n {n} target {target} from {from}"
        );
        bounds_hold(&bw, target, LevelRule::BitWise).unwrap();
        bounds_hold(&fx, target, LevelRule::Fixed).unwrap();
    }
}

/// A row of Table 1 of Lai, Liu, Pan and Luo, "Comparisons of adders in size and area" (arXiv
/// 2405.06758v1; `[@lai24]`): `n` input bits at `level` levels, the size bound of Snir, the
/// Sklansky size (only at `ceil(log2 n)` levels), the size of the area heuristic of Matsunaga and
/// Matsunaga (2007), the best known size of Roy et al. (DAC 2013) and the size of `ArithTreeRL`.
pub struct LaiRow {
    pub n: usize,
    pub level: u32,
    pub snir: usize,
    pub sklansky: Option<usize>,
    pub area_heuristic: usize,
    pub best_known: usize,
    pub arithtreerl: usize,
}

const fn row(
    n: usize,
    level: u32,
    snir: usize,
    sklansky: Option<usize>,
    area_heuristic: usize,
    best_known: usize,
    arithtreerl: usize,
) -> LaiRow {
    LaiRow {
        n,
        level,
        snir,
        sklansky,
        area_heuristic,
        best_known,
        arithtreerl,
    }
}

/// The nine rows of the table: 64 bits at 6 to 10 levels and 128 bits at 7 to 10.
pub const LAI_TABLE_1: [LaiRow; 9] = [
    row(64, 6, 120, Some(192), 169, 167, 167),
    row(64, 7, 119, None, 138, 126, 126),
    row(64, 8, 118, None, 120, 118, 118),
    row(64, 9, 117, None, 117, 117, 117),
    row(64, 10, 116, None, 116, 116, 116),
    row(128, 7, 247, Some(448), 375, 364, 364),
    row(128, 8, 246, None, 304, 276, 273),
    row(128, 9, 245, None, 284, 250, 248),
    row(128, 10, 244, None, 257, 245, 244),
];

#[test]
fn the_sizes_are_never_below_the_best_known_and_the_unbounded_graph_is_below_sklansky() {
    for r in LAI_TABLE_1.iter().filter(|r| r.sklansky.is_some()) {
        let (n, level, snir, best) = (r.n, r.level, r.snir, r.best_known);
        let sklansky = r.sklansky.unwrap();
        assert_eq!(PrefixGraph::sklansky(n).combs.len(), sklansky);
        assert_eq!(PrefixGraph::sklansky(n).depth(), level);
        for rule in RULES {
            let mut least = usize::MAX;
            let width = u32::try_from(n).unwrap();
            for fanout in BOUNDS.into_iter().chain([width]) {
                let g = min_size(n, fanout, rule).unwrap();
                assert!(g.depth() <= level);
                assert!(g.combs.len() >= best, "{rule:?} f{fanout} n{n}");
                assert!(g.combs.len() >= snir, "{rule:?} f{fanout} n{n}");
                least = least.min(g.combs.len());
            }
            assert!(least < sklansky, "{rule:?} n{n}");
        }
        // The fixed level rule without a bound that binds: the size of the table of the paper
        // (373 at 128 bits) is the heuristic's, the best known (364) is the exhaustive one.
        let width = u32::try_from(n).unwrap();
        assert!(min_size(n, width, LevelRule::Fixed).unwrap().combs.len() > best);
    }
}

/// The size of `min_size` (the smallest of the builds cut down to the bound) for 64 and 128
/// positions: the rule, the positions and the sizes at the fanouts 4, 8, 16 and the width.
#[rustfmt::skip]
const BEST_SIZES: &[(LevelRule, usize, [usize; 4])] = &[
    (LevelRule::Fixed, 64, [194, 178, 173, 171]),
    (LevelRule::BitWise, 64, [220, 197, 191, 189]),
    (LevelRule::Fixed, 128, [436, 399, 389, 384]),
    (LevelRule::BitWise, 128, [508, 453, 441, 436]),
];

#[test]
fn the_smallest_graph_of_the_builds_has_the_recorded_size_and_is_never_larger_than_one_build() {
    for &(rule, n, sizes) in BEST_SIZES {
        for (k, fanout) in [4u32, 8, 16, u32::try_from(n).unwrap()]
            .into_iter()
            .enumerate()
        {
            let g = min_size(n, fanout, rule).unwrap();
            assert_eq!(g.combs.len(), sizes[k], "{rule:?} n{n} f{fanout}");
            // The graph built for the bound itself is one of the candidates.
            let own = min_size_from(n, fanout, fanout, rule).unwrap();
            assert!(g.combs.len() <= own.combs.len(), "{rule:?} n{n} f{fanout}");
        }
    }
}

#[test]
fn the_graph_is_the_same_at_any_thread_count() {
    for rule in RULES {
        for m in [9usize, 16, 33, 64, 96] {
            for fanout in [4u32, 8, 16] {
                craft_kernel::determinism_check(|| min_size(m, fanout, rule));
            }
        }
    }
}

#[test]
fn the_catalogue_offers_the_min_size_points_once_each_and_their_codes_round_trip() {
    for m in [8usize, 16, 32, 64] {
        let cat = AdderArch::catalogue(m);
        let found: Vec<AdderArch> = cat
            .iter()
            .copied()
            .filter(|a| matches!(a, AdderArch::MinSize { .. }))
            .collect();
        // Small widths give the graphs of the corners, which the catalogue lists once.
        assert!(m < 32 || !found.is_empty(), "m {m}");
        for a in &found {
            assert_eq!(AdderArch::from_code(a.code()), Some(*a));
            assert!(a.name().starts_with("min_size"), "{}", a.name());
            let AdderArch::MinSize { fanout, bitwise } = *a else {
                panic!("{}", a.name())
            };
            let rule = if bitwise {
                LevelRule::BitWise
            } else {
                LevelRule::Fixed
            };
            assert_eq!(Some(a.graph(m)), min_size(m, u32::from(fanout), rule));
        }
        // No two candidates of the catalogue are the same graph.
        let mut sigs: Vec<_> = cat.iter().map(|a| a.graph(m).signature()).collect();
        sigs.sort();
        sigs.dedup();
        assert_eq!(sigs.len(), cat.len(), "m {m}");
        // Brent-Kung stays first in the candidates of the first choice.
        assert_eq!(
            AdderArch::datapath_candidates(m, 8, false)[0],
            AdderArch::BrentKung
        );
    }
    // A code below the least bound is no architecture.
    assert_eq!(AdderArch::from_code(0x3_0001), None);
    assert_eq!(AdderArch::from_code(0x3_0000), None);
}
