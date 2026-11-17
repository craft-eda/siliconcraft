#![allow(
    clippy::float_cmp,
    clippy::unwrap_used,
    reason = "exact float checks; test helpers unwrap"
)]

use sc_rcx_rules::{Context, Rules};

use super::reader::{HEAD, SMALL, ok};

fn rules() -> Rules {
    // Metal 2 over the substrate: width 0.14, rows at 0.14, 0.28, 0.56; width 0.28 table with
    // one row; metal 2 over metal 1: one row.
    let text = format!(
        "{HEAD}Metal 2 OVER\nWIDTH Table 2 entries: 0.14 0.28\n\nMetal 2 OVER 0\n\
         DIST count 3 width 0.14\n0.14 1e-4 2e-5 0.5\n0.28 5e-5 3e-5 0.5\n0.56 1e-5 4e-5 0.3\nEND DIST\n\
         DIST count 1 width 0.28\n0.28 9e-5 1e-5 0.25\nEND DIST\n\n\
         {}END DensityModel 0\n",
        SMALL
            .split("Metal 2 OVER 1")
            .nth(1)
            .map_or(String::new(), |s| format!("Metal 2 OVER 1{s}"))
    );
    ok(&text).0
}

const OVER0: Context = Context::Over { below: 0 };

#[test]
fn lookup_at_a_table_distance_equals_the_row() {
    let r = rules();
    for (i, t) in r.tables[0].rows.iter().enumerate() {
        let got = r.lookup(2, OVER0, 0.14, t.dist_um).unwrap();
        assert_eq!(got, *t, "row {i}");
    }
}

#[test]
fn lookup_between_rows_interpolates() {
    let r = rules();
    // Halfway between the rows at 0.28 and 0.56: the line through the two rows.
    let got = r.lookup(2, OVER0, 0.14, 0.42).unwrap();
    assert_eq!(got.dist_um, 0.42);
    let (a, b) = (r.tables[0].rows[1], r.tables[0].rows[2]);
    let line = |y1: f64, y2: f64| y2 - (y2 - y1) / (0.56 - 0.28) * (0.56 - 0.42);
    assert_eq!(got.coupling, line(a.coupling, b.coupling));
    assert_eq!(got.fringe, line(a.fringe, b.fringe));
    assert_eq!(got.res, line(a.res, b.res));
    assert!((got.res - 0.4).abs() < 1e-12);
    assert!((got.coupling - 0.03).abs() < 1e-9, "{}", got.coupling);
}

#[test]
fn lookup_outside_the_rows_takes_the_end_rows() {
    let r = rules();
    assert_eq!(r.lookup(2, OVER0, 0.14, 0.01).unwrap(), r.tables[0].rows[0]);
    assert_eq!(
        r.lookup(2, OVER0, 0.14, 100.0).unwrap(),
        r.tables[0].rows[2]
    );
}

#[test]
fn lookup_picks_the_table_by_width() {
    let r = rules();
    // Below the first width: the first table. Between: the one not above. From the last: the last.
    assert_eq!(
        r.lookup(2, OVER0, 0.05, 0.28).unwrap().coupling,
        5e-5 * 1000.0
    );
    assert_eq!(
        r.lookup(2, OVER0, 0.2, 0.28).unwrap().coupling,
        5e-5 * 1000.0
    );
    assert_eq!(
        r.lookup(2, OVER0, 0.28, 0.28).unwrap().coupling,
        9e-5 * 1000.0
    );
    assert_eq!(
        r.lookup(2, OVER0, 5.0, 0.28).unwrap().coupling,
        9e-5 * 1000.0
    );
}

#[test]
fn lookup_without_a_table_or_with_bad_input_is_none() {
    let r = rules();
    assert_eq!(r.lookup(3, OVER0, 0.14, 0.3), None);
    assert_eq!(r.lookup(2, Context::Over { below: 7 }, 0.14, 0.3), None);
    assert_eq!(r.lookup(2, Context::Under { above: 3 }, 0.14, 0.3), None);
    assert_eq!(r.lookup(2, OVER0, f64::NAN, 0.3), None);
    assert_eq!(r.lookup(2, OVER0, 0.14, f64::NAN), None);
    assert!(
        r.lookup(2, Context::Over { below: 1 }, 0.14, 0.14)
            .is_some()
    );
    // The resistance tables are keyed by two widths; no lookup.
    assert_eq!(r.lookup(2, Context::ResOver, 0.14, 0.3), None);
}
