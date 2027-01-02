//! The area rules of `LEF58_AREA`: a legal and an illegal layout per clause, with invented
//! values. 1000 DBU per micron, `m1` 100 wide, so 0.05 um2 is 50000 DBU2.

use craft_core::geom::Rect;
use craft_db::library::{AreaEdgeLength, AreaRule, LayerRules, MinSize};
use craft_kernel::Job;
use sc_drc::shape::rect;
use sc_drc::{Class, Engine, Measure, Partition, Rule, Scope, Shape, Tech, Violation};

use crate::common::{layers, tech, wire};

const M1: u16 = 0;

/// `area` DBU2 in square microns.
fn um2(area: i32) -> f64 {
    f64::from(area) / 1e6
}

fn rule(area: i32) -> AreaRule {
    AreaRule {
        area_um2: um2(area),
        mask: None,
        except_min_width: None,
        except_edge_length: None,
        except_min_size: Vec::new(),
        except_step: None,
        rect_width: None,
        except_rectangle: false,
    }
}

/// `m1` with the plain `AREA` `plain` and the property rules `rules`.
fn area_tech(plain: Option<i32>, rules: Vec<AreaRule>) -> Tech {
    tech(0, |r| {
        r[0].area_um2 = plain.map(um2);
        r[0].area_rules = rules;
    })
}

/// A polygon of net 1 from the rectangles `(x0, y0, x1, y1)`.
fn polygon(rects: &[(i32, i32, i32, i32)]) -> Vec<Shape> {
    rects
        .iter()
        .map(|r| wire(M1, 1, r.0, r.1, r.2, r.3))
        .collect()
}

/// Every violation of a full check as rule, rectangle and measure.
fn found(t: &Tech, rects: &[(i32, i32, i32, i32)]) -> Vec<(Rule, Rect, Option<Measure>)> {
    let (e, _) = Engine::build(t.clone(), polygon(rects), Scope::Routed).unwrap();
    sc_drc::check_full(&e, Partition::Adaptive)
        .unwrap()
        .into_iter()
        .map(|v| (v.rule, v.rect, v.measure))
        .collect()
}

/// One minimum area violation on the box `bbox`.
fn short_of(
    bbox: (i32, i32, i32, i32),
    required: i64,
    value: i64,
) -> Vec<(Rule, Rect, Option<Measure>)> {
    vec![(
        Rule::MinArea,
        rect(bbox.0, bbox.1, bbox.2, bbox.3),
        Some(Measure::Area { required, value }),
    )]
}

#[test]
fn a_property_rule_alone_is_an_area_rule() {
    let t = area_tech(None, vec![rule(50_000)]);
    assert_eq!(
        found(&t, &[(0, 0, 200, 200)]),
        short_of((0, 0, 200, 200), 50_000, 40_000)
    );
    assert_eq!(found(&t, &[(0, 0, 250, 200)]), []);
}

#[test]
fn the_largest_of_the_rules_that_apply_is_reported_once() {
    let t = area_tech(Some(30_000), vec![rule(60_000), rule(40_000)]);
    assert_eq!(
        found(&t, &[(0, 0, 100, 200)]),
        short_of((0, 0, 100, 200), 60_000, 20_000)
    );
    assert_eq!(found(&t, &[(0, 0, 300, 200)]), []);
    // The query of the router is the strictest of all.
    assert_eq!(t.min_area(0), Some(60_000));
    let t = area_tech(Some(70_000), vec![rule(60_000)]);
    assert_eq!(t.min_area(0), Some(70_000));
    assert_eq!(
        found(&t, &[(0, 0, 300, 200)]),
        short_of((0, 0, 300, 200), 70_000, 60_000)
    );
}

#[test]
fn a_shape_of_unknown_mask_takes_the_strictest_mask() {
    let masked = |m, area| AreaRule {
        mask: Some(m),
        ..rule(area)
    };
    let t = area_tech(None, vec![masked(1, 40_000), masked(2, 60_000)]);
    assert_eq!(
        found(&t, &[(0, 0, 250, 200)]),
        short_of((0, 0, 250, 200), 60_000, 50_000)
    );
    assert_eq!(found(&t, &[(0, 0, 300, 200)]), []);
    // Mask 1 exempts narrow rectangles to 20000; mask 2 does not, and it counts.
    let narrow = AreaRule {
        rect_width: Some(100),
        ..masked(1, 20_000)
    };
    let t = area_tech(None, vec![narrow, masked(2, 60_000)]);
    assert_eq!(
        found(&t, &[(0, 0, 300, 100)]),
        short_of((0, 0, 300, 100), 60_000, 30_000)
    );
}

#[test]
fn a_mask_rule_is_reported_by_a_note_of_its_own() {
    let codes = |rules: Vec<AreaRule>| {
        let mut r = vec![LayerRules::default(); 3];
        r[0].area_rules = rules;
        Tech::new(&layers(), &r, 1000, 0)
            .1
            .iter()
            .map(|d| (d.code().as_str().to_owned(), d.message.clone()))
            .collect::<Vec<_>>()
    };
    assert_eq!(codes(vec![rule(40_000)]), []);
    let masked = AreaRule {
        mask: Some(1),
        ..rule(40_000)
    };
    let notes = codes(vec![masked.clone(), masked]);
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert_eq!(notes[0].0, "DRC0107");
    assert!(notes[0].1.contains("layer `m1`"), "{notes:?}");
    assert!(notes[0].1.contains("LEF58_AREA MASK"), "{notes:?}");
}

#[test]
fn except_min_width_frees_a_polygon_that_is_wide_everywhere() {
    let t = area_tech(
        Some(20_000),
        vec![AreaRule {
            except_min_width: Some(150),
            ..rule(80_000)
        }],
    );
    assert_eq!(found(&t, &[(0, 0, 150, 150)]), []);
    assert_eq!(
        found(&t, &[(0, 0, 149, 200)]),
        short_of((0, 0, 149, 200), 80_000, 29_800)
    );
    // Wide with one narrow arm: the rule applies.
    assert_eq!(
        found(&t, &[(0, 0, 200, 200), (200, 0, 300, 100)]),
        short_of((0, 0, 300, 200), 80_000, 50_000)
    );
}

#[test]
fn except_edge_length_with_one_length_frees_a_polygon_with_a_long_edge() {
    let t = area_tech(
        None,
        vec![AreaRule {
            except_edge_length: Some(AreaEdgeLength {
                min: None,
                max: 500,
            }),
            ..rule(80_000)
        }],
    );
    assert_eq!(found(&t, &[(0, 0, 500, 100)]), []);
    assert_eq!(
        found(&t, &[(0, 0, 499, 100)]),
        short_of((0, 0, 499, 100), 80_000, 49_900)
    );
}

#[test]
fn except_edge_length_with_two_lengths_applies_between_them() {
    let t = area_tech(
        None,
        vec![AreaRule {
            except_edge_length: Some(AreaEdgeLength {
                min: Some(300),
                max: 500,
            }),
            ..rule(80_000)
        }],
    );
    // Every edge below the lower length; an edge at the upper length.
    assert_eq!(found(&t, &[(0, 0, 200, 299)]), []);
    assert_eq!(found(&t, &[(0, 0, 100, 500)]), []);
    assert_eq!(
        found(&t, &[(0, 0, 100, 300)]),
        short_of((0, 0, 100, 300), 80_000, 30_000)
    );
}

#[test]
fn except_min_size_frees_a_polygon_that_holds_one_of_the_rectangles() {
    let t = area_tech(
        None,
        vec![AreaRule {
            except_min_size: vec![
                MinSize {
                    width: 200,
                    length: 300,
                },
                MinSize {
                    width: 120,
                    length: 500,
                },
            ],
            ..rule(80_000)
        }],
    );
    // Either orientation of the first, and the second.
    assert_eq!(found(&t, &[(0, 0, 200, 300)]), []);
    assert_eq!(found(&t, &[(0, 0, 300, 200)]), []);
    assert_eq!(found(&t, &[(0, 0, 500, 120)]), []);
    assert_eq!(
        found(&t, &[(0, 0, 199, 300)]),
        short_of((0, 0, 199, 300), 80_000, 59_700)
    );
}

#[test]
fn except_step_frees_a_long_edge_beside_a_short_one() {
    let t = area_tech(
        None,
        vec![AreaRule {
            except_step: Some((400, 150)),
            ..rule(100_000)
        }],
    );
    // The bottom edge of 400 meets an edge of 100.
    assert_eq!(found(&t, &[(0, 0, 400, 100), (0, 0, 100, 200)]), []);
    // Every edge beside the edge of 400 is 150.
    assert_eq!(
        found(&t, &[(0, 0, 400, 150)]),
        short_of((0, 0, 400, 150), 100_000, 60_000)
    );
    // Short edges, but no edge of 400.
    assert_eq!(
        found(&t, &[(0, 0, 399, 100), (0, 0, 100, 200)]),
        short_of((0, 0, 399, 200), 100_000, 49_900)
    );
}

#[test]
fn rect_width_gives_a_narrow_rectangle_its_own_area() {
    let narrow = |width, area| AreaRule {
        rect_width: Some(width),
        ..rule(area)
    };
    let t = area_tech(Some(60_000), vec![narrow(200, 40_000), narrow(100, 20_000)]);
    // The smallest width that holds the rectangle, in place of the other rules.
    assert_eq!(found(&t, &[(0, 0, 200, 100)]), []);
    assert_eq!(
        found(&t, &[(0, 0, 150, 100)]),
        short_of((0, 0, 150, 100), 20_000, 15_000)
    );
    assert_eq!(found(&t, &[(0, 0, 200, 200)]), []);
    assert_eq!(
        found(&t, &[(0, 0, 150, 200)]),
        short_of((0, 0, 150, 200), 40_000, 30_000)
    );
    // Wider than every width, or no rectangle: the other rules.
    assert_eq!(
        found(&t, &[(0, 0, 250, 201)]),
        short_of((0, 0, 250, 201), 60_000, 50_250)
    );
    assert_eq!(
        found(&t, &[(0, 0, 200, 100), (0, 0, 100, 200)]),
        short_of((0, 0, 200, 200), 60_000, 30_000)
    );
    assert_eq!(t.min_area(0), Some(60_000));
}

#[test]
fn except_rectangle_frees_rectangles_only() {
    let t = area_tech(
        Some(30_000),
        vec![AreaRule {
            except_rectangle: true,
            ..rule(60_000)
        }],
    );
    assert_eq!(found(&t, &[(0, 0, 200, 200)]), []);
    assert_eq!(
        found(&t, &[(0, 0, 300, 100), (0, 0, 100, 300)]),
        short_of((0, 0, 300, 300), 60_000, 50_000)
    );
}

/// A cell pin of net 1: a fixed shape, outside the scope `routed`.
fn pin(x0: i32, y0: i32, x1: i32, y1: i32) -> Shape {
    Shape {
        class: Class::Fixed,
        ..wire(M1, 1, x0, y0, x1, y1)
    }
}

/// The minimum area violations of `shapes` in the scope `routed`. The full check, another set
/// of windows, the local check, the check by tiles and an engine edited shape by shape must
/// give the same list.
fn routed_area(t: &Tech, shapes: &[Shape]) -> Vec<(Rule, Rect, Option<Measure>)> {
    let rows = |v: Vec<Violation>| {
        v.into_iter()
            .map(|v| (v.rule, v.rect, v.measure))
            .collect::<Vec<_>>()
    };
    let (e, _) = Engine::build(t.clone(), shapes.to_vec(), Scope::Routed).unwrap();
    let full = rows(sc_drc::check_full(&e, Partition::Adaptive).unwrap());
    let uniform = rows(sc_drc::check_full(&e, Partition::Uniform(7)).unwrap());
    assert_eq!(uniform, full, "uniform windows");
    let region = rect(-1000, -1000, 2000, 2000);
    assert_eq!(rows(e.check_local(region)), full, "local check");
    let tiled = sc_drc::check_tiled(t.clone(), shapes.to_vec(), Scope::Routed, &Job::default());
    assert_eq!(rows(tiled.unwrap().violations), full, "tiles");
    let (mut edited, _) = Engine::build(t.clone(), Vec::new(), Scope::Routed).unwrap();
    for s in shapes {
        edited.edit(&[], &[*s]);
    }
    let after = rows(sc_drc::check_full(&edited, Partition::Adaptive).unwrap());
    assert_eq!(after, full, "edited engine");
    full
}

#[test]
fn a_via_pad_inside_a_pin_below_the_minimum_area_is_reported() {
    // Every edge of the polygon lies on the pin, and the pad is still in the scope.
    let t = area_tech(Some(50_000), Vec::new());
    let shapes = [pin(0, 0, 200, 200), wire(M1, 1, 50, 50, 150, 150)];
    assert_eq!(
        routed_area(&t, &shapes),
        short_of((0, 0, 200, 200), 50_000, 40_000)
    );
}

#[test]
fn a_via_pad_partly_outside_a_small_pin_is_reported() {
    let t = area_tech(Some(50_000), Vec::new());
    let shapes = [pin(0, 0, 200, 200), wire(M1, 1, 150, 50, 250, 150)];
    assert_eq!(
        routed_area(&t, &shapes),
        short_of((0, 0, 250, 200), 50_000, 45_000)
    );
}

#[test]
fn a_pin_that_holds_the_minimum_area_with_its_routed_metal_is_clean() {
    let t = area_tech(Some(50_000), Vec::new());
    let big = [pin(0, 0, 300, 200), wire(M1, 1, 50, 50, 150, 150)];
    assert_eq!(routed_area(&t, &big), []);
    // The pad adds what the pin lacks.
    let grown = [pin(0, 0, 200, 200), wire(M1, 1, 200, 50, 300, 150)];
    assert_eq!(routed_area(&t, &grown), []);
}

#[test]
fn a_small_pin_without_routed_metal_is_not_reported() {
    let t = area_tech(Some(50_000), Vec::new());
    assert_eq!(routed_area(&t, &[pin(0, 0, 200, 200)]), []);
    // A routed shape of another polygon does not bring the pin into the scope.
    let apart = [pin(0, 0, 200, 200), wire(M1, 1, 500, 0, 800, 200)];
    assert_eq!(routed_area(&t, &apart), []);
}
