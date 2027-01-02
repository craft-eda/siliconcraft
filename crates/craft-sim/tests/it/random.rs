//! Seeded property tests: random levelled graphs against a scalar reference; the same values at
//! any thread count and for any number of words.

use craft_kernel::run_at;
use craft_sim::{Counts, Values};

use crate::common::{Mode, Rng, Spec, build, check_lanes, inputs_of, random_graph, run, run_mode};

#[test]
fn random_graphs_match_the_scalar_reference() {
    let mut rng = Rng(20_261_120);
    for case in 0..120 {
        let inputs = 1 + rng.below(6);
        let gates = 1 + rng.below(40);
        let specs = random_graph(&mut rng, inputs, gates, case % 2 == 0);
        let w = [1, 2, 3, 4, 5, 12, 13][case % 7];
        let (g, ids, vals, rows) = run(&specs, w, case as u64);
        check_lanes(&specs, &g, &ids, &vals, &rows);
    }
}

#[test]
fn placed_and_ordered_graphs_match_the_scalar_reference() {
    let mut rng = Rng(20_261_121);
    for case in 0..120 {
        let inputs = 1 + rng.below(6);
        let gates = 1 + rng.below(60);
        let specs = random_graph(&mut rng, inputs, gates, false);
        let w = [1, 2, 3, 5, 12, 13][case % 6];
        for mode in [Mode::Placed, Mode::Ordered] {
            let (g, ids, vals, rows) = run_mode(&specs, w, case as u64, mode);
            check_lanes(&specs, &g, &ids, &vals, &rows);
        }
    }
}

#[test]
fn the_words_of_a_row_are_independent_lanes() {
    // Evaluating `w` words at once equals evaluating each word alone, for W = 1, 4, 8, 16.
    let mut rng = Rng(5);
    let specs = random_graph(&mut rng, 5, 60, true);
    let (g, ids) = build(&specs);
    let n_in = inputs_of(&specs);
    let seed_rows: Vec<Vec<u64>> = (0..n_in)
        .map(|_| (0..16).map(|_| rng.next()).collect())
        .collect();
    let eval = |lo: usize, w: usize| {
        let mut v = Values::new(&g, w).unwrap();
        let mut k = 0;
        for (i, s) in specs.iter().enumerate() {
            if matches!(s, Spec::Input) {
                v.row_mut(g.slot(ids[i]))
                    .copy_from_slice(&seed_rows[k][lo..lo + w]);
                k += 1;
            }
        }
        g.evaluate(&mut v);
        v
    };
    let single: Vec<Values> = (0..16).map(|j| eval(j, 1)).collect();
    for w in [1usize, 4, 5, 8, 12, 13, 16] {
        let all = eval(0, w);
        for j in 0..w {
            for &id in &ids {
                let s = g.slot(id);
                assert_eq!(
                    all.row(s)[j],
                    single[j].row(s)[0],
                    "w {w} word {j} slot {s}"
                );
            }
        }
    }
}

/// A wide, deep graph: levels of thousands of nodes, so that the pool splits them.
fn wide(rng: &mut Rng, width: usize, depth: usize, tables: bool) -> Vec<Spec> {
    let mut specs: Vec<Spec> = (0..width).map(|_| Spec::Input).collect();
    for d in 1..=depth {
        let base = (d - 1) * width;
        for i in 0..width {
            let a = (base + rng.below(width), rng.below(2) == 0);
            let b = (base + rng.below(width), rng.below(2) == 0);
            let c = (base + rng.below(width), rng.below(2) == 0);
            specs.push(match rng.below(if tables { 4 } else { 3 }) {
                0 => Spec::And(a, b),
                1 => Spec::Xor(a, b),
                2 => Spec::Mux(a, b, c),
                _ => Spec::Table(rng.next(), vec![a, b, c, (base + i, false)]),
            });
        }
    }
    specs
}

/// The counts of a row after two blocks (`w * 64` lanes, then `w * 64 - 5`, both the row of
/// `vals`), one lane at a time: ones, and lanes that differ from the lane before.
fn direct(row: &[u64], w: usize) -> (u64, u64) {
    let mut stream: Vec<bool> = Vec::new();
    for lanes in [w * 64, w * 64 - 5] {
        stream.extend((0..lanes).map(|l| row[l / 64] >> (l % 64) & 1 == 1));
    }
    let ones = stream.iter().filter(|&&b| b).count() as u64;
    let toggles = stream.windows(2).filter(|p| p[0] != p[1]).count() as u64;
    (ones, toggles)
}

#[test]
fn values_and_counts_are_the_same_at_1_and_8_threads_and_match_the_reference() {
    let mut rng = Rng(11);
    // 9000 nodes per level: more than one task even at W = 1.
    let with_tables = wide(&mut rng, 9000, 3, true);
    let plain = wide(&mut rng, 9000, 3, false);
    for (specs, mode) in [
        (&with_tables, Mode::Builder),
        (&plain, Mode::Builder),
        (&plain, Mode::Placed),
    ] {
        for w in [1usize, 4, 16] {
            let go = |threads: usize| {
                run_at(threads, || {
                    let (g, ids, vals, rows) = run_mode(specs, w, 3, mode);
                    let mut counts = Counts::new(vals.rows());
                    counts.add(&vals, w * 64);
                    counts.add(&vals, w * 64 - 5);
                    (g, ids, vals, rows, counts)
                })
                .unwrap()
            };
            let (g, ids, v1, rows, c1) = go(1);
            let (_, _, v8, _, c8) = go(8);
            assert_eq!(v1, v8, "values, {mode:?} w {w}");
            assert_eq!(c1, c8, "counts, {mode:?} w {w}");
            // Every row of the counts against a direct count of the row: the chunks of rows
            // that the counting is cut into cannot be told apart by comparing thread counts.
            assert!(c1.len() > 20_000);
            for s in 0..c1.len() {
                let (ones, toggles) = direct(v1.row(s), w);
                let c = c1.row(s);
                assert_eq!(
                    (c.ones, c.toggles),
                    (ones, toggles),
                    "{mode:?} w {w} row {s}"
                );
            }
            // A sample of the reference: every 997th node.
            for j in 0..w {
                for l in [0usize, 17, 63] {
                    let ins: Vec<bool> = rows.iter().map(|r| r[j] >> l & 1 == 1).collect();
                    let want = crate::common::lane(specs, &ins);
                    for n in (0..want.len()).step_by(997) {
                        assert_eq!(
                            v1.row(g.slot(ids[n]))[j] >> l & 1 == 1,
                            want[n],
                            "{mode:?} w {w} node {n}"
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn the_cut_of_a_wide_level_follows_the_words_of_each_call() {
    // One graph run at W = 1, 16, 1, 4: the cached tasks are made for the words of the call.
    let mut rng = Rng(77);
    let specs = wide(&mut rng, 9000, 3, true);
    let (g, ids) = build(&specs);
    let n_in = inputs_of(&specs);
    let fresh = |w: usize| run(&specs, w, 5).2;
    for w in [1usize, 16, 1, 4, 4, 16] {
        let mut v = Values::new(&g, w).unwrap();
        let mut r = Rng(5);
        for (i, s) in specs.iter().enumerate() {
            if matches!(s, Spec::Input) {
                let row: Vec<u64> = (0..w).map(|_| r.next()).collect();
                v.row_mut(g.slot(ids[i])).copy_from_slice(&row);
            }
        }
        assert_eq!(n_in, 9000);
        g.evaluate(&mut v);
        assert_eq!(v, fresh(w), "w {w}");
    }
}
