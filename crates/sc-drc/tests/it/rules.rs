//! One hand-made layout per rule kind with a violation, and its fixed version.

use craft_db::library::{
    CornerKind, CornerSpacing, CornerSpacingRow, CutClass, CutClassRef, CutEnclosure,
    CutEnclosureKind, CutSpacing, CutSpacingTable, CutTableEntry, Enclosure, EnclosureSide,
    EolEndToEnd, EolKeepOut, EolSpacing, MinEnclosedArea, MinStep, MinimumCut, ParallelEdge,
    RangeThen, RectOnly, Spacing, SpacingRule, SpacingTable,
};
use sc_drc::shape::rect;
use sc_drc::{Class, Engine, Owner, Rule, Scope, Shape};

use crate::common::{check, check_in, tech, wire};

const M1: u16 = 0;
const V1: u16 = 1;
const M2: u16 = 2;

#[test]
fn a_short_is_the_common_part() {
    let t = tech(0, |_| {});
    let bad = [
        wire(M1, 1, 0, 0, 1000, 100),
        wire(M1, 2, 500, 50, 1500, 150),
    ];
    assert_eq!(
        check(&t, &bad),
        [(Rule::Short, M1, rect(500, 50, 1000, 100))]
    );
    let fixed = [
        wire(M1, 1, 0, 0, 1000, 100),
        wire(M1, 2, 500, 200, 1500, 300),
    ];
    assert_eq!(check(&t, &fixed), []);
}

#[test]
fn shapes_that_touch_are_a_short_one_unit_wide() {
    let t = tech(0, |_| {});
    let bad = [
        wire(M1, 1, 0, 0, 1000, 100),
        wire(M1, 2, 1000, 0, 2000, 100),
    ];
    assert_eq!(
        check(&t, &bad),
        [(Rule::Short, M1, rect(999, 0, 1001, 100))]
    );
    let fixed = [
        wire(M1, 1, 0, 0, 1000, 100),
        wire(M1, 2, 1001, 0, 2000, 100),
    ];
    assert_eq!(check(&t, &fixed), []);
}

#[test]
fn two_fixed_shapes_are_checked_only_in_the_scope_all() {
    let t = tech(0, |_| {});
    let pin = |net, x0| Shape {
        layer: M1,
        owner: Owner::Net(net),
        rect: rect(x0, 0, x0 + 1000, 100),
        class: Class::Fixed,
        mask: None,
    };
    let s = [pin(1, 0), pin(2, 500)];
    assert_eq!(check_in(&t, &s, Scope::Routed), []);
    assert_eq!(check_in(&t, &s, Scope::Wiring), []);
    assert_eq!(
        check_in(&t, &s, Scope::All),
        [(Rule::Short, M1, rect(500, 0, 1000, 100))]
    );
}

#[test]
fn cuts_that_overlap_are_a_cut_short() {
    let t = tech(0, |_| {});
    let bad = [wire(V1, 1, 0, 0, 100, 100), wire(V1, 2, 50, 0, 150, 100)];
    assert_eq!(
        check(&t, &bad),
        [(Rule::CutShort, V1, rect(50, 0, 100, 100))]
    );
    let fixed = [wire(V1, 1, 0, 0, 100, 100), wire(V1, 2, 300, 0, 400, 100)];
    assert_eq!(check(&t, &fixed), []);
}

#[test]
fn a_thin_slice_breaks_the_minimum_width() {
    let t = tech(0, |_| {});
    let bad = [wire(M1, 1, 0, 0, 1000, 60)];
    assert_eq!(
        check(&t, &bad),
        [(Rule::MinWidth, M1, rect(0, 0, 1000, 60))]
    );
    let fixed = [wire(M1, 1, 0, 0, 1000, 100)];
    assert_eq!(check(&t, &fixed), []);
}

#[test]
fn a_small_overlap_of_one_net_is_non_sufficient_metal() {
    let t = tech(0, |_| {});
    let bad = [
        wire(M1, 1, 0, 0, 1000, 100),
        wire(M1, 1, 990, 90, 2000, 190),
    ];
    assert_eq!(
        check(&t, &bad),
        [(Rule::NsMetal, M1, rect(990, 90, 1000, 100))]
    );
    let fixed = [
        wire(M1, 1, 0, 0, 1000, 100),
        wire(M1, 1, 900, 50, 2000, 150),
    ];
    assert_eq!(check(&t, &fixed), []);
    // A third rectangle of the net bridges the two.
    let bridged = [
        wire(M1, 1, 0, 0, 1000, 100),
        wire(M1, 1, 990, 90, 2000, 190),
        wire(M1, 1, 800, 0, 1200, 190),
    ];
    assert_eq!(check(&t, &bridged), []);
}

fn prl(r: &mut [craft_db::library::LayerRules]) {
    r[0].spacing_tables.push(SpacingTable::ParallelRunLength {
        lengths: vec![0, 500],
        widths: vec![0, 300],
        spacing: vec![100, 100, 100, 200],
    });
}

#[test]
fn the_spacing_table_takes_the_wider_width_and_the_run_length() {
    let t = tech(0, prl);
    // A wire 400 wide and one 100 wide, 1000 side by side, 150 apart: the table asks 200.
    let bad = [wire(M1, 1, 0, 0, 1000, 400), wire(M1, 2, 0, 550, 1000, 650)];
    assert_eq!(
        check(&t, &bad),
        [(Rule::MetalSpacing, M1, rect(0, 400, 1000, 550))]
    );
    let fixed = [wire(M1, 1, 0, 0, 1000, 400), wire(M1, 2, 0, 600, 1000, 700)];
    assert_eq!(check(&t, &fixed), []);
    // Two narrow wires 150 apart need 100 only.
    let narrow = [wire(M1, 1, 0, 0, 1000, 100), wire(M1, 2, 0, 250, 1000, 350)];
    assert_eq!(check(&t, &narrow), []);
}

#[test]
fn corners_are_measured_as_euclidean_distance() {
    let t = tech(0, prl);
    let bad = [wire(M1, 1, 0, 0, 100, 100), wire(M1, 2, 150, 150, 250, 250)];
    assert_eq!(
        check(&t, &bad),
        [(Rule::MetalSpacing, M1, rect(100, 100, 150, 150))]
    );
    let fixed = [wire(M1, 1, 0, 0, 100, 100), wire(M1, 2, 175, 175, 275, 275)];
    assert_eq!(check(&t, &fixed), []);
}

#[test]
fn a_range_rule_applies_to_widths_in_its_range() {
    let t = tech(0, |r| {
        r[0].spacing.push(Spacing {
            min: 300,
            rule: SpacingRule::Range {
                lo: 0,
                hi: 150,
                then: RangeThen::None,
            },
        });
    });
    let bad = [wire(M1, 1, 0, 0, 1000, 100), wire(M1, 2, 0, 250, 1000, 450)];
    assert_eq!(
        check(&t, &bad),
        [(Rule::MetalSpacing, M1, rect(0, 100, 1000, 250))]
    );
    // Both widths out of the range: no rule.
    let wide = [wire(M1, 1, 0, 0, 1000, 200), wire(M1, 2, 0, 350, 1000, 550)];
    assert_eq!(check(&t, &wide), []);
    let fixed = [wire(M1, 1, 0, 0, 1000, 100), wire(M1, 2, 0, 400, 1000, 600)];
    assert_eq!(check(&t, &fixed), []);
}

#[test]
fn metal_in_front_of_a_line_end_breaks_the_end_of_line_rule() {
    let t = tech(0, |r| {
        r[0].spacing.push(Spacing {
            min: 150,
            rule: SpacingRule::EndOfLine {
                width: 120,
                within: 50,
                parallel: None,
            },
        });
    });
    let bad = [
        wire(M1, 1, 0, 0, 100, 1000),
        wire(M1, 2, 0, 1100, 100, 1200),
    ];
    assert_eq!(
        check(&t, &bad),
        [(Rule::EolSpacing, M1, rect(0, 1000, 100, 1100))]
    );
    let fixed = [
        wire(M1, 1, 0, 0, 100, 1000),
        wire(M1, 2, 0, 1150, 100, 1250),
    ];
    assert_eq!(check(&t, &fixed), []);
    // An edge as wide as the rule is no line end.
    let wide = [
        wire(M1, 1, 0, 0, 120, 1000),
        wire(M1, 2, 0, 1100, 120, 1200),
    ];
    assert_eq!(check(&t, &wide), []);
    // The floor of a notch has concave corners: no line end, whatever stands on it.
    let notch = [
        wire(M1, 1, 0, 0, 500, 300),
        wire(M1, 1, 0, 300, 190, 330),
        wire(M1, 1, 300, 300, 500, 330),
        wire(M1, 2, 100, 400, 400, 800),
    ];
    assert_eq!(check(&t, &notch), []);
    // A step with one concave corner is no line end either.
    let step = [
        wire(M1, 1, 0, 0, 1000, 100),
        wire(M1, 1, 0, 100, 500, 200),
        wire(M1, 2, 600, 110, 1000, 400),
    ];
    assert_eq!(check(&t, &step), []);
    // Beside the line end, within `WITHIN`: still in front.
    let side = [
        wire(M1, 1, 0, 0, 100, 1000),
        wire(M1, 2, 140, 1010, 300, 1110),
    ];
    assert_eq!(
        check(&t, &side),
        [(Rule::EolSpacing, M1, rect(100, 1000, 140, 1010))]
    );
}

#[test]
fn a_parallel_edge_clause_needs_metal_beside_the_line_end() {
    let rule = |two_edges| {
        move |r: &mut [craft_db::library::LayerRules]| {
            r[0].spacing.push(Spacing {
                min: 150,
                rule: SpacingRule::EndOfLine {
                    width: 120,
                    within: 50,
                    parallel: Some(ParallelEdge {
                        space: 200,
                        within: 300,
                        two_edges,
                    }),
                },
            });
        }
    };
    let front = [
        wire(M1, 1, 0, 0, 100, 1000),
        wire(M1, 2, 0, 1100, 100, 1200),
    ];
    // No metal beside the end: the rule does not apply.
    assert_eq!(check(&tech(0, rule(false)), &front), []);
    let mut beside = front.to_vec();
    beside.push(wire(M1, 3, 250, 600, 350, 1000));
    assert_eq!(
        check(&tech(0, rule(false)), &beside),
        [(Rule::EolSpacing, M1, rect(0, 1000, 100, 1100))]
    );
    // `TWOEDGES` needs metal on both sides.
    assert_eq!(check(&tech(0, rule(true)), &beside), []);
}

#[test]
fn the_edge_facing_a_short_wire_may_be_longer_than_the_space_between_them() {
    let t = tech(0, prl);
    let bad = [
        wire(M1, 1, 0, 400, 100, 600),
        wire(M1, 2, 150, 0, 250, 1000),
    ];
    assert_eq!(
        check(&t, &bad),
        [(Rule::MetalSpacing, M1, rect(100, 400, 150, 600))]
    );
    let swapped = [
        wire(M1, 1, 0, 0, 100, 1000),
        wire(M1, 2, 150, 400, 250, 600),
    ];
    assert_eq!(
        check(&t, &swapped),
        [(Rule::MetalSpacing, M1, rect(100, 400, 150, 600))]
    );
}

fn cut_rule(min: i32, center_to_center: bool) -> impl FnOnce(&mut [craft_db::library::LayerRules]) {
    move |r| {
        r[1].spacing.push(Spacing {
            min,
            rule: SpacingRule::Cut {
                center_to_center,
                same_net: false,
                kind: CutSpacing::Plain,
            },
        });
    }
}

#[test]
fn cuts_closer_than_the_cut_spacing() {
    let t = tech(0, cut_rule(150, false));
    let bad = [wire(V1, 1, 0, 0, 100, 100), wire(V1, 2, 200, 0, 300, 100)];
    assert_eq!(
        check(&t, &bad),
        [(Rule::CutSpacing, V1, rect(100, 0, 200, 100))]
    );
    // Without a `SAMENET` rule the rule holds for cuts of one net too.
    let same = [wire(V1, 1, 0, 0, 100, 100), wire(V1, 1, 200, 0, 300, 100)];
    assert_eq!(
        check(&t, &same),
        [(Rule::CutSpacing, V1, rect(100, 0, 200, 100))]
    );
    let fixed = [wire(V1, 1, 0, 0, 100, 100), wire(V1, 2, 250, 0, 350, 100)];
    assert_eq!(check(&t, &fixed), []);
}

#[test]
fn a_same_net_rule_replaces_the_rule_for_cuts_of_one_net() {
    let t = tech(0, |r| {
        cut_rule(150, false)(r);
        r[1].spacing.push(Spacing {
            min: 100,
            rule: SpacingRule::Cut {
                center_to_center: false,
                same_net: true,
                kind: CutSpacing::Plain,
            },
        });
    });
    let cuts = |a, b, x| [wire(V1, a, 0, 0, 100, 100), wire(V1, b, x, 0, x + 100, 100)];
    assert_eq!(check(&t, &cuts(1, 1, 220)), []);
    assert_eq!(
        check(&t, &cuts(1, 1, 180)),
        [(Rule::CutSpacing, V1, rect(100, 0, 180, 100))]
    );
    assert_eq!(
        check(&t, &cuts(1, 2, 220)),
        [(Rule::CutSpacing, V1, rect(100, 0, 220, 100))]
    );
}

#[test]
fn centre_to_centre_cut_spacing() {
    let t = tech(0, cut_rule(250, true));
    let bad = [wire(V1, 1, 0, 0, 100, 100), wire(V1, 2, 200, 0, 300, 100)];
    assert_eq!(
        check(&t, &bad),
        [(Rule::CutSpacing, V1, rect(100, 0, 200, 100))]
    );
    let fixed = [wire(V1, 1, 0, 0, 100, 100), wire(V1, 2, 250, 0, 350, 100)];
    assert_eq!(check(&t, &fixed), []);
}

#[test]
fn a_cut_without_its_overhang_breaks_the_enclosure() {
    let t = tech(0, |r| {
        for side in [EnclosureSide::Below, EnclosureSide::Above] {
            r[1].enclosure.push(Enclosure {
                side: Some(side),
                overhang1: 0,
                overhang2: 50,
                width: None,
                except_extra_cut: None,
                length: None,
            });
        }
    });
    let cut = wire(V1, 1, 0, 0, 100, 100);
    let below = wire(M1, 1, -50, 0, 150, 100);
    let bad = [cut, below, wire(M2, 1, 0, 0, 100, 100)];
    assert_eq!(
        check(&t, &bad),
        [(Rule::Enclosure, M2, rect(0, 0, 100, 100))]
    );
    let fixed = [cut, below, wire(M2, 1, 0, -50, 100, 150)];
    assert_eq!(check(&t, &fixed), []);
    // Metal of another net does not enclose.
    let other = [cut, below, wire(M2, 2, 0, -50, 100, 150)];
    assert_eq!(
        check(&t, &other),
        [(Rule::Enclosure, M2, rect(0, 0, 100, 100))]
    );
}

#[test]
fn a_small_polygon_breaks_the_minimum_area() {
    let t = tech(0, |r| r[0].area_um2 = Some(0.05));
    let bad = [wire(M1, 1, 0, 0, 200, 200)];
    assert_eq!(check(&t, &bad), [(Rule::MinArea, M1, rect(0, 0, 200, 200))]);
    // Exactly the area is enough.
    assert_eq!(check(&t, &[wire(M1, 1, 0, 0, 250, 200)]), []);
    // Two touching shapes are one polygon of enough area.
    let fixed = [wire(M1, 1, 0, 0, 200, 200), wire(M1, 1, 200, 0, 300, 200)];
    assert_eq!(check(&t, &fixed), []);
}

#[test]
fn a_small_hole_breaks_the_minimum_enclosed_area() {
    let t = tech(0, |r| {
        r[0].min_enclosed_area.push(MinEnclosedArea {
            area_um2: 0.04,
            width: None,
        });
    });
    let ring = |hole: i32| {
        let s = hole + 200;
        [
            wire(M1, 1, 0, 0, s, 100),
            wire(M1, 1, 0, s - 100, s, s),
            wire(M1, 1, 0, 0, 100, s),
            wire(M1, 1, s - 100, 0, s, s),
        ]
    };
    assert_eq!(
        check(&t, &ring(100)),
        [(Rule::MinEnclosedArea, M1, rect(100, 100, 200, 200))]
    );
    // Exactly the area is enough.
    assert_eq!(check(&t, &ring(200)), []);
    assert_eq!(check(&t, &ring(300)), []);
}

#[test]
fn a_local_check_counts_a_hole_where_it_lies_and_not_where_the_polygon_is_anchored() {
    let t = tech(0, |r| {
        r[0].min_enclosed_area.push(MinEnclosedArea {
            area_um2: 0.04,
            width: None,
        });
    });
    // A ring whose anchor is its lower left corner, and a window over the hole only.
    let ring = [
        wire(M1, 1, 0, 0, 300, 100),
        wire(M1, 1, 0, 200, 300, 300),
        wire(M1, 1, 0, 0, 100, 300),
        wire(M1, 1, 200, 0, 300, 300),
    ];
    let (e, _) = Engine::build(t, ring.to_vec(), Scope::Routed).unwrap();
    let window = rect(50, 50, 250, 250);
    // The region check owns the hole at the anchor of the polygon, outside the window.
    assert_eq!(e.check_region(window), []);
    let got: Vec<_> = e
        .check_local(window)
        .into_iter()
        .map(|v| (v.rule, v.rect))
        .collect();
    assert_eq!(got, [(Rule::MinEnclosedArea, rect(100, 100, 200, 200))]);
    // A window that does not hold the hole does not count it.
    assert_eq!(e.check_local(rect(250, 250, 400, 400)), []);
}

#[test]
fn a_short_step_breaks_the_minimum_step() {
    let t = tech(0, |r| {
        r[0].min_step.push(MinStep {
            length: 50,
            kind: None,
            length_sum: None,
            max_edges: None,
        });
    });
    let bad = [wire(M1, 1, 0, 0, 1000, 100), wire(M1, 1, 0, 100, 500, 120)];
    assert_eq!(
        check(&t, &bad),
        [(Rule::MinStep, M1, rect(500, 100, 500, 120))]
    );
    let fixed = [wire(M1, 1, 0, 0, 1000, 100), wire(M1, 1, 0, 100, 500, 150)];
    assert_eq!(check(&t, &fixed), []);
}

#[test]
fn max_edges_allows_short_edges_in_a_row() {
    let t = tech(0, |r| {
        r[0].min_step.push(MinStep {
            length: 50,
            kind: None,
            length_sum: None,
            max_edges: Some(1),
        });
    });
    let one = [wire(M1, 1, 0, 0, 1000, 100), wire(M1, 1, 0, 100, 500, 120)];
    assert_eq!(check(&t, &one), []);
    // Two short edges in a row: a 20 high, 30 wide notch on top.
    let two = [
        wire(M1, 1, 0, 0, 1000, 100),
        wire(M1, 1, 0, 100, 500, 120),
        wire(M1, 1, 530, 100, 1000, 120),
    ];
    assert!(check(&t, &two).iter().any(|v| v.0 == Rule::MinStep));
}

#[test]
fn a_corner_off_the_grid() {
    let t = tech(5, |_| {});
    let bad = [wire(M1, 1, 0, 0, 1003, 100)];
    assert_eq!(
        check(&t, &bad),
        [(Rule::OffGrid, M1, rect(0, 0, 1003, 100))]
    );
    let fixed = [wire(M1, 1, 0, 0, 1005, 100)];
    assert_eq!(check(&t, &fixed), []);
}

#[test]
fn lef58_end_of_line_spacing_and_end_to_end() {
    let t = tech(0, |r| {
        r[0].eol_spacing.push(EolSpacing {
            space: 100,
            eol_width: 120,
            exact_width: false,
            wrong_dir_space: None,
            opposite_width: None,
            within: 50,
            wrong_dir_within: None,
            same_mask: false,
            end_prl: None,
            end_to_end: Some(EolEndToEnd {
                space: 150,
                cut_space: None,
                extension: None,
                other_end_width: None,
            }),
            length: None,
            parallel_edge: None,
            enclose_cut: None,
        });
    });
    // A wide neighbour: 100 is enough, 90 is not.
    let near = [
        wire(M1, 1, 0, 0, 100, 1000),
        wire(M1, 2, -100, 1090, 300, 1400),
    ];
    assert_eq!(
        check(&t, &near),
        [(Rule::Lef58Eol, M1, rect(0, 1000, 100, 1090))]
    );
    let far = [
        wire(M1, 1, 0, 0, 100, 1000),
        wire(M1, 2, -100, 1100, 300, 1400),
    ];
    assert_eq!(check(&t, &far), []);
    // Two line ends need the end-to-end 150.
    let ends = [
        wire(M1, 1, 0, 0, 100, 1000),
        wire(M1, 2, 0, 1120, 100, 2000),
    ];
    assert_eq!(
        check(&t, &ends),
        [(Rule::Lef58Eol, M1, rect(0, 1000, 100, 1120))]
    );
    let apart = [
        wire(M1, 1, 0, 0, 100, 1000),
        wire(M1, 2, 0, 1150, 100, 2000),
    ];
    assert_eq!(check(&t, &apart), []);
}

#[test]
fn metal_in_the_keep_out_of_a_line_end() {
    let t = tech(0, |r| {
        r[0].eol_keepout.push(EolKeepOut {
            mask: None,
            eol_width: 120,
            backward: 0,
            side: 0,
            forward: 200,
            except_within: None,
            corner_only: false,
            clauses: craft_db::library::KeepOutClauses::default(),
        });
    });
    let bad = [
        wire(M1, 1, 0, 0, 100, 1000),
        wire(M1, 2, 0, 1150, 500, 1400),
    ];
    assert_eq!(
        check(&t, &bad),
        [(Rule::EolKeepOut, M1, rect(0, 1000, 100, 1150))]
    );
    let fixed = [
        wire(M1, 1, 0, 0, 100, 1000),
        wire(M1, 2, 0, 1200, 500, 1400),
    ];
    assert_eq!(check(&t, &fixed), []);
}

#[test]
fn convex_corners_too_close_along_the_diagonal() {
    let t = tech(0, |r| {
        r[0].corner_spacing.push(CornerSpacing {
            corner: CornerKind::Convex {
                same_mask: false,
                only: None,
                except_eol: None,
            },
            except_same: None,
            rows: vec![CornerSpacingRow {
                width: 0,
                spacing: 200,
                spacing2: None,
            }],
        });
    });
    let bad = [wire(M1, 1, 0, 0, 300, 300), wire(M1, 2, 350, 400, 700, 700)];
    assert_eq!(
        check(&t, &bad),
        [(Rule::CornerSpacing, M1, rect(300, 300, 350, 400))]
    );
    let fixed = [wire(M1, 1, 0, 0, 300, 300), wire(M1, 2, 350, 500, 700, 800)];
    assert_eq!(check(&t, &fixed), []);
    // Side by side is the matter of the spacing rule.
    let side = [wire(M1, 1, 0, 0, 300, 300), wire(M1, 2, 350, 100, 700, 200)];
    assert_eq!(check(&t, &side), []);
}

#[test]
fn a_concave_corner_on_a_rectangles_only_layer() {
    let t = tech(0, |r| {
        r[0].rect_only = Some(RectOnly {
            except_non_core_pins: false,
        });
    });
    let bad = [wire(M1, 1, 0, 0, 1000, 100), wire(M1, 1, 0, 100, 100, 1000)];
    assert_eq!(
        check(&t, &bad),
        [
            (Rule::RectOnly, M1, rect(0, 0, 100, 200)),
            (Rule::RectOnly, M1, rect(0, 0, 200, 100))
        ]
    );
    assert_eq!(check(&t, &[wire(M1, 1, 0, 0, 1000, 100)]), []);
}

fn classes(r: &mut craft_db::library::LayerRules, default: i32) {
    r.cut_classes = vec![CutClass {
        name: "a".to_owned(),
        width: 100,
        length: None,
        cuts: None,
    }];
    let c = CutClassRef {
        class: 0,
        edge: None,
    };
    r.cut_spacing_tables.push(CutSpacingTable {
        same_mask: false,
        default: Some(default),
        same: None,
        layer: None,
        center_to_center: Vec::new(),
        center_and_edge: None,
        prl: None,
        cols: vec![c],
        rows: vec![c],
        entries: vec![CutTableEntry {
            spacing1: None,
            spacing2: None,
        }],
    });
}

#[test]
fn cuts_closer_than_the_table_of_their_class() {
    let t = tech(0, |r| classes(&mut r[1], 150));
    let bad = [wire(V1, 1, 0, 0, 100, 100), wire(V1, 2, 200, 0, 300, 100)];
    assert_eq!(
        check(&t, &bad),
        [(Rule::CutClassSpacing, V1, rect(100, 0, 200, 100))]
    );
    let fixed = [wire(V1, 1, 0, 0, 100, 100), wire(V1, 2, 250, 0, 350, 100)];
    assert_eq!(check(&t, &fixed), []);
}

#[test]
fn a_cut_without_the_overhang_of_its_class() {
    let t = tech(0, |r| {
        classes(&mut r[1], 0);
        r[1].cut_enclosure.push(CutEnclosure {
            cut_class: Some(0),
            side: Some(EnclosureSide::Above),
            kind: CutEnclosureKind::EndSide { end: 50, side: 0 },
            width: None,
        });
    });
    let cut = wire(V1, 1, 0, 0, 100, 100);
    let bad = [cut, wire(M2, 1, -50, 0, 150, 100)];
    assert_eq!(
        check(&t, &bad),
        [(Rule::CutClassEnclosure, M2, rect(0, 0, 100, 100))]
    );
    let fixed = [cut, wire(M2, 1, 0, -50, 100, 150)];
    assert_eq!(check(&t, &fixed), []);
}

#[test]
fn a_via_on_wide_metal_under_a_minimum_cut_rule() {
    let t = tech(0, |r| {
        r[2].minimum_cut.push(MinimumCut {
            cuts: 2,
            width: 300,
            within: None,
            from: None,
            length: None,
        });
    });
    let cut = wire(V1, 1, 0, 0, 100, 100);
    let bad = [cut, wire(M2, 1, -100, -100, 300, 300)];
    assert_eq!(
        check(&t, &bad),
        [(Rule::MinimumCut, M2, rect(0, 0, 100, 100))]
    );
    let fixed = [cut, wire(M2, 1, 0, -100, 100, 300)];
    assert_eq!(check(&t, &fixed), []);
}

/// The distance from a point to a rectangle (largest of the two axes).
fn cheb(p: craft_core::geom::Point, r: craft_core::geom::Rect) -> i32 {
    let dx = (r.lo.x - p.x).max(p.x - r.hi.x).max(0);
    let dy = (r.lo.y - p.y).max(p.y - r.hi.y).max(0);
    dx.max(dy)
}

#[test]
fn the_reach_of_an_edit_covers_the_shapes_that_make_an_end_of_line_violation() {
    // `SPACING 40 ENDOFLINE 120 WITHIN 90 PARALLELEDGE 100 WITHIN 90 TWOEDGES`, a line end of
    // 118: the facing shape is beside the end, the parallel edges are beyond it on both sides,
    // and the owner of the violation is the corner of its marker.
    let t = tech(0, |r| {
        r[0].spacing.push(Spacing {
            min: 40,
            rule: SpacingRule::EndOfLine {
                width: 120,
                within: 90,
                parallel: Some(ParallelEdge {
                    space: 100,
                    within: 90,
                    two_edges: true,
                }),
            },
        });
    });
    let reach = t.edit_reach(usize::from(M1));
    let mut worst = 0;
    let mut found = 0;
    for facing in [-88, -60, 0, 60, 88] {
        for pr in (28..=300).step_by(7) {
            for pl in (-300..=0).step_by(7) {
                let shapes = [
                    wire(M1, 1, 0, 0, 118, 1000),
                    wire(M1, 2, facing - 100, 1030, facing, 1130),
                    wire(M1, 3, 118 + pr - 28, 1000, 118 + pr + 72, 1100),
                    wire(M1, 4, pl - 100, 1000, pl, 1100),
                ];
                let got = check(&t, &shapes);
                let Some((_, _, marker)) = got.iter().find(|v| v.0 == Rule::EolSpacing) else {
                    continue;
                };
                found += 1;
                // The shapes the violation needs: it goes when one of them does.
                for k in 1..shapes.len() {
                    let mut without = shapes.to_vec();
                    without.remove(k);
                    let still = check(&t, &without)
                        .iter()
                        .any(|v| v.0 == Rule::EolSpacing && v.2 == *marker);
                    if !still {
                        worst = worst.max(cheb(marker.lo, shapes[k].rect));
                    }
                }
            }
        }
    }
    assert!(found > 0, "no end-of-line violation was made");
    assert!(
        worst <= reach,
        "a shape of the violation is {worst} from its owner, the reach is {reach}"
    );
}

#[test]
fn the_classic_rules_between_two_cuts_of_one_net_are_those_of_the_checker() {
    let a = rect(0, 0, 100, 100);
    // Edge to edge from 180, centre to centre from 250: a gap of 150 between cuts of 100.
    for (t, from) in [
        (tech(0, cut_rule(180, false)), 180),
        (tech(0, cut_rule(250, true)), 150),
    ] {
        for gap in [from - 1, from] {
            let b = rect(100 + gap, 0, 200 + gap, 100);
            let found = check(
                &t,
                &[
                    wire(V1, 1, 0, 0, 100, 100),
                    wire(V1, 1, b.lo.x, 0, b.hi.x, 100),
                ],
            );
            assert_eq!(found.is_empty(), gap == from, "gap {gap}");
            assert_eq!(t.own_cuts_clash(1, a, b), gap < from, "gap {gap}");
        }
    }
    assert_eq!(tech(0, |_| {}).own_cut_reach(1), 0);
}
