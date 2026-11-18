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
    let want = (10.14 - 0.14) * 2.0 * over + 0.14 * 2.0 * under;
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
    let want = (10.14 - 0.28) * 2.0 * side(Context::Over { below: 0 })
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
        close(total(rc_of(&out, a)), 10.17 * 2.0 * 0.05),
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
    let want = 10.14 * (NEAR + FAR);
    assert!(
        close(total(rc_of(&out, a)), want),
        "{} {want}",
        total(rc_of(&out, a))
    );
}

#[test]
fn the_extension_of_a_crossing_wire_reaches_the_wire_under_it() {
    let mut w = World::new();
    // The m2 wire ends at y = 0.1 um, 0.03 um short of the m1 wire's edge (0.07 um); its
    // extension of half the width (0.07 um) reaches 0.03 um into it.
    let [a, _] = w.route(["a", "b"], |t, [a, b]| {
        t.add_seg(wire(a, M1, pt(0, 0), pt(10_000, 0), 140))
            .unwrap();
        t.add_seg(wire(b, M2, pt(4_000, 100), pt(4_000, 2_000), 140))
            .unwrap();
    });
    let rules = rules();
    let out = run(&w, &rules, &metal_of);
    let over = side_c(&rules, 1, Context::Over { below: 0 }, 0.14);
    let under = side_c(&rules, 1, Context::Under { above: 2 }, 0.14);
    let want = (10.14 - 0.14) * 2.0 * over + 0.14 * 2.0 * under;
    assert!(
        close(total(rc_of(&out, a)), want),
        "{} {want}",
        total(rc_of(&out, a))
    );
}

fn terms_of(w: &World, rules: &Rules, net: sc_core::id::NetId) -> sc_extract::Terms {
    let (_, terms) = sc_extract::extract_terms(
        &w.db.snapshot(),
        rules,
        &metal_of,
        &sc_kernel::Job::new(None),
    )
    .unwrap();
    terms.iter().find(|(n, _)| *n == net).unwrap().1
}

#[test]
fn terms_split_the_capacitance_by_table_group_and_column() {
    use sc_extract::Group;
    let mut w = World::new();
    // Paths without extensions: 10 um of m1 with a neighbour 0.34 um away on one side, and an
    // m2 wire across it at x = 4 um.
    let [a, _, _] = w.route(["a", "b", "c"], |t, [a, b, c]| {
        t.add_seg(sc_db::Seg {
            ext_a: Some(0),
            ext_b: Some(0),
            ..wire(a, M1, pt(0, 0), pt(10_000, 0), 140)
        })
        .unwrap();
        t.add_seg(wire(b, M2, pt(4_000, -2_000), pt(4_000, 2_000), 140))
            .unwrap();
        t.add_seg(wire(c, M1, pt(-100, 480), pt(10_100, 480), 140))
            .unwrap();
    });
    let rules = rules();
    let t = terms_of(&w, &rules, a);
    let far = far_um(&rules);
    // The rows of the two sides: no neighbour (the last row) and 0.34 um.
    let rows = |ctx| {
        let f = rules.lookup(1, ctx, 0.14, far).unwrap();
        let n = rules.lookup(1, ctx, 0.14, 0.34).unwrap();
        (f.fringe + n.fringe, f.coupling + n.coupling)
    };
    let over = rows(Context::Over { below: 0 });
    let under = rows(Context::Under { above: 2 });
    let (i_over, i_under) = (Group::Over0 as usize, Group::Under as usize);
    assert!(over.1 > 0.0 && under.1 > 0.0 && over.0 > 0.0 && under.0 > 0.0);
    assert!(close(t.fringe[i_over], 9.86 * over.0), "{t:?}");
    assert!(close(t.coupling[i_over], 9.86 * over.1), "{t:?}");
    assert!(close(t.fringe[i_under], 0.14 * under.0), "{t:?}");
    assert!(close(t.coupling[i_under], 0.14 * under.1), "{t:?}");
    for g in [Group::OverN, Group::OverUnder, Group::Diag] {
        assert_eq!(t.fringe[g as usize], 0.0);
        assert_eq!(t.coupling[g as usize], 0.0);
    }
    assert_eq!(t.via, 0.0);
    // The terms are the capacitance of the network.
    let out = run(&w, &rules, &metal_of);
    assert!(close(t.total(), total(rc_of(&out, a))), "{}", t.total());
}
