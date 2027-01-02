#![allow(
    clippy::float_cmp,
    clippy::unwrap_used,
    reason = "exact float checks; test helpers unwrap"
)]

use craft_rcx_rules::{Context, Rules};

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
    // The line is evaluated in nm, as the tables of OpenRCX are (the point 420 is on the grid).
    let line = |y1: f64, y2: f64| y2 - (y2 - y1) / (560.0 - 280.0) * (560.0 - 420.0);
    assert_eq!(got.coupling, line(a.coupling, b.coupling));
    assert_eq!(got.fringe, line(a.fringe, b.fringe));
    assert_eq!(got.res, line(a.res, b.res));
    assert!((got.res - 0.4).abs() < 1e-12);
    assert!((got.coupling - 0.03).abs() < 1e-9, "{}", got.coupling);
}

#[test]
fn lookup_reads_the_slot_of_the_4_nm_grid_not_the_spacing() {
    // Rows at 0.147, 0.150 and 0.250 um: the segment from 0.150 writes the points 150, 154, ...
    // into the slots 37, 38, ... A spacing of 0.200 um is in the slot 50, whose point is
    // 0.202 um (150 + 4 * 13), so the value is the one of the line at 0.202 um.
    let text = format!(
        "{HEAD}Metal 2 OVER\nWIDTH Table 1 entries: 0.14\n\nMetal 2 OVER 0\n\
         DIST count 3 width 0.14\n0.147 2e-4 1e-5 0.5\n0.150 1e-4 2e-5 0.5\n\
         0.250 5e-5 3e-5 0.3\nEND DIST\n\nEND DensityModel 0\n"
    );
    let r = ok(&text).0;
    let got = r.lookup(2, OVER0, 0.14, 0.2).unwrap();
    let line = |y1: f64, y2: f64, x: f64| y2 - (y2 - y1) / 100.0 * (250.0 - x);
    assert_eq!(got.dist_um, 0.202);
    assert_eq!(got.coupling, line(1e-4 * 1000.0, 5e-5 * 1000.0, 202.0));
    assert_ne!(got.coupling, line(1e-4 * 1000.0, 5e-5 * 1000.0, 200.0));
    // Within 4 nm of the last row: the last row. Below that: a point of the grid.
    assert_eq!(
        r.lookup(2, OVER0, 0.14, 0.246).unwrap(),
        r.tables[0].rows[2]
    );
    assert_eq!(r.lookup(2, OVER0, 0.14, 0.245).unwrap().dist_um, 0.246);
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

/// The lookup as `OpenRCX` builds and reads its tables (`extDistRCTable::interpolate`,
/// `mapInterpolate`, `getComputeRC`, `extRCmodel.cpp:239-318`, `643-702`): scan all tables and
/// rows, build the table of points on the 4 nm grid (each segment between two rows writes the
/// points `sep + 4 k` into the slot `sep / 4`, a later segment over an earlier one), and read
/// the slot of the spacing.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    reason = "spacings in nm are far below 2^52"
)]
fn brute(r: &Rules, metal: u8, ctx: Context, w: f64, d: f64) -> Option<craft_rcx_rules::Row> {
    if ctx == Context::ResOver || !w.is_finite() || !d.is_finite() {
        return None;
    }
    let mine: Vec<_> = r
        .tables
        .iter()
        .filter(|t| t.metal == metal && t.context == ctx)
        .collect();
    let mut best: Option<&craft_rcx_rules::Table> = None;
    let mut narrow: Option<&craft_rcx_rules::Table> = None;
    for t in &mine {
        if t.width_um <= w && best.is_none_or(|b| b.width_um < t.width_um) {
            best = Some(t);
        }
        if narrow.is_none_or(|n| t.width_um < n.width_um) {
            narrow = Some(t);
        }
    }
    let rows = &best.or(narrow)?.rows;
    let nm = |um: f64| (um * 1000.0).round() as i64;
    let (first, last) = (rows.first()?, rows.last()?);
    let dist = nm(d).max(0);
    if dist <= nm(first.dist_um) {
        return Some(*first);
    }
    if dist >= nm(last.dist_um) - 4 {
        return Some(*last);
    }
    let mut slots: std::collections::BTreeMap<i64, craft_rcx_rules::Row> =
        std::collections::BTreeMap::default();
    for p in rows.windows(2) {
        let (d1, d2) = (nm(p[0].dist_um), nm(p[1].dist_um));
        let mut x = d1;
        while x <= d2 {
            let line = |y1: f64, y2: f64| {
                let slope = (y2 - y1) / (d2 - d1) as f64;
                y2 - slope * (d2 - x) as f64
            };
            slots.insert(
                x / 4,
                craft_rcx_rules::Row {
                    dist_um: x as f64 / 1000.0,
                    coupling: line(p[0].coupling, p[1].coupling),
                    fringe: line(p[0].fringe, p[1].fringe),
                    res: line(p[0].res, p[1].res),
                },
            );
            x += 4;
        }
    }
    slots.get(&(dist / 4)).copied()
}

#[test]
fn indexed_lookup_equals_the_scan_on_the_sky130hd_file() {
    let (r, _) = craft_rcx_rules::read(SKY130HD, "rcx_patterns.rules").unwrap();
    let mut contexts: Vec<(u8, Context)> = r.tables.iter().map(|t| (t.metal, t.context)).collect();
    contexts.sort_by_key(|c| format!("{c:?}"));
    contexts.dedup();
    contexts.push((9, OVER0));
    contexts.push((1, Context::Over { below: 9 }));
    let widths = [0.0, 0.05, 0.14, 0.17, 0.2, 0.3, 0.5, 1.0, 1.6, 2.0, 10.0];
    let dists = [
        0.0, 0.1, 0.17, 0.2, 0.202, 0.34, 0.5, 0.54, 0.7, 0.88, 1.0, 1.9, 3.0, 8.0, 19.2, 30.0,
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
    let (r, _) = craft_rcx_rules::read(SKY130HD, "rcx_patterns.rules").unwrap();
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
