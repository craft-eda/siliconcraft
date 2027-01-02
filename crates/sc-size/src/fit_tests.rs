//! Unit tests of the table fits on hand-made tables.
#![allow(clippy::unwrap_used, reason = "test code")]

use craft_db::library::{Table, TableVar};

use crate::fit::{Grid, SizeTable, axis_points, estimate_of, minorant_of};

fn table(
    var_1: TableVar,
    i1: Vec<f64>,
    var_2: Option<TableVar>,
    i2: Vec<f64>,
    v: Vec<f64>,
) -> Table {
    Table {
        var_1: Some(var_1),
        index_1: i1,
        var_2,
        index_2: i2,
        values: v,
    }
}

#[test]
fn a_grid_reads_either_axis_order_and_interpolates_bilinearly() {
    // Rows are slews 10 and 20, columns loads 1, 2, 4: value = 100 s + c.
    let a = table(
        TableVar::InputSlewPs,
        vec![10.0, 20.0],
        Some(TableVar::LoadFf),
        vec![1.0, 2.0, 4.0],
        vec![1001.0, 1002.0, 1004.0, 2001.0, 2002.0, 2004.0],
    );
    // The same table with the load as the first axis.
    let b = table(
        TableVar::LoadFf,
        vec![1.0, 2.0, 4.0],
        Some(TableVar::InputSlewPs),
        vec![10.0, 20.0],
        vec![1001.0, 2001.0, 1002.0, 2002.0, 1004.0, 2004.0],
    );
    let (ga, gb) = (Grid::of(&a).unwrap(), Grid::of(&b).unwrap());
    assert_eq!(ga, gb);
    // 100 s + c is bilinear: exact between the nodes, clamped outside.
    assert!((ga.at(15.0, 3.0) - 1503.0).abs() < 1e-9);
    assert!((ga.at(10.0, 4.0) - 1004.0).abs() < 1e-9);
    assert!((ga.at(5.0, 8.0) - 1004.0).abs() < 1e-9);
    // A bad axis or a wrong size is refused.
    let mut bad = a.clone();
    bad.index_2[0] = 0.0;
    assert!(Grid::of(&bad).is_none());
    let mut short = a;
    short.values.pop();
    assert!(Grid::of(&short).is_none());
}

#[test]
fn axis_points_cover_the_range_with_equal_steps() {
    let p = axis_points(&[10.0, 20.0, 40.0], 2, 12.0, 40.0);
    assert_eq!(p, vec![12.0, 15.0, 20.0, 30.0, 40.0]);
    assert_eq!(axis_points(&[5.0], 3, 0.0, f64::INFINITY), vec![5.0]);
}

/// `d = 12 + 0.4 s + 9 c / x` on the slews and loads of each size.
fn posynomial() -> Vec<SizeTable> {
    [1.0, 2.0, 4.0]
        .iter()
        .map(|&x| {
            let s = vec![5.0, 20.0, 80.0, 300.0];
            let c = vec![x, 4.0 * x, 16.0 * x, 64.0 * x];
            let mut v = Vec::new();
            for &sv in &s {
                for &cv in &c {
                    v.push(12.0 + 0.4 * sv + 9.0 * cv / x);
                }
            }
            SizeTable {
                grid: Grid {
                    s,
                    c,
                    v,
                    has_s: true,
                    has_c: true,
                },
                x,
                c_hi: f64::INFINITY,
            }
        })
        .collect()
}

#[test]
fn the_minorant_of_a_posynomial_is_below_it_and_close() {
    let tabs = posynomial();
    let p = minorant_of(&tabs, 5.0, 300.0, 8).unwrap();
    let est = estimate_of(&tabs, 5.0, 300.0, 8).unwrap();
    let (mut below, mut above, mut est_err) = (0.0_f64, f64::NEG_INFINITY, 0.0_f64);
    for t in &tabs {
        for &s in &axis_points(&t.grid.s, 6, 5.0, 300.0) {
            for &c in &axis_points(&t.grid.c, 6, 0.0, f64::INFINITY) {
                let v = t.grid.at(s, c);
                let m = p.eval(s, c, t.x);
                above = above.max((m - v) / v);
                below = below.max((v - m) / v);
                est_err = est_err.max(((est.eval(s, c, t.x) - v) / v).abs());
            }
        }
    }
    assert!(above <= 1e-9, "above by {above}");
    assert!(below < 0.13, "loses {below} of the delay");
    assert!(est_err < 0.06, "estimate off by {est_err}");
    assert!(p.w.iter().all(|w| w[1] >= 0.0 && w[2] >= 0.0));
}

#[test]
fn a_table_without_axes_and_a_single_size_fit_a_constant() {
    let t = SizeTable {
        grid: Grid {
            s: vec![1.0],
            c: vec![1.0],
            v: vec![42.0],
            has_s: false,
            has_c: false,
        },
        x: 1.0,
        c_hi: f64::INFINITY,
    };
    let p = minorant_of(std::slice::from_ref(&t), 1.0, 1.0, 4).unwrap();
    assert!((p.eval(7.0, 3.0, 1.0) - 42.0).abs() < 1e-6);
    assert!(p.eval(7.0, 3.0, 1.0) <= 42.0 + 1e-9);
}

#[test]
fn a_value_at_or_below_zero_is_kept_by_the_offset() {
    let t = SizeTable {
        grid: Grid {
            s: vec![10.0, 20.0],
            c: vec![1.0, 2.0],
            v: vec![-3.0, -1.0, 2.0, 5.0],
            has_s: true,
            has_c: true,
        },
        x: 1.0,
        c_hi: f64::INFINITY,
    };
    let tabs = [t];
    let p = minorant_of(&tabs, 10.0, 20.0, 3).unwrap();
    assert!(p.offset > 3.0);
    for &s in &[10.0, 15.0, 20.0] {
        for &c in &[1.0, 1.5, 2.0] {
            assert!(p.eval(s, c, 1.0) <= tabs[0].grid.at(s, c) + 1e-9);
        }
    }
}
