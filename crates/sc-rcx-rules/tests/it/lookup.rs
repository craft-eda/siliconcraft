#![allow(
    clippy::float_cmp,
    clippy::unwrap_used,
    reason = "exact float checks; test helpers unwrap"
)]

use sc_rcx_rules::{Context, Rules};

use super::reader::{HEAD, SKY130HD, SMALL, ok};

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

/// The lookup by scanning all tables and rows, as the definition says.
fn brute(r: &Rules, metal: u8, ctx: Context, w: f64, d: f64) -> Option<sc_rcx_rules::Row> {
    if ctx == Context::ResOver || !w.is_finite() || !d.is_finite() {
        return None;
    }
    let mine: Vec<_> = r
        .tables
        .iter()
        .filter(|t| t.metal == metal && t.context == ctx)
        .collect();
    let mut best: Option<&sc_rcx_rules::Table> = None;
    let mut narrow: Option<&sc_rcx_rules::Table> = None;
    for t in &mine {
        if t.width_um <= w && best.is_none_or(|b| b.width_um < t.width_um) {
            best = Some(t);
        }
        if narrow.is_none_or(|n| t.width_um < n.width_um) {
            narrow = Some(t);
        }
    }
    let rows = &best.or(narrow)?.rows;
    let (first, last) = (rows.first()?, rows.last()?);
    if d <= first.dist_um {
        return Some(*first);
    }
    if d >= last.dist_um {
        return Some(*last);
    }
    for p in rows.windows(2) {
        if p[0].dist_um < d && d <= p[1].dist_um {
            let line = |y1: f64, y2: f64| {
                y2 - (y2 - y1) / (p[1].dist_um - p[0].dist_um) * (p[1].dist_um - d)
            };
            return Some(sc_rcx_rules::Row {
                dist_um: d,
                coupling: line(p[0].coupling, p[1].coupling),
                fringe: line(p[0].fringe, p[1].fringe),
                res: line(p[0].res, p[1].res),
            });
        }
    }
    None
}

#[test]
fn indexed_lookup_equals_the_scan_on_the_sky130hd_file() {
    let (r, _) = sc_rcx_rules::read(SKY130HD, "rcx_patterns.rules").unwrap();
    let mut contexts: Vec<(u8, Context)> = r.tables.iter().map(|t| (t.metal, t.context)).collect();
    contexts.sort_by_key(|c| format!("{c:?}"));
    contexts.dedup();
    contexts.push((9, OVER0));
    contexts.push((1, Context::Over { below: 9 }));
    let widths = [0.0, 0.05, 0.14, 0.17, 0.2, 0.3, 0.5, 1.0, 1.6, 2.0, 10.0];
    let dists = [
        0.0, 0.1, 0.17, 0.2, 0.34, 0.5, 0.7, 1.0, 1.9, 3.0, 8.0, 19.2, 30.0,
    ];
    let mut some = 0;
    for &(m, c) in &contexts {
        for &w in &widths {
            for &d in &dists {
                let (got, want) = (r.lookup(m, c, w, d), brute(&r, m, c, w, d));
                assert_eq!(got, want, "{m} {c:?} {w} {d}");
                some += usize::from(got.is_some());
            }
        }
    }
    assert!(some > 1000, "{some}");
}

#[test]
fn equal_widths_take_the_first_table_and_note() {
    let text = format!(
        "{HEAD}Metal 2 OVER\nWIDTH Table 2 entries: 0.14 0.14\n\nMetal 2 OVER 0\n\
         DIST count 1 width 0.14\n0.14 1e-4 2e-5 0.5\nEND DIST\n\
         DIST count 1 width 0.14\n0.14 9e-4 2e-5 0.5\nEND DIST\nEND DensityModel 0\n"
    );
    let (r, notes) = ok(&text);
    assert_eq!(r.tables.len(), 2);
    assert_eq!(
        r.lookup(2, OVER0, 0.14, 0.14).unwrap().coupling,
        1e-4 * 1000.0
    );
    assert_eq!(
        r.lookup(2, OVER0, 1.0, 0.14).unwrap().coupling,
        1e-4 * 1000.0
    );
    let n = notes
        .iter()
        .find(|n| n.code().as_str() == "RCX0123")
        .unwrap();
    assert!(n.message.starts_with("line 19:"), "{}", n.message);
    assert!(
        n.message.contains("metal 2 OVER 0 of width 0.14"),
        "{}",
        n.message
    );
}

fn res_rules() -> Rules {
    // Metal 2: a table of width 0.14 and one of width 0.28; `RESOVER 1` has other values that
    // are not used; metal 3 has no `RESOVER` table.
    let text = format!(
        "{HEAD}Metal 2 RESOVER\nWIDTH Table 2 entries: 0.14 0.28\n\nMetal 2 RESOVER 0\n\
         DIST count 2 width 0.14\n0 0 0 0.00120566\n0 0.23 0 0.00120566\nEND DIST\n\
         DIST count 1 width 0.28\n0 0 0 0.0006\nEND DIST\n\n\
         Metal 2 RESOVER 1\nDIST count 1 width 0.14\n0 0 0 0.9\nEND DIST\n\
         END DensityModel 0\n"
    );
    ok(&text).0
}

#[test]
fn the_resistance_per_um_is_row_0_of_the_table_of_the_width() {
    let r = res_rules();
    assert_eq!(r.res_per_um(2, 0.14), Some(0.001_205_66));
    // The largest width not above, the narrowest table below it.
    assert_eq!(r.res_per_um(2, 0.2), Some(0.001_205_66));
    assert_eq!(r.res_per_um(2, 0.1), Some(0.001_205_66));
    assert_eq!(r.res_per_um(2, 0.28), Some(0.0006));
    assert_eq!(r.res_per_um(2, 5.0), Some(0.0006));
}

#[test]
fn no_resistance_for_a_metal_without_a_resover_table_or_a_bad_width() {
    let r = res_rules();
    assert_eq!(r.res_per_um(3, 0.14), None);
    assert_eq!(r.res_per_um(2, f64::NAN), None);
    // The tables of the lookup are not resistance tables.
    assert_eq!(rules().res_per_um(2, 0.14), None);
}

#[test]
fn the_resistances_of_sky130hd_are_the_values_of_the_platform() {
    let (r, _) = sc_rcx_rules::read(SKY130HD, "rcx_patterns.rules").unwrap();
    for (metal, width, per_um) in [
        (1, 0.17, 0.068_170_5),
        (2, 0.14, 0.001_205_66),
        (3, 0.14, 0.001_221_33),
        (4, 0.3, 0.000_166_283),
        (5, 0.3, 0.000_168_094),
        (6, 1.6, 0.000_018_356_3),
    ] {
        assert_eq!(r.res_per_um(metal, width), Some(per_um), "metal {metal}");
    }
}
