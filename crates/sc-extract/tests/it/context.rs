use craft_rcx_rules::{Context, Row, Rules, SectionCounts, Table};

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
        // An m2 wire crosses over it: 0.14 um wide at x = 4 um (3.93 to 4.07), on the pixels of
        // m2 across its tracks, 0.34 um from the origin: 3.74 to 4.079 um.
        t.add_seg(wire(b, M2, pt(4_000, -2_000), pt(4_000, 2_000), 140))
            .unwrap();
    });
    let rules = rules();
    let out = run(&w, &rules, &metal_of);
    let over = side_c(&rules, 1, Context::Over { below: 0 }, 0.14);
    let under = side_c(&rules, 1, Context::Under { above: 2 }, 0.14);
    assert_ne!(over, under);
    let want = (10.14 - 0.339) * 2.0 * over + 0.339 * 2.0 * under;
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
        // m1 below and m3 above at x = 3 um (pixels of 0.14 um along their tracks, across
        // the wire: 2.8 to 3.08 um); m3 alone at x = 7 um (6.86 to 7.14 um).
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
    let want = (10.14 - 0.558) * 2.0 * side(Context::Over { below: 0 })
        + 0.279 * 2.0 * side(Context::OverUnder { below: 1, above: 3 })
        + 0.279 * 2.0 * side(Context::Under { above: 3 });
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
fn the_extension_of_a_crossing_wire_reaches_the_row_of_the_lower_edge_only() {
    let mut w = World::new();
    // The wire is at y = 1 um (box 0.93 to 1.07 um). The context is read on the pixel row of
    // its lower edge only (`measureDiagFullOU` sets the across extent of the source to zero,
    // `extmeasure.cpp:1624`): the row 0.84 to 0.98 um. The m2 wire starts at y = 1.04 um; its
    // extension of half the width (0.07 um) brings it to 0.97 um, into that row. The same
    // wire without the extension starts in the next row (0.98 to 1.12 um), which the wire
    // spans too, but which is not read.
    let [a, c, _] = w.route(["a", "c", "b"], |t, [a, c, b]| {
        t.add_seg(wire(a, M1, pt(0, 1_000), pt(10_000, 1_000), 140))
            .unwrap();
        t.add_seg(wire(b, M2, pt(4_000, 1_040), pt(4_000, 3_000), 140))
            .unwrap();
        // The same at y = 101 um (rows of 100.8 to 100.94 and 100.94 to 101.08 um) without the
        // extension.
        t.add_seg(wire(c, M1, pt(0, 101_000), pt(10_000, 101_000), 140))
            .unwrap();
        t.add_seg(craft_db::Seg {
            ext_a: Some(0),
            ext_b: Some(0),
            ..wire(b, M2, pt(4_000, 101_040), pt(4_000, 103_000), 140)
        })
        .unwrap();
    });
    let rules = rules();
    let out = run(&w, &rules, &metal_of);
    let over = side_c(&rules, 1, Context::Over { below: 0 }, 0.14);
    let under = side_c(&rules, 1, Context::Under { above: 2 }, 0.14);
    let want = (10.14 - 0.339) * 2.0 * over + 0.339 * 2.0 * under;
    assert!(
        close(total(rc_of(&out, a)), want),
        "{} {want}",
        total(rc_of(&out, a))
    );
    assert!(
        close(total(rc_of(&out, c)), 10.14 * 2.0 * over),
        "{}",
        total(rc_of(&out, c))
    );
}

#[test]
fn a_crossing_wire_paints_whole_pixels_including_its_end_pixel() {
    let mut w = World::new();
    // The wire is at y = 1 um (box 0.93 to 1.07 um), rows of 0.14 um from 0.84 to 1.12 um. The
    // m2 wire ends at y = 0.9 um, short of the wire, but in the row of its lower edge
    // (0.84 to 0.98 um), so it counts. Another ends at y = 0.8 um, in the row before: not.
    let [a, b, _, _] = w.route(["a", "b", "c", "d"], |t, [a, b, c, d]| {
        let no_ext = |net, x, y0, y1| craft_db::Seg {
            ext_a: Some(0),
            ext_b: Some(0),
            ..wire(net, M2, pt(x, y0), pt(x, y1), 140)
        };
        t.add_seg(wire(a, M1, pt(0, 1_000), pt(10_000, 1_000), 140))
            .unwrap();
        t.add_seg(no_ext(c, 4_000, -2_000, 900)).unwrap();
        t.add_seg(wire(b, M1, pt(0, 51_000), pt(10_000, 51_000), 140))
            .unwrap();
        t.add_seg(no_ext(d, 4_000, 49_000, 50_800)).unwrap();
    });
    let rules = rules();
    let out = run(&w, &rules, &metal_of);
    let over = side_c(&rules, 1, Context::Over { below: 0 }, 0.14);
    let under = side_c(&rules, 1, Context::Under { above: 2 }, 0.14);
    let covered = (10.14 - 0.339) * 2.0 * over + 0.339 * 2.0 * under;
    assert!(
        close(total(rc_of(&out, a)), covered),
        "{}",
        total(rc_of(&out, a))
    );
    // 50.8 um is in the row 50.68 to 50.82 um; the wire's rows are 50.96 to 51.24 um.
    assert!(
        close(total(rc_of(&out, b)), 10.14 * 2.0 * over),
        "{}",
        total(rc_of(&out, b))
    );
}

#[test]
fn only_wires_across_count_as_metal_above_and_below_but_every_supply_shape_does() {
    let mut w = World::new();
    let [a, s, _, _] = w.route(["a", "s", "p", "g"], |t, [a, s, p, g]| {
        t.add_seg(wire(a, M1, pt(0, 0), pt(10_000, 0), 140))
            .unwrap();
        // A signal wire of m3 along the m1 wire, over its whole length: not painted.
        t.add_seg(wire(p, M3, pt(0, 0), pt(10_000, 0), 140))
            .unwrap();
        // Another m1 wire, with a supply wire of m3 along it: painted. Special wiring has no
        // extensions.
        t.add_seg(wire(s, M1, pt(0, 100_000), pt(10_000, 100_000), 140))
            .unwrap();
        t.add_seg(craft_db::Seg {
            kind: craft_db::RouteKind::Special,
            ..wire(g, M3, pt(0, 100_000), pt(10_000, 100_000), 140)
        })
        .unwrap();
    });
    let rules = rules();
    let out = run(&w, &rules, &metal_of);
    let over = side_c(&rules, 1, Context::Over { below: 0 }, 0.14);
    let under = side_c(&rules, 1, Context::Under { above: 3 }, 0.14);
    // The parallel m3 wire is not metal above, but it is a diagonal neighbour: leave that
    // term out.
    let diag = terms_of(&w, &rules, a).fringe[sc_extract::Group::Diag as usize];
    assert!(diag > 0.0);
    assert!(
        close(total(rc_of(&out, a)) - diag, 10.14 * 2.0 * over),
        "{}",
        total(rc_of(&out, a))
    );
    // The supply wire is 0 to 10 um, on pixels of 0.14 um along its tracks: 0 to 10.08 um,
    // of which the wire (-0.07 to 10.07 um) has 0 to 10.07 um.
    let want = 0.07 * 2.0 * over + 10.07 * 2.0 * under;
    assert!(
        close(total(rc_of(&out, s)), want),
        "{} {want}",
        total(rc_of(&out, s))
    );
}

fn terms_of(w: &World, rules: &Rules, net: craft_core::id::NetId) -> sc_extract::Terms {
    let (_, terms) = sc_extract::extract_terms(
        &w.db.snapshot(),
        rules,
        &metal_of,
        &craft_kernel::Job::new(None),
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
        t.add_seg(craft_db::Seg {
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
    assert!(close(t.fringe[i_over], 9.661 * over.0), "{t:?}");
    assert!(close(t.coupling[i_over], 9.661 * over.1), "{t:?}");
    assert!(close(t.fringe[i_under], 0.339 * under.0), "{t:?}");
    assert!(close(t.coupling[i_under], 0.339 * under.1), "{t:?}");
    for g in [Group::OverN, Group::OverUnder, Group::Diag] {
        assert_eq!(t.fringe[g as usize], 0.0);
        assert_eq!(t.coupling[g as usize], 0.0);
    }
    // The terms are the capacitance of the network.
    let out = run(&w, &rules, &metal_of);
    assert!(close(t.total(), total(rc_of(&out, a))), "{}", t.total());
}

/// A path of `net` on `layer` from `a` to `b` without extensions.
fn bare(
    net: craft_core::id::NetId,
    layer: craft_core::id::LayerId,
    a: craft_core::geom::Point,
    b: craft_core::geom::Point,
) -> craft_db::Seg {
    craft_db::Seg {
        ext_a: Some(0),
        ext_b: Some(0),
        ..wire(net, layer, a, b, 140)
    }
}

/// The fringe of `Metal 1 DIAGUNDER 3` at the gap `gap_um` for a wire of 0.14 um.
fn diag_fringe(rules: &Rules, gap_um: f64) -> f64 {
    let r = rules
        .lookup(1, Context::DiagUnder { above: 3 }, 0.14, gap_um)
        .unwrap();
    assert!(r.fringe > 0.0);
    r.fringe
}

/// The centre line of track `k` of the fixture layers: the pitch is 0.34 um and the first track
/// is at the offset 0, so a wire of 0.14 um has its lower edge on the track base.
fn track(k: i32) -> i32 {
    340 * k
}

/// A wire of special wiring (the supply grid) without extensions.
fn supply(
    net: craft_core::id::NetId,
    layer: craft_core::id::LayerId,
    a: craft_core::geom::Point,
    b: craft_core::geom::Point,
) -> craft_db::Seg {
    craft_db::Seg {
        kind: craft_db::RouteKind::Special,
        ..bare(net, layer, a, b)
    }
}

#[test]
fn a_wire_with_no_neighbour_is_measured_in_both_passes() {
    use sc_extract::Group;
    let mut w = World::new();
    // The m1 wire (track 3) and the m3 wire (track 6) are 0.88 um apart edge to edge and 3
    // tracks of m3 apart. The m1 wire has no neighbour on either side, so its one block is
    // measured in the pass to the high side and again in the reversed pass
    // (`Grid::couplingCaps`, `extCC.cpp:739-768`).
    let [a, b] = w.route(["a", "b"], |t, [a, b]| {
        t.add_seg(bare(a, M1, pt(0, track(3)), pt(5_000, track(3))))
            .unwrap();
        t.add_seg(bare(b, M3, pt(0, track(6)), pt(5_000, track(6))))
            .unwrap();
    });
    let rules = rules();
    let once = 5.0 * diag_fringe(&rules, 0.88);
    assert!(once < 0.1, "{once}");
    let (ta, tb) = (terms_of(&w, &rules, a), terms_of(&w, &rules, b));
    let i = Group::Diag as usize;
    // Under the coupling threshold it is ground capacitance of the upper wire only.
    assert!(close(tb.fringe[i], 2.0 * once), "{tb:?} {once}");
    assert_eq!(ta.fringe[i], 0.0, "{ta:?}");
    assert_eq!(tb.coupling[i], 0.0);
}

#[test]
fn a_diagonal_capacitance_of_a_coupling_size_goes_to_both_wires() {
    use sc_extract::Group;
    let mut w = World::new();
    let [a, b] = w.route(["a", "b"], |t, [a, b]| {
        t.add_seg(bare(a, M1, pt(0, track(3)), pt(30_000, track(3))))
            .unwrap();
        t.add_seg(bare(b, M3, pt(0, track(6)), pt(30_000, track(6))))
            .unwrap();
    });
    let rules = rules();
    let once = 30.0 * diag_fringe(&rules, 0.88);
    assert!(once >= 0.1, "{once}");
    let i = Group::Diag as usize;
    for n in [a, b] {
        let t = terms_of(&w, &rules, n);
        assert!(close(t.fringe[i], 2.0 * once), "{t:?} {once}");
    }
}

#[test]
fn the_threshold_of_a_coupling_is_per_block_not_per_wire() {
    use sc_extract::Group;
    let mut w = World::new();
    // 30 um of diagonal overlap is a coupling capacitance in one block. The wires above the m1
    // wire (each of 1 um, 0.2 um apart edge to edge on the track above) cut its pass to the high
    // side into blocks of 1 um, none of which reaches 0.1 fF (`makeCcap` per `calcDiagRC`).
    let [a, b, _] = w.route(["a", "b", "n"], |t, [a, b, n]| {
        t.add_seg(bare(a, M1, pt(0, track(3)), pt(30_000, track(3))))
            .unwrap();
        t.add_seg(bare(b, M3, pt(0, track(6)), pt(30_000, track(6))))
            .unwrap();
        for k in 0..15 {
            t.add_seg(bare(
                n,
                M1,
                pt(k * 2_000, track(4)),
                pt(k * 2_000 + 1_000, track(4)),
            ))
            .unwrap();
        }
    });
    let rules = rules();
    let i = Group::Diag as usize;
    let ta = terms_of(&w, &rules, a);
    // `a` is measured over 15 pair blocks of 1 um and 15 empty blocks of 1 um in the pass to the
    // high side, none of 0.1 fF, and over its whole length in the reversed pass (nothing is
    // below it): only that block is a coupling, so `a` has 30 um of the capacitance.
    let fr = diag_fringe(&rules, 0.88);
    assert!(fr < 0.1 && 30.0 * fr >= 0.1);
    assert!(close(ta.fringe[i], 30.0 * fr), "{ta:?} {}", 30.0 * fr);
    let tb = terms_of(&w, &rules, b);
    assert!(tb.fringe[i] > 2.0 * 30.0 * fr, "{tb:?}");
}

#[test]
fn metal_directly_above_takes_its_part_of_the_wire_out_of_the_diagonal_term() {
    use sc_extract::Group;
    let mut w = World::new();
    // An m2 wire crosses over the m1 wire at x = 4 um: its pixels cover 3.74 to 4.079 um, which
    // the m3 wire beside it does not see as diagonal.
    let [_, b, _] = w.route(["a", "b", "c"], |t, [a, b, c]| {
        t.add_seg(bare(a, M1, pt(0, track(3)), pt(5_000, track(3))))
            .unwrap();
        t.add_seg(bare(b, M3, pt(0, track(6)), pt(5_000, track(6))))
            .unwrap();
        t.add_seg(bare(c, M2, pt(4_000, -2_000), pt(4_000, 4_000)))
            .unwrap();
    });
    let rules = rules();
    let t = terms_of(&w, &rules, b);
    let want = 2.0 * (5.0 - 0.339) * diag_fringe(&rules, 0.88);
    assert!(close(t.fringe[Group::Diag as usize], want), "{t:?} {want}");
}

#[test]
fn the_nearest_track_takes_the_position_first() {
    use sc_extract::Group;
    let mut w = World::new();
    // A second m3 wire on a nearer track (the next one up, gap 0.2 um) over the first 2 um of the
    // m1 wire takes that part; the far wire keeps the rest. Both passes measure it.
    let [_, far, near] = w.route(["a", "far", "near"], |t, [a, far, near]| {
        t.add_seg(bare(a, M1, pt(0, track(3)), pt(5_000, track(3))))
            .unwrap();
        t.add_seg(bare(far, M3, pt(0, track(6)), pt(5_000, track(6))))
            .unwrap();
        t.add_seg(bare(near, M3, pt(0, track(4)), pt(2_000, track(4))))
            .unwrap();
    });
    let rules = rules();
    let i = Group::Diag as usize;
    let tf = terms_of(&w, &rules, far);
    assert!(
        close(tf.fringe[i], 2.0 * 3.0 * diag_fringe(&rules, 0.88)),
        "{tf:?}"
    );
    let tn = terms_of(&w, &rules, near);
    assert!(
        close(tn.fringe[i], 2.0 * 2.0 * diag_fringe(&rules, 0.2)),
        "{tn:?}"
    );
}

#[test]
fn a_part_with_a_neighbour_below_is_measured_once() {
    use sc_extract::Group;
    let mut w = World::new();
    // `a` (track 3) has `n` (track 2) below it and nothing above: its block of the pass to the
    // high side is measured, the reversed pass has no part without a wire below. `n` has `a`
    // above (a pair block) and nothing below, so it is measured in both passes. The m3 wire is
    // 2 tracks of m3 from `a` (gap 0.54 um) and 3 from `n` (0.88 um).
    let [_, _, b] = w.route(["a", "n", "b"], |t, [a, n, b]| {
        t.add_seg(bare(a, M1, pt(0, track(3)), pt(5_000, track(3))))
            .unwrap();
        t.add_seg(bare(n, M1, pt(0, track(2)), pt(5_000, track(2))))
            .unwrap();
        t.add_seg(bare(b, M3, pt(0, track(5)), pt(5_000, track(5))))
            .unwrap();
    });
    let rules = rules();
    let (fa, fn_) = (diag_fringe(&rules, 0.54), diag_fringe(&rules, 0.88));
    let want = 5.0 * fa + 2.0 * 5.0 * fn_;
    let t = terms_of(&w, &rules, b);
    assert!(close(t.fringe[Group::Diag as usize], want), "{t:?} {want}");
}

#[test]
fn a_supply_wire_is_a_source_over_its_pair_blocks() {
    use sc_extract::Group;
    let mut w = World::new();
    // The supply wire (track 3) has the signal wire `n` (track 4) above it over its whole
    // length: a pair block with a signal target (`computeAndStoreRC`), so the m3 wire gets the
    // diagonal of the supply wire (gap 0.88 um) as well as that of `n` (0.54 um). `n` has the
    // supply wire below, so it is measured once; the supply wire has no block of its own
    // without a signal wire.
    let [_, _, b] = w.route(["g", "n", "b"], |t, [g, n, b]| {
        t.add_seg(supply(g, M1, pt(0, track(3)), pt(5_000, track(3))))
            .unwrap();
        t.add_seg(bare(n, M1, pt(0, track(4)), pt(5_000, track(4))))
            .unwrap();
        t.add_seg(bare(b, M3, pt(0, track(6)), pt(5_000, track(6))))
            .unwrap();
    });
    let rules = rules();
    let want = 5.0 * (diag_fringe(&rules, 0.88) + diag_fringe(&rules, 0.54));
    let t = terms_of(&w, &rules, b);
    assert!(close(t.fringe[Group::Diag as usize], want), "{t:?} {want}");
}

#[test]
fn a_supply_wire_above_takes_the_positions_and_drops_the_capacitance() {
    use sc_extract::Group;
    let mut w = World::new();
    // The supply wire of m3 on the next track up over the first 2 um of the m1 wire is nearer
    // than the signal wire of m3 and takes that part (a shape with no segment: the capacitance
    // is dropped). The signal wire keeps the rest, in both passes.
    let [_, far, _] = w.route(["a", "far", "g"], |t, [a, far, g]| {
        t.add_seg(bare(a, M1, pt(0, track(3)), pt(5_000, track(3))))
            .unwrap();
        t.add_seg(bare(far, M3, pt(0, track(6)), pt(5_000, track(6))))
            .unwrap();
        t.add_seg(supply(g, M3, pt(0, track(4)), pt(2_000, track(4))))
            .unwrap();
    });
    let rules = rules();
    let want = 2.0 * 3.0 * diag_fringe(&rules, 0.88);
    let t = terms_of(&w, &rules, far);
    assert!(close(t.fringe[Group::Diag as usize], want), "{t:?} {want}");
}

#[test]
fn blocks_that_come_out_of_order_lose_the_positions_the_cursor_passed() {
    use sc_extract::Group;
    let mut w = World::new();
    // The m1 wire `a` (track 3, 0 to 5 um) has `n1` above it on track 4 over 3 to 4 um and `n2`
    // on track 5 over all of it. In the pass to the high side its blocks come in the order
    // 3 to 4 um (`n1`), 0 to 3 um and 4 to 5 um (`n2`), the nearest track first. Two m3
    // wires share a track: `t1` over 0 to 2 um and `t2` over 2.5 to 5 um. The block 3 to 4
    // moves the cursor to `t2`, so `t1` is passed when the block 0 to 3 comes: `a` gives
    // `t1` nothing in that pass, only in the reversed pass (which has one block over the
    // whole wire). `t2` gets 2.5 um in each pass.
    let [_, _, _, t1, t2] = w.route(["a", "n1", "n2", "t1", "t2"], |t, [a, n1, n2, t1, t2]| {
        t.add_seg(bare(a, M1, pt(0, track(3)), pt(5_000, track(3))))
            .unwrap();
        t.add_seg(bare(n1, M1, pt(3_000, track(4)), pt(4_000, track(4))))
            .unwrap();
        t.add_seg(bare(n2, M1, pt(0, track(5)), pt(5_000, track(5))))
            .unwrap();
        t.add_seg(bare(t1, M3, pt(0, track(6)), pt(2_000, track(6))))
            .unwrap();
        t.add_seg(bare(t2, M3, pt(2_500, track(6)), pt(5_000, track(6))))
            .unwrap();
    });
    let rules = rules();
    let f = |gap| diag_fringe(&rules, gap);
    let i = Group::Diag as usize;
    // `n2` (track 5) has nothing above it: its empty block is measured in the high pass; below
    // it `n1` and `a` cover it all, so the reversed pass has no part. `n1` has `n2` above over
    // its 3 to 4 um (a pair block) and `a` below, so once. Gaps to the m3 wires: `a` 0.88 um,
    // `n1` 0.54 um, `n2` 0.2 um.
    let want_t1 = 2.0 * (f(0.88) + f(0.2));
    let want_t2 = 5.0 * f(0.88) + 1.0 * f(0.54) + 2.5 * f(0.2);
    let (r1, r2) = (terms_of(&w, &rules, t1), terms_of(&w, &rules, t2));
    assert!(close(r1.fringe[i], want_t1), "{r1:?} {want_t1}");
    assert!(close(r2.fringe[i], want_t2), "{r2:?} {want_t2}");
}

#[test]
fn the_row_of_a_pair_comes_from_the_neighbour_below_it_as_source() {
    let mut w = World::new();
    // `n` is the neighbour of `a` on its low side, 0.34 um away edge to edge. An m2 wire ends
    // over `n` at x = 5 um and does not reach `a`: `n` is under metal, `a` is not. `OpenRCX`
    // measures the pair with `n` as the source, so the low side of `a` has the row of `n`.
    let [a, _, _] = w.route(["a", "n", "c"], |t, [a, n, c]| {
        t.add_seg(bare(a, M1, pt(4_000, 480), pt(6_000, 480)))
            .unwrap();
        t.add_seg(bare(n, M1, pt(0, 0), pt(10_000, 0))).unwrap();
        t.add_seg(bare(c, M2, pt(5_000, -2_000), pt(5_000, 130)))
            .unwrap();
    });
    let rules = rules();
    let out = run(&w, &rules, &metal_of);
    let far = far_um(&rules);
    let row = |ctx, d| {
        let r = rules.lookup(1, ctx, 0.14, d).unwrap();
        r.fringe + r.coupling
    };
    let over = Context::Over { below: 0 };
    let under = Context::Under { above: 2 };
    // The m2 pixels over `n`: 4.76 to 5.099 um, 0.339 um, all inside the wire.
    let want =
        2.0 * (row(over, 0.34) + row(over, far)) + 0.339 * (row(under, 0.34) - row(over, 0.34));
    assert_ne!(row(under, 0.34), row(over, 0.34));
    assert!(
        close(total(rc_of(&out, a)), want),
        "{} {want}",
        total(rc_of(&out, a))
    );
}

#[test]
fn a_neighbour_beyond_ten_tracks_is_not_the_source_of_a_pair() {
    let mut w = World::new();
    // `n` is 9.86 um below `a`, 29 tracks of m1 (0.34 um) and within the largest spacing of
    // the tables, but outside the window of `cc_model` 10 tracks (`ccThreshold`,
    // `extCC.cpp:695-696`). `OpenRCX` measures `a` as a wire with no neighbour, with its own
    // neighbourhood, though an m2 wire ends over `n`.
    let [a, _, _] = w.route(["a", "n", "c"], |t, [a, n, c]| {
        t.add_seg(bare(a, M1, pt(0, 10_000), pt(10_000, 10_000)))
            .unwrap();
        t.add_seg(bare(n, M1, pt(0, 0), pt(10_000, 0))).unwrap();
        t.add_seg(bare(c, M2, pt(4_000, -2_000), pt(4_000, 100)))
            .unwrap();
    });
    let rules = rules();
    let out = run(&w, &rules, &metal_of);
    let over = side_c(&rules, 1, Context::Over { below: 0 }, 0.14);
    let want = 10.0 * 2.0 * over;
    assert!(
        close(total(rc_of(&out, a)), want),
        "{} {want}",
        total(rc_of(&out, a))
    );
}

#[test]
fn a_supply_wire_below_is_the_source_of_its_pair_with_its_width_and_context() {
    let mut w = World::new();
    // The rail (special wiring, 0.48 um wide, no extensions) is 0.49 um below `a`. An m2 wire
    // ends over the rail at x = 4 um (pixels 3.74 to 4.079 um) and not over `a`. `OpenRCX`
    // measures the pair with the rail as the source (`noPowerSource` is 0, `extCC.cpp:369`;
    // `botwire`, `extCC.cpp:178-216`), so the low side of `a` has the width of the rail and
    // its context.
    let [a, _, _] = w.route(["a", "g", "c"], |t, [a, g, c]| {
        t.add_seg(bare(a, M1, pt(0, 800), pt(10_000, 800))).unwrap();
        t.add_seg(craft_db::Seg {
            kind: craft_db::RouteKind::Special,
            ..wire(g, M1, pt(0, 0), pt(10_000, 0), 480)
        })
        .unwrap();
        t.add_seg(bare(c, M2, pt(4_000, -2_000), pt(4_000, 200)))
            .unwrap();
    });
    let rules = rules();
    let out = run(&w, &rules, &metal_of);
    let far = far_um(&rules);
    let row = |ctx, w, d| {
        let r = rules.lookup(1, ctx, w, d).unwrap();
        r.fringe + r.coupling
    };
    let over = Context::Over { below: 0 };
    let under = Context::Under { above: 2 };
    let own = row(over, 0.14, far);
    let want =
        (10.0 - 0.339) * (row(over, 0.48, 0.49) + own) + 0.339 * (row(under, 0.48, 0.49) + own);
    assert_ne!(row(under, 0.48, 0.49), row(over, 0.48, 0.49));
    assert!(
        close(total(rc_of(&out, a)), want),
        "{} {want}",
        total(rc_of(&out, a))
    );
}

#[test]
fn a_wide_wire_is_measured_from_the_track_of_its_upper_edge() {
    use sc_extract::Group;
    let mut w = World::new();
    // A wire of 0.48 um (lower edge on track 3, upper edge on track 4) is a source of the pass
    // to the high side in track 4 (`extCC.cpp:377-379`), through its copy there (`placeWire`),
    // so the m3 wires up to track 7 are within 3 tracks. The reversed pass counts from track 3:
    // track 7 is 4 away and not seen. The m3 wire at track 7 gets the diagonal once, at the gap
    // from the upper edge of the wire, 0.88 um.
    let [_, b] = w.route(["a", "b"], |t, [a, b]| {
        t.add_seg(craft_db::Seg {
            ext_a: Some(0),
            ext_b: Some(0),
            ..wire(a, M1, pt(0, 1_190), pt(5_000, 1_190), 480)
        })
        .unwrap();
        t.add_seg(bare(b, M3, pt(0, track(7)), pt(5_000, track(7))))
            .unwrap();
    });
    let rules = rules();
    let fr = rules
        .lookup(1, Context::DiagUnder { above: 3 }, 0.48, 0.88)
        .unwrap()
        .fringe;
    let t = terms_of(&w, &rules, b);
    assert!(
        close(t.fringe[Group::Diag as usize], 5.0 * fr),
        "{t:?} {}",
        5.0 * fr
    );
}

#[test]
fn a_wide_target_is_in_its_lowest_track_only() {
    use sc_extract::Group;
    let mut w = World::new();
    // A wire of 0.48 um (610 to 1090, lower edge on track 2, upper edge on track 3) is a source
    // of the pass to the high side counted from track 3. A supply wire of m3 of 0.3 um (700 to
    // 1000, tracks 2 and 3, its pixels not on the row of the lower edge of the source) is in
    // the context of the lowest track that it covers, track 2, which is offset -1: the signal
    // wire on track 4 (offset +1) is walked before it and takes the positions
    // (`Track::getTrackWires` and `Grid::buildDgContext`, `extCC.cpp:522-537`, `615-639`).
    // Counted in both of its tracks, as a copy is a target in each, the supply wire would be
    // at offset 0, walked first, and take them. In the reversed pass (counted from track 2) the
    // supply wire is at offset 0 in both counts and the signal wire gets nothing.
    let [_, s] = w.route(["a", "s"], |t, [a, s]| {
        t.add_seg(craft_db::Seg {
            ext_a: Some(0),
            ext_b: Some(0),
            ..wire(a, M1, pt(0, 850), pt(5_000, 850), 480)
        })
        .unwrap();
        t.add_seg(bare(s, M3, pt(0, track(4)), pt(5_000, track(4))))
            .unwrap();
    });
    let _ = w.route(["g"], |t, [g]| {
        t.add_seg(craft_db::Seg {
            kind: craft_db::RouteKind::Special,
            ext_a: Some(0),
            ext_b: Some(0),
            ..wire(g, M3, pt(0, 850), pt(5_000, 850), 300)
        })
        .unwrap();
    });
    let rules = rules();
    let fr = rules
        .lookup(1, Context::DiagUnder { above: 3 }, 0.48, 0.2)
        .unwrap()
        .fringe;
    let t = terms_of(&w, &rules, s);
    assert!(
        close(t.fringe[Group::Diag as usize], 5.0 * fr),
        "{t:?} {}",
        5.0 * fr
    );
}

/// The terms of the net `a` of a world with a wire pair of one net, with the rows of the
/// fixture rules looked up by `row(ctx, spacing)` for a wire of 0.14 um on metal 1.
fn same_net_rows(rules: &Rules) -> impl Fn(Context, f64) -> craft_rcx_rules::Row + '_ {
    let far = far_um(rules);
    move |ctx, d| {
        let d = if d < 0.0 { far } else { d };
        rules.lookup(1, ctx, 0.14, d).unwrap()
    }
}

#[test]
fn a_same_net_neighbour_over_the_substrate_gives_fringe_to_its_lower_wire_only() {
    use sc_extract::Group;
    let mut w = World::new();
    // `a1` (y = 0) and `a2` (y = 0.48 um) are of one net, 0.34 um apart; `b` is 0.34 um above
    // `a2`. A same-net wire is a neighbour that takes the position (`TTTnoInNetCC = 0`,
    // `extCC.cpp:107`), measured with the lower wire as source. Over the substrate
    // (`OverSubRC_dist`, `extmeasure.cpp:2382-2386`) the source gets the fringe of the row and
    // nothing else, the target nothing. `a1`: no neighbour below (the row of no neighbour),
    // `a2` above it (fringe). `a2`: `a1` below (nothing), `b` above (fringe and coupling).
    let [a, _] = w.route(["a", "b"], |t, [a, b]| {
        t.add_seg(bare(a, M1, pt(0, 0), pt(10_000, 0))).unwrap();
        t.add_seg(bare(a, M1, pt(0, 480), pt(10_000, 480))).unwrap();
        t.add_seg(bare(b, M1, pt(0, 960), pt(10_000, 960))).unwrap();
    });
    let rules = rules();
    let row = same_net_rows(&rules);
    let over = Context::Over { below: 0 };
    let (f, n) = (row(over, -1.0), row(over, 0.34));
    let t = terms_of(&w, &rules, a);
    let i = Group::Over0 as usize;
    assert!(
        close(t.fringe[i], 10.0 * (f.fringe + 2.0 * n.fringe)),
        "{t:?}"
    );
    assert!(
        close(t.coupling[i], 10.0 * (f.coupling + n.coupling)),
        "{t:?}"
    );
}

#[test]
fn a_same_net_neighbour_in_a_context_gives_half_the_fringe_to_each_wire() {
    use sc_extract::Group;
    let mut w = World::new();
    // As above, with an m2 wire of another net across all three wires at x = 4 um: over its
    // 0.339 um the wires are under metal. `addRC` gives a same-net pair half the fringe of the
    // row to each wire and no coupling (`extRCmodel.cpp:2527-2549`, `_sameNetFlag`,
    // `extmeasure.cpp:2532`), so the pair has one fringe in all. `a1` has the half of `a2`
    // above, `a2` the half of `a1` below.
    let [a, _, _] = w.route(["a", "b", "c"], |t, [a, b, c]| {
        t.add_seg(bare(a, M1, pt(0, 0), pt(10_000, 0))).unwrap();
        t.add_seg(bare(a, M1, pt(0, 480), pt(10_000, 480))).unwrap();
        t.add_seg(bare(b, M1, pt(0, 960), pt(10_000, 960))).unwrap();
        t.add_seg(wire(c, M2, pt(4_000, -2_000), pt(4_000, 2_000), 140))
            .unwrap();
    });
    let rules = rules();
    let row = same_net_rows(&rules);
    let over = Context::Over { below: 0 };
    let under = Context::Under { above: 2 };
    let (f, n) = (row(over, -1.0), row(over, 0.34));
    let (fu, nu) = (row(under, -1.0), row(under, 0.34));
    let t = terms_of(&w, &rules, a);
    let (io, iu) = (Group::Over0 as usize, Group::Under as usize);
    assert!(
        close(t.fringe[io], 9.661 * (f.fringe + 2.0 * n.fringe)),
        "{t:?}"
    );
    assert!(
        close(t.coupling[io], 9.661 * (f.coupling + n.coupling)),
        "{t:?}"
    );
    assert!(
        close(t.fringe[iu], 0.339 * (fu.fringe + 2.0 * nu.fringe)),
        "{t:?}"
    );
    assert!(
        close(t.coupling[iu], 0.339 * (fu.coupling + nu.coupling)),
        "{t:?}"
    );
}

#[test]
fn a_same_net_wire_across_the_wire_is_not_a_neighbour() {
    // A vertical stub of the net on m1 at 0.23 um above the horizontal wire and not touching it
    // is in the other direction, so not in the tracks of the wire: it pairs with nothing. The
    // net has the capacitance of the wire alone plus that of the stub alone.
    let total_of = |stub: bool, long: bool| {
        let mut w = World::new();
        let [a] = w.route(["a"], |t, [a]| {
            if long {
                t.add_seg(bare(a, M1, pt(0, 0), pt(10_000, 0))).unwrap();
            }
            if stub {
                t.add_seg(bare(a, M1, pt(5_000, 300), pt(5_000, 2_000)))
                    .unwrap();
            }
        });
        total(rc_of(&run(&w, &rules(), &metal_of), a))
    };
    let (both, wire_only, stub_only) = (
        total_of(true, true),
        total_of(false, true),
        total_of(true, false),
    );
    assert!(wire_only > 0.0 && stub_only > 0.0);
    assert!(
        close(both, wire_only + stub_only),
        "{both} {wire_only} {stub_only}"
    );
}

#[test]
fn wires_in_many_strips_of_tracks_and_across_a_strip_boundary_are_all_measured() {
    use sc_extract::Group;
    let mut w = World::new();
    // The diagonal pass gathers the wires in strips of 64 tracks. The wire of the test above
    // is moved up by 60 tracks: its lower edge is in track 63 (the strip of tracks 0 to 63) and
    // its upper edge in track 64 (the next strip), so its entry of the high pass is made in
    // another strip than the wire. A plain wire with an m3 wire above it is placed on the first
    // track of each of five strips (tracks 128, 192, ...): its lower edge is on the line between
    // two strips, which the queries of both strips find.
    let [_, b] = w.route(["a", "b"], |t, [a, b]| {
        t.add_seg(craft_db::Seg {
            ext_a: Some(0),
            ext_b: Some(0),
            ..wire(
                a,
                M1,
                pt(0, 1_190 + 60 * 340),
                pt(5_000, 1_190 + 60 * 340),
                480,
            )
        })
        .unwrap();
        t.add_seg(bare(b, M3, pt(0, track(67)), pt(5_000, track(67))))
            .unwrap();
    });
    let mut plain = Vec::new();
    for k in 2..=6 {
        let [_, u] = w.route(
            [format!("s{k}").as_str(), format!("u{k}").as_str()],
            |t, [s, u]| {
                let (ys, yu) = (track(64 * k), track(64 * k + 3));
                t.add_seg(bare(s, M1, pt(0, ys), pt(5_000, ys))).unwrap();
                t.add_seg(bare(u, M3, pt(0, yu), pt(5_000, yu))).unwrap();
            },
        );
        plain.push(u);
    }
    let rules = rules();
    let i = Group::Diag as usize;
    let fr = rules
        .lookup(1, Context::DiagUnder { above: 3 }, 0.48, 0.88)
        .unwrap()
        .fringe;
    let t = terms_of(&w, &rules, b);
    assert!(close(t.fringe[i], 5.0 * fr), "{t:?} {}", 5.0 * fr);
    // A plain wire (0.14 um) with the m3 wire 3 tracks above (gap 0.88 um): two passes.
    let f = diag_fringe(&rules, 0.88);
    for (k, u) in plain.iter().enumerate() {
        let t = terms_of(&w, &rules, *u);
        assert!(close(t.fringe[i], 2.0 * 5.0 * f), "{k}: {t:?} {}", 10.0 * f);
    }
}

#[test]
fn a_wire_between_full_tracks_has_the_capacitance_of_the_expected_rate_at_full_fill() {
    // Three wires on adjacent tracks of m1 (0.34 um pitch, 0.14 um wide), nothing above or
    // below: the middle one has its neighbours at the track spacing on both sides, which is
    // the model of `Expect` with every other track occupied.
    let mut w = World::new();
    let [_, b, _] = w.route(["a", "b", "c"], |t, [a, b, c]| {
        for (net, y) in [(a, 0), (b, 340), (c, 680)] {
            t.add_seg(wire(net, M1, pt(0, y), pt(10_000, y), 140))
                .unwrap();
        }
    });
    let rules = rules();
    let out = run(&w, &rules, &metal_of);
    let expect = craft_rcx_rules::Expect::new(
        &rules,
        &[craft_rcx_rules::MetalGeom {
            width_um: 0.14,
            pitch_um: 0.34,
            horizontal: true,
        }],
    );
    let want = 10.14 * expect.rate(1, 1.0, &[]);
    assert!(
        close(total(rc_of(&out, b)), want),
        "{} {want}",
        total(rc_of(&out, b))
    );
    // With the neighbours gone the wire has the row of the largest spacing on both sides.
    let mut alone = World::new();
    let [only] = alone.route(["a"], |t, [a]| {
        t.add_seg(wire(a, M1, pt(0, 340), pt(10_000, 340), 140))
            .unwrap();
    });
    let out = run(&alone, &rules, &metal_of);
    let want = 10.14 * expect.rate(1, 0.0, &[]);
    assert!(
        close(total(rc_of(&out, only)), want),
        "{} {want}",
        total(rc_of(&out, only))
    );
}
