//! The prefix graphs of `sc_synth::prefix` and the adder candidates of `sc_synth::adders`.
#![allow(
    clippy::many_single_char_names,
    clippy::cast_possible_truncation,
    clippy::manual_ilog2,
    clippy::int_plus_one,
    clippy::needless_range_loop,
    clippy::items_after_statements,
    clippy::manual_bits,
    reason = "test code over bit positions and widths"
)]

use craft_bit::{BitIr, Lit, NodeKind};
use sc_synth::adders::{BitSink, build_adder};
use sc_synth::prefix::{AdderArch, GateSink, PrefixGraph};

/// Every graph is a prefix: each position's top cell covers exactly the positions `0..=i`.
fn covers(g: &PrefixGraph) -> bool {
    let m = g.positions();
    let mut span: Vec<(usize, usize)> = (0..m).map(|i| (i, i)).collect();
    for &(hi, lo) in &g.combs {
        let (h, l) = (span[hi], span[lo]);
        // The left operand is the more significant group, adjacent to the right one.
        if l.1 + 1 != h.0 {
            return false;
        }
        span.push((l.0, h.1));
    }
    g.top.iter().enumerate().all(|(i, &c)| span[c] == (0, i))
}

#[test]
fn every_graph_is_a_prefix_of_adjacent_groups_up_to_130_positions() {
    for m in 1..=130 {
        for a in AdderArch::catalogue(m) {
            assert!(covers(&a.graph(m)), "{} at {m}", a.name());
        }
    }
}

#[test]
fn the_graphs_have_their_published_depth() {
    for m in 2usize..=130 {
        let log = (m - 1).checked_ilog2().map_or(0, |l| l + 1);
        assert_eq!(
            PrefixGraph::ripple(m).depth(),
            u32::try_from(m - 1).unwrap()
        );
        assert_eq!(PrefixGraph::sklansky(m).depth(), log, "sklansky {m}");
        assert_eq!(PrefixGraph::kogge_stone(m).depth(), log, "kogge-stone {m}");
        assert!(
            PrefixGraph::brent_kung(m).depth() <= 2 * log - 1,
            "brent-kung {m}"
        );
    }
    // Brent-Kung has the fewest operators of the log-depth graphs; ripple the fewest of all.
    let m = 64;
    let size = |g: PrefixGraph| g.combs.len();
    assert_eq!(size(PrefixGraph::ripple(m)), m - 1);
    assert!(size(PrefixGraph::brent_kung(m)) < size(PrefixGraph::sklansky(m)));
    assert!(size(PrefixGraph::sklansky(m)) < size(PrefixGraph::kogge_stone(m)));
}

#[test]
fn the_brent_kung_graph_of_eight_positions_is_the_published_one() {
    // Brent and Kung 1982, eight positions: the up-sweep pairs (1,0) (3,2) (5,4) (7,6), then
    // the groups 0..=3 and 4..=7, then 0..=7; the down-sweep fills 5, then 2, 4 and 6.
    let g = PrefixGraph::brent_kung(8);
    assert_eq!(
        g.combs,
        vec![
            (1, 0),
            (3, 2),
            (5, 4),
            (7, 6),
            (9, 8),
            (11, 10),
            (13, 12),
            (10, 12),
            (2, 8),
            (4, 12),
            (6, 15)
        ]
    );
    assert_eq!(g.top, vec![0, 8, 16, 12, 17, 15, 18, 14]);
}

/// The value of the literal `l` of a module on one pattern (inputs by node).
fn eval(ir: &BitIr, l: Lit, inputs: &std::collections::HashMap<u32, bool>) -> bool {
    let n = l.node();
    let v = match ir.node_kind(n) {
        NodeKind::Const0 => false,
        NodeKind::Input => inputs[&n.raw()],
        NodeKind::And | NodeKind::Xor => {
            let [a, b] = ir.fanins(n);
            let (x, y) = (eval(ir, a, inputs), eval(ir, b, inputs));
            if ir.node_kind(n) == NodeKind::And {
                x && y
            } else {
                x ^ y
            }
        }
        other => panic!("{other:?}"),
    };
    v ^ l.is_compl()
}

#[test]
fn every_candidate_adds_on_every_pattern_up_to_five_bits_with_and_without_carry_in() {
    for w in 1..=6usize {
        for with_cin in [false, true] {
            for arch in AdderArch::catalogue(w + usize::from(with_cin)) {
                let mut ir = BitIr::new();
                let m = ir.add_module("t");
                let a: Vec<Lit> = (0..w)
                    .map(|i| ir.add_input(m, "a", i as u32).unwrap())
                    .collect();
                let b: Vec<Lit> = (0..w)
                    .map(|i| ir.add_input(m, "b", i as u32).unwrap())
                    .collect();
                let c = if with_cin {
                    ir.add_input(m, "c", 0).unwrap()
                } else {
                    Lit::FALSE
                };
                let (sums, cout) = {
                    let mut s = BitSink::new(&mut ir, m, None);
                    build_adder(&mut s, arch, &a, &b, c, true).unwrap()
                };
                let cout = cout.unwrap();
                for p in 0..(1u32 << (2 * w + usize::from(with_cin))) {
                    let mut inputs = std::collections::HashMap::new();
                    let (mut x, mut y) = (0u32, 0u32);
                    for i in 0..w {
                        let (ba, bb) = ((p >> i) & 1 == 1, (p >> (w + i)) & 1 == 1);
                        inputs.insert(a[i].node().raw(), ba);
                        inputs.insert(b[i].node().raw(), bb);
                        x |= u32::from(ba) << i;
                        y |= u32::from(bb) << i;
                    }
                    let ci = with_cin && (p >> (2 * w)) & 1 == 1;
                    if with_cin {
                        inputs.insert(c.node().raw(), ci);
                    }
                    let z = x + y + u32::from(ci);
                    for (k, &s) in sums.iter().enumerate() {
                        assert_eq!(
                            eval(&ir, s, &inputs),
                            (z >> k) & 1 == 1,
                            "{} w {w} p {p} bit {k}",
                            arch.name()
                        );
                    }
                    assert_eq!(
                        eval(&ir, cout, &inputs),
                        (z >> w) & 1 == 1,
                        "{} w {w} p {p} cout",
                        arch.name()
                    );
                }
            }
        }
    }
}

#[test]
fn the_sink_folds_constants_and_makes_equal_gates_once() {
    let mut ir = BitIr::new();
    let m = ir.add_module("t");
    let a: Vec<Lit> = (0..4).map(|i| ir.add_input(m, "a", i).unwrap()).collect();
    let zero = vec![Lit::FALSE; 4];
    let (sums, _) = {
        let mut s = BitSink::new(&mut ir, m, None);
        build_adder(&mut s, AdderArch::KoggeStone, &a, &zero, Lit::FALSE, false).unwrap()
    };
    // a + 0 is a, and no gate reads a constant.
    assert_eq!(sums, a);
    for n in ir.nodes_of(m) {
        if matches!(ir.node_kind(n), NodeKind::And | NodeKind::Xor) {
            assert!(ir.fanins(n).iter().all(|f| f.node().raw() != 0), "{n}");
        }
    }
    // Equal gates are made once: the group propagates of Kogge-Stone share their ANDs.
    let mut seen = std::collections::BTreeSet::new();
    for n in ir.nodes_of(m) {
        if ir.node_kind(n) == NodeKind::And {
            let [x, y] = ir.fanins(n);
            assert!(
                seen.insert((x.raw().min(y.raw()), x.raw().max(y.raw()))),
                "{n}"
            );
        }
    }
}

#[test]
fn the_span_of_a_graph_is_the_bit_distance_of_its_cells() {
    // Eight positions. Kogge-Stone: 7 cells of distance 1, 6 of 2 and 4 of 4. Ripple: 7 of 1.
    assert_eq!(AdderArch::KoggeStone.graph(8).span(), 7 + 6 * 2 + 4 * 4);
    assert_eq!(AdderArch::Ripple.graph(8).span(), 7);
    // The long wires of Kogge-Stone dominate those of Brent-Kung at 64 bits.
    let (ks, bk) = (
        AdderArch::KoggeStone.graph(64).span(),
        AdderArch::BrentKung.graph(64).span(),
    );
    assert!(ks > 5 * bk, "{ks} {bk}");
}

#[test]
fn the_selection_rule_takes_the_least_area_that_meets_else_the_best_slack() {
    use sc_synth::adders::pick;
    // (slack, area): the second meets with the least area of those that meet.
    assert_eq!(pick(&[(5, 9.0), (0, 4.0), (7, 6.0)]), Some(1));
    // None meets: the best slack wins, a tie goes to the smaller area.
    assert_eq!(pick(&[(-5, 1.0), (-2, 9.0), (-2, 3.0)]), Some(2));
    // The first of equal ranks stays.
    assert_eq!(pick(&[(1, 2.0), (1, 2.0)]), Some(0));
    assert_eq!(pick(&[]), None);
}

/// The levels, fanout exponent and track exponent of Harris's taxonomy for `n = 2^big`.
fn clog(n: usize) -> u32 {
    n.trailing_zeros()
}

#[test]
fn every_taxonomy_point_has_its_published_levels_fanout_and_tracks() {
    // Harris 2003: logic levels L + l, fanout 2^f + 1, 2^t tracks, with l + f + t = L - 1.
    for n in [4usize, 8, 16, 32, 64] {
        let big = clog(n);
        for l in 0..big {
            for f in 0..(big - l) {
                let t = big - 1 - l - f;
                let g = PrefixGraph::taxonomy(n, l, f);
                let name = format!("n {n} l {l} f {f} t {t}");
                assert!(covers(&g), "{name}");
                // Harris counts the levels of Brent-Kung as 2L - 1; the operator levels of its graph
                // are 2L - 2 because the first down-sweep level overlaps the last up-sweep level.
                let want = if l == big - 1 { big + l - 1 } else { big + l };
                assert_eq!(g.depth(), want, "levels, {name}");
                let fo = g.max_fanout();
                // Harris: 2^f + 1. The sweeps of Brent-Kung read a group top once more for each
                // level of the sweep beyond the first (a top is read by the up-sweep above it and
                // by each down-sweep level below), so with l > 1 the count is 2^f + l at most.
                let top = (1usize << f) + 1 + (l as usize).saturating_sub(1);
                assert!(fo >= (1 << f) && fo <= top, "fanout {fo}, {name}");
                assert_eq!(g.tracks(), 1 << t, "tracks, {name}");
            }
        }
    }
}

#[test]
fn the_corners_and_edges_of_the_taxonomy_are_the_named_networks() {
    for n in [8usize, 16, 32, 64] {
        let big = clog(n);
        let sig = |g: PrefixGraph| g.signature();
        assert_eq!(
            sig(PrefixGraph::taxonomy(n, 0, 0)),
            sig(PrefixGraph::kogge_stone(n))
        );
        assert_eq!(
            sig(PrefixGraph::taxonomy(n, 0, big - 1)),
            sig(PrefixGraph::sklansky(n))
        );
        assert_eq!(
            sig(PrefixGraph::taxonomy(n, big - 1, 0)),
            sig(PrefixGraph::brent_kung(n))
        );
        // Han-Carlson is sparseness 2 with a Kogge-Stone core.
        assert_eq!(
            sig(PrefixGraph::taxonomy(n, 1, 0)),
            sig(PrefixGraph::sparse(n, 1))
        );
    }
}

#[test]
fn a_sparse_tree_has_one_level_more_than_the_minimum_and_a_wide_carry_fanout() {
    for n in [16usize, 32, 64] {
        let big = clog(n);
        for s in 1..big {
            let g = PrefixGraph::sparse(n, s);
            assert!(covers(&g), "n {n} s {s}");
            // The carry of the last group joins the combine level of the others.
            assert!(
                g.depth() == big + 1 || g.depth() == big,
                "levels, n {n} s {s}"
            );
            // The carry below a group is read by every position of the group.
            assert!(g.max_fanout() >= (1usize << s) - 1, "fanout, n {n} s {s}");
        }
    }
}

#[test]
fn the_catalogue_has_no_two_graphs_alike_and_starts_with_the_corners() {
    for m in [2usize, 5, 8, 24, 33, 64] {
        let c = AdderArch::catalogue(m);
        assert_eq!(&c[..4], &AdderArch::ALL[..], "m {m}");
        let mut sigs: Vec<_> = c.iter().skip(4).map(|a| a.graph(m).signature()).collect();
        let before = sigs.len();
        sigs.sort();
        sigs.dedup();
        assert_eq!(sigs.len(), before, "m {m}");
    }
    // 64 positions: the 21 points of the plane l + f + t = 5 (three of them the corners), ripple
    // and the sparse trees that are not Han-Carlson.
    assert!(
        AdderArch::catalogue(64).len() >= 22,
        "{}",
        AdderArch::catalogue(64).len()
    );
}

#[test]
fn a_constant_addend_is_an_incrementer_of_the_live_bits_not_a_graph_shifted_by_the_constants() {
    use sc_synth::adders::{dead_low_bits, live_positions};
    // a + 4 over seven bits: b has one live bit, bit 2.
    let w = 7usize;
    for arch in AdderArch::catalogue(w - 2) {
        let mut ir = BitIr::new();
        let m = ir.add_module("t");
        let a: Vec<Lit> = (0..w)
            .map(|i| ir.add_input(m, "a", i as u32).unwrap())
            .collect();
        let x2 = ir.add_input(m, "x", 0).unwrap();
        let b: Vec<Lit> = (0..w)
            .map(|i| if i == 2 { x2 } else { Lit::FALSE })
            .collect();
        // The two low bits make no carry; the graph runs over the five above.
        assert_eq!(dead_low_bits(&a, &b, Lit::FALSE), 2);
        assert_eq!(live_positions(&a, &b, Lit::FALSE), 5);
        // A carry-in makes every bit live.
        assert_eq!(dead_low_bits(&a, &b, a[0]), 0);
        let (sums, cout) = {
            let mut s = BitSink::new(&mut ir, m, None);
            build_adder(&mut s, arch, &a, &b, Lit::FALSE, true).unwrap()
        };
        let cout = cout.unwrap();
        for p in 0..(1u32 << (w + 1)) {
            let mut inputs = std::collections::HashMap::new();
            let mut va = 0u32;
            for i in 0..w {
                let bit = (p >> i) & 1 == 1;
                inputs.insert(a[i].node().raw(), bit);
                va |= u32::from(bit) << i;
            }
            let xv = (p >> w) & 1 == 1;
            inputs.insert(x2.node().raw(), xv);
            let z = va + (u32::from(xv) << 2);
            for (k, &s) in sums.iter().enumerate() {
                assert_eq!(
                    eval(&ir, s, &inputs),
                    (z >> k) & 1 == 1,
                    "{} p {p} bit {k}",
                    arch.name()
                );
            }
            assert_eq!(
                eval(&ir, cout, &inputs),
                (z >> w) & 1 == 1,
                "{} p {p} cout",
                arch.name()
            );
        }
    }
}

#[test]
fn an_incrementer_is_shallower_in_the_log_architectures_than_in_brent_kung() {
    use sc_synth::adders::dead_low_bits;
    let w = 32usize;
    let depth = |arch: AdderArch| {
        let mut ir = BitIr::new();
        let m = ir.add_module("t");
        let a: Vec<Lit> = (0..w)
            .map(|i| ir.add_input(m, "a", i as u32).unwrap())
            .collect();
        let x2 = ir.add_input(m, "x", 0).unwrap();
        let b: Vec<Lit> = (0..w)
            .map(|i| if i == 2 { x2 } else { Lit::FALSE })
            .collect();
        assert_eq!(dead_low_bits(&a, &b, Lit::FALSE), 2);
        let (sums, _) = {
            let mut s = BitSink::new(&mut ir, m, None);
            build_adder(&mut s, arch, &a, &b, Lit::FALSE, true).unwrap()
        };
        // The AND depth of the deepest sum.
        fn lv(ir: &BitIr, l: Lit, memo: &mut std::collections::HashMap<u32, u32>) -> u32 {
            let n = l.node();
            if let Some(&v) = memo.get(&n.raw()) {
                return v;
            }
            let v = match ir.node_kind(n) {
                NodeKind::And | NodeKind::Xor => {
                    let [x, y] = ir.fanins(n);
                    1 + lv(ir, x, memo).max(lv(ir, y, memo))
                }
                _ => 0,
            };
            memo.insert(n.raw(), v);
            v
        }
        let mut memo = std::collections::HashMap::new();
        sums.iter().map(|&s| lv(&ir, s, &mut memo)).max().unwrap()
    };
    let (bk, sk, ks) = (
        depth(AdderArch::BrentKung),
        depth(AdderArch::Sklansky),
        depth(AdderArch::KoggeStone),
    );
    eprintln!("incrementer depth: brent_kung {bk}, sklansky {sk}, kogge_stone {ks}");
    assert!(sk < bk && ks < bk, "{bk} {sk} {ks}");
}

#[test]
fn the_pruned_catalogue_keeps_brent_kung_the_fastest_and_the_smallest_within_the_bound() {
    for m in [8usize, 24, 33, 64] {
        let all = AdderArch::catalogue(m);
        let p = AdderArch::pruned(m, 8);
        assert!(p.len() <= 8 && p.len() >= 2, "m {m}: {}", p.len());
        assert!(p.contains(&AdderArch::BrentKung), "m {m}");
        // Every candidate is from the catalogue, in its order.
        let pos: Vec<usize> = p
            .iter()
            .map(|a| all.iter().position(|b| b == a).unwrap())
            .collect();
        assert!(pos.windows(2).all(|w| w[0] < w[1]), "m {m}: {pos:?}");
        // The shallowest graph of the catalogue is kept.
        let best = all.iter().map(|a| a.graph(m).depth()).min().unwrap();
        assert!(p.iter().any(|a| a.graph(m).depth() == best), "m {m}");
        // No kept candidate is beaten on every cost by a candidate of the catalogue, except
        // Brent-Kung, which stays as the adder of the lowering.
        let cost = |a: &AdderArch| {
            let g = a.graph(m);
            [
                g.depth() as usize,
                g.max_fanout(),
                g.tracks(),
                g.signature().len(),
            ]
        };
        for a in p.iter().filter(|a| **a != AdderArch::BrentKung) {
            let ca = cost(a);
            for b in &all {
                let cb = cost(b);
                assert!(
                    !(cb.iter().zip(&ca).all(|(x, y)| x <= y) && cb != ca),
                    "m {m}: {a:?} is beaten by {b:?}"
                );
            }
        }
    }
}

#[test]
fn the_code_of_every_architecture_gives_it_back_and_no_two_share_one() {
    let mut seen = std::collections::BTreeMap::new();
    for m in 1..=130 {
        for a in AdderArch::catalogue(m) {
            assert_eq!(AdderArch::from_code(a.code()), Some(a), "{}", a.name());
            if let Some(b) = seen.insert(a.code(), a) {
                assert_eq!(a, b, "code {} names two architectures", a.code());
            }
        }
    }
    assert_eq!(AdderArch::BrentKung.code(), 0);
    assert_eq!(AdderArch::from_code(0x3_0000), None);
    assert_eq!(AdderArch::from_code(4), Some(AdderArch::Profile));
    assert_eq!(AdderArch::Profile.code(), 4);
    assert_eq!(AdderArch::from_code(5), None);
}

#[test]
fn the_datapath_candidates_never_hold_ripple_and_keep_brent_kung_and_the_bound() {
    for m in [2usize, 3, 8, 24, 33, 48, 64, 77] {
        // Without the corners the list is the thinned one without the ripple adder.
        let mut plain = AdderArch::pruned(m, 8);
        plain.retain(|a| *a != AdderArch::Ripple);
        assert_eq!(AdderArch::datapath_candidates(m, 8, false), plain, "m {m}");
        let p = AdderArch::datapath_candidates(m, 8, true);
        assert!(!p.contains(&AdderArch::Ripple), "m {m}: {p:?}");
        // The others are the entries of the pruned list, in its order, with no refill.
        let mut same = AdderArch::pruned(m, 8);
        same.retain(|a| *a != AdderArch::Ripple);
        let mut rest = p.clone();
        rest.retain(|a| same.contains(a) || !AdderArch::DATAPATH_CORNERS.contains(a));
        assert_eq!(rest, same, "m {m}");
        assert!(p.contains(&AdderArch::BrentKung), "m {m}");
        assert!(
            p.len() <= 8 + AdderArch::DATAPATH_CORNERS.len(),
            "m {m}: {}",
            p.len()
        );
    }
}

#[test]
fn the_datapath_candidates_always_hold_the_graphs_of_sklansky_and_kogge_stone() {
    // 34 positions: the Pareto set by the four costs of the graph holds neither corner (a
    // taxonomy point has their depth with fewer cells or tracks), so the thinned list alone
    // offers no graph for a region whose operands arrive unevenly.
    let thinned = AdderArch::pruned(34, 8);
    assert!(!thinned.contains(&AdderArch::KoggeStone), "{thinned:?}");
    assert!(!thinned.contains(&AdderArch::Sklansky), "{thinned:?}");
    for m in [2usize, 3, 5, 8, 24, 33, 34, 48, 64, 77] {
        for max in [1usize, 4, 8] {
            let p = AdderArch::datapath_candidates(m, max, true);
            let sigs: Vec<_> = p.iter().map(|a| a.graph(m).signature()).collect();
            for corner in AdderArch::DATAPATH_CORNERS {
                assert!(
                    sigs.contains(&corner.graph(m).signature()),
                    "m {m} max {max}: {} is missing from {p:?}",
                    corner.name()
                );
            }
            // No graph twice: a corner that is the graph of an entry is not added.
            let mut once = sigs.clone();
            once.sort();
            once.dedup();
            assert_eq!(once.len(), sigs.len(), "m {m} max {max}: {p:?}");
            // Catalogue order, so a tie in the choice goes to the same candidate as before.
            let cat = AdderArch::catalogue(m);
            let at: Vec<usize> = p
                .iter()
                .map(|a| cat.iter().position(|x| x == a).unwrap())
                .collect();
            assert!(at.windows(2).all(|w| w[0] < w[1]), "m {m} max {max}: {p:?}");
        }
    }
}

#[test]
fn the_sink_shares_an_xor_over_complemented_operands() {
    let mut ir = BitIr::new();
    let m = ir.add_module("t");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let (x, y, z, w) = {
        let mut s = BitSink::new(&mut ir, m, None);
        let x = s.xor(a, b).unwrap();
        let y = s.xor(a.not(), b).unwrap();
        let z = s.xor(b.not(), a.not()).unwrap();
        let w = s.xor(b, a).unwrap();
        assert_eq!(s.made.len(), 1, "one gate for the four");
        (x, y, z, w)
    };
    assert_eq!(y, x.not());
    assert_eq!(z, x);
    assert_eq!(w, x);
}
