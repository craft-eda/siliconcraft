//! The prefix graphs and the multiplier counts of the arithmetic catalogue against published
//! bounds: Snir's bound `size + depth >= 2n - 2` for a prefix circuit, the sizes and depths of
//! the ripple, Sklansky and Kogge-Stone graphs, the counters of the Dadda tree and the rows of
//! the Booth forms.

#![allow(clippy::unwrap_used, reason = "helpers of a test on small widths")]

use sc_synth::multipliers::{MulForm, multiplier_module};
use sc_synth::prefix::{AdderArch, PrefixGraph};

use crate::prefix_min::LAI_TABLE_1;

/// The size and depth of a graph as a prefix circuit: the operators that some prefix reads and
/// the levels to the deepest prefix, with the distances from the bound of Snir and from the
/// logarithmic depth.
struct Snir {
    size: usize,
    depth: u32,
    /// `size + depth - (2n - 2)`.
    deficiency: i64,
    /// `depth - ceil(log2 n)`.
    log_gap: i64,
}

fn snir(g: &PrefixGraph) -> Snir {
    let n = g.positions();
    let mut live = vec![false; n + g.combs.len()];
    let mut stack: Vec<usize> = g.top.clone();
    while let Some(c) = stack.pop() {
        if !std::mem::replace(&mut live[c], true) && c >= n {
            let (hi, lo) = g.combs[c - n];
            stack.push(hi);
            stack.push(lo);
        }
    }
    let size = live[n..].iter().filter(|l| **l).count();
    let depth = g.depth();
    let log2 = if n == 0 {
        0
    } else {
        n.next_power_of_two().ilog2()
    };
    let n_i = i64::try_from(n).unwrap();
    Snir {
        size,
        depth,
        deficiency: i64::try_from(size).unwrap() + i64::from(depth) - (2 * n_i - 2),
        log_gap: i64::from(depth) - i64::from(log2),
    }
}

fn i(n: usize) -> i64 {
    i64::try_from(n).unwrap()
}

fn log2(n: usize) -> i64 {
    i64::from(n.next_power_of_two().trailing_zeros())
}

#[test]
fn ripple_is_on_the_size_plus_depth_bound_and_serial() {
    for n in [2usize, 5, 8, 16, 53] {
        let s = snir(&PrefixGraph::ripple(n));
        assert_eq!(
            (s.size, s.depth),
            (n - 1, u32::try_from(n - 1).unwrap()),
            "{n}"
        );
        assert_eq!(s.deficiency, 0, "{n}");
        assert_eq!(s.log_gap, i(n - 1) - log2(n), "{n}");
    }
}

#[test]
fn sklansky_and_kogge_stone_have_their_published_size_and_log_depth() {
    for n in [4usize, 8, 16, 64] {
        let l = log2(n);
        let sk = snir(&PrefixGraph::sklansky(n));
        assert_eq!(i(sk.size), (i(n) / 2) * l, "sklansky {n}");
        assert_eq!(i64::from(sk.depth), l);
        assert_eq!(sk.log_gap, 0);
        assert_eq!(sk.deficiency, (i(n) / 2) * l + l - (2 * i(n) - 2));
        let ks = snir(&PrefixGraph::kogge_stone(n));
        assert_eq!(i(ks.size), i(n) * l - i(n) + 1, "kogge-stone {n}");
        assert_eq!(i64::from(ks.depth), l);
        assert_eq!(ks.log_gap, 0);
    }
}

#[test]
fn every_catalogue_graph_meets_both_bounds_and_a_miscounted_one_does_not() {
    for n in [3usize, 8, 24, 32, 53, 64] {
        for a in AdderArch::catalogue(n) {
            let s = snir(&a.graph(n));
            assert!(s.deficiency >= 0, "{} {n}: {:?}", a.name(), s.deficiency);
            assert!(s.log_gap >= 0, "{} {n}: {:?}", a.name(), s.log_gap);
        }
    }
    // A ripple graph with its last operator dropped is no prefix circuit: the top of the last
    // position is the prefix of the one before, so the size is one short and the deficiency is
    // negative.
    let mut g = PrefixGraph::ripple(8);
    g.combs.pop();
    let last = g.top.len() - 1;
    g.top[last] = g.combs.len() + g.top.len() - 1;
    assert!(snir(&g).deficiency < 0);
}

/// The nine rows of Table 1 of Lai et al. (`LAI_TABLE_1` of `prefix_min.rs`, with its source)
/// each satisfy their own identity: the bound of Snir is `2n - 2 - level`, and no published size
/// is below it.
#[test]
fn the_published_prefix_rows_are_consistent() {
    assert_eq!(LAI_TABLE_1.len(), 9);
    for r in &LAI_TABLE_1 {
        assert_eq!(r.snir, 2 * r.n - 2 - r.level as usize, "{}", r.n);
        assert!(r.best_known >= r.snir && r.arithtreerl >= r.snir, "{}", r.n);
        assert!(r.arithtreerl <= r.best_known, "{} {}", r.n, r.level);
        assert!(r.area_heuristic >= r.best_known, "{} {}", r.n, r.level);
    }
}

/// Our Sklansky graph has the size that the table gives for it (192 operators at 64 bits and 448
/// at 128), and no catalogue graph at a published width and depth is below the bound of Snir or
/// the published size of `ArithTreeRL`, which would be a miscounted graph. Mutation: a Sklansky
/// builder that drops one operator fails the first assertion.
#[test]
fn our_graphs_are_consistent_with_the_published_sizes() {
    for r in LAI_TABLE_1.iter().filter(|r| r.sklansky.is_some()) {
        let s = snir(&PrefixGraph::sklansky(r.n));
        assert_eq!(Some(s.size), r.sklansky, "{}", r.n);
        assert_eq!(s.depth, r.level);
    }
    for n in [64usize, 128] {
        for a in AdderArch::catalogue(n) {
            let s = snir(&a.graph(n));
            if let Some(p) = LAI_TABLE_1.iter().find(|r| r.n == n && r.level == s.depth) {
                assert!(s.size >= p.snir, "{} {n}: {}", a.name(), s.size);
                assert!(s.size >= p.arithtreerl, "{} {n}: {}", a.name(), s.size);
            }
        }
    }
}

/// The adder of the lowering is the first candidate of every width, so a row of it is the row of
/// the netlists `lower` makes.
#[test]
fn the_catalogue_starts_with_the_adder_of_the_architecture_table() {
    for w in [8usize, 16, 24, 32, 53, 64] {
        assert_eq!(
            AdderArch::catalogue(w)[0],
            AdderArch::CANONICAL,
            "width {w}"
        );
    }
}

/// The partial product rows are the multiplier bits for the AND array and the digits for Booth:
/// `ceil((n + 1) / r)` unsigned and `ceil(n / r)` signed for the radix `2^r`; the Dadda tree of
/// the unsigned AND array has `n^2 - 4n + 3` full and `n - 1` half adders (35 and 7 at 8 bits).
#[test]
fn the_multiplier_counts_are_the_published_ones() {
    for n in [4usize, 8, 16, 24] {
        for signed in [false, true] {
            let k = n + usize::from(!signed);
            for form in MulForm::ALL {
                let b = multiplier_module(form, n, signed).unwrap();
                let rows = match form {
                    MulForm::AndDadda => n,
                    MulForm::Booth4 => k.div_ceil(2),
                    MulForm::Booth8 => k.div_ceil(3),
                };
                assert_eq!(b.rows, rows, "{} {n} signed {signed}", form.name());
                if form == MulForm::AndDadda && !signed {
                    assert_eq!(
                        (b.full, b.half),
                        (n * n - 4 * n + 3, n - 1),
                        "{} {n}",
                        form.name()
                    );
                }
            }
        }
    }
    let b = multiplier_module(MulForm::AndDadda, 8, false).unwrap();
    assert_eq!((b.full, b.half), (35, 7));
}
