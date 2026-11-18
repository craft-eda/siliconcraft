use sc_rcx_rules::{Context, Row, Rules, SectionCounts, Table};

use crate::common::*;

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-9
}

#[test]
fn metal_above_part_of_a_wire_changes_the_table_over_its_width() {
    let mut w = World::new();
    let [a, _] = w.route(["a", "b"], |t, [a, b]| {
        t.add_seg(wire(a, M1, pt(0, 0), pt(10_000, 0), 140))
            .unwrap();
        // An m2 wire crosses over it: 0.14 um wide at x = 4 um.
        t.add_seg(wire(b, M2, pt(4_000, -2_000), pt(4_000, 2_000), 140))
            .unwrap();
    });
    let rules = rules();
    let out = run(&w, &rules, &metal_of);
    let over = side_c(&rules, 1, Context::Over { below: 0 }, 0.14);
    let under = side_c(&rules, 1, Context::Under { above: 2 }, 0.14);
    assert_ne!(over, under);
    let want = (10.0 - 0.14) * 2.0 * over + 0.14 * 2.0 * under;
    assert!(
        close(total(rc_of(&out, a)), want),
        "{} {want}",
        total(rc_of(&out, a))
    );
}

#[test]
fn metal_below_and_above_give_the_over_under_table_only_where_both_are() {
    let mut w = World::new();
    let [a, _, _] = w.route(["a", "b", "c"], |t, [a, b, c]| {
        t.add_seg(wire(a, M2, pt(0, 5_000), pt(10_000, 5_000), 140))
            .unwrap();
        // m1 below and m3 above at x = 3 um; m3 alone at x = 7 um.
        t.add_seg(wire(b, M1, pt(3_000, 4_000), pt(3_000, 6_000), 140))
            .unwrap();
        t.add_seg(wire(c, M3, pt(3_000, 4_000), pt(3_000, 6_000), 140))
            .unwrap();
        t.add_seg(wire(c, M3, pt(7_000, 4_000), pt(7_000, 6_000), 140))
            .unwrap();
    });
    let rules = rules();
    let out = run(&w, &rules, &metal_of);
    let side = |ctx| side_c(&rules, 2, ctx, 0.14);
    let want = (10.0 - 0.28) * 2.0 * side(Context::Over { below: 0 })
        + 0.14 * 2.0 * side(Context::OverUnder { below: 1, above: 3 })
        + 0.14 * 2.0 * side(Context::Under { above: 3 });
    assert!(
        close(total(rc_of(&out, a)), want),
        "{} {want}",
        total(rc_of(&out, a))
    );
}

#[test]
fn a_missing_table_falls_back_to_a_simpler_one_with_a_note() {
    let mut w = World::new();
    let [a, _] = w.route(["a", "b"], |t, [a, b]| {
        t.add_seg(wire(a, M1, pt(0, 0), pt(10_000, 0), 170))
            .unwrap();
        t.add_seg(wire(b, M2, pt(4_000, -2_000), pt(4_000, 2_000), 140))
            .unwrap();
    });
    let row = |dist_um, fringe| Row {
        dist_um,
        coupling: 0.0,
        fringe,
        res: 0.0,
    };
    // Only `OVER 0` for metal 1: the crossing region has no `UNDER 2` table.
    let rules = Rules::from_tables(
        2,
        false,
        SectionCounts::default(),
        vec![Table {
            metal: 1,
            context: Context::Over { below: 0 },
            width_um: 0.17,
            rows: vec![row(0.34, 0.1), row(2.0, 0.05)],
        }],
    );
    let out = run(&w, &rules, &metal_of);
    let note: Vec<&str> = out
        .1
        .iter()
        .filter(|d| d.code().as_str() == "EXT0103")
        .map(|d| d.message.as_str())
        .collect();
    assert_eq!(note.len(), 1, "{:?}", out.1);
    assert!(
        note[0].contains("net a") && note[0].contains("metal 1, UNDER 2 replaced by OVER 0"),
        "{}",
        note[0]
    );
    assert!(
        close(total(rc_of(&out, a)), 10.0 * 2.0 * 0.05),
        "{}",
        total(rc_of(&out, a))
    );
}

#[test]
fn the_nearest_of_two_neighbours_on_one_side_sets_the_spacing() {
    let mut w = World::new();
    // Edge to edge: 0.34 um to `b`, 0.68 um to `c`, both rows of the table.
    let [a, _, _] = w.route(["a", "b", "c"], |t, [a, b, c]| {
        t.add_seg(wire(a, M1, pt(0, 0), pt(10_000, 0), 140))
            .unwrap();
        t.add_seg(wire(b, M1, pt(0, 480), pt(10_000, 480), 140))
            .unwrap();
        t.add_seg(wire(c, M1, pt(0, 820), pt(10_000, 820), 140))
            .unwrap();
    });
    let out = run(&w, &rules(), &metal_of);
    let want = 10.0 * (NEAR + FAR);
    assert!(
        close(total(rc_of(&out, a)), want),
        "{} {want}",
        total(rc_of(&out, a))
    );
}
