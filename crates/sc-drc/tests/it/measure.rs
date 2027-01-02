//! The measured and required values of the violations that compare one number with a limit.

use craft_core::geom::{Point, Rect};
use craft_db::library::{MinEnclosedArea, Spacing, SpacingRule, SpacingTable};
use sc_drc::violation::canonical;
use sc_drc::{Measure, Owner, Rule, Violation};

use crate::common::{measures, tech, wire};

const M1: u16 = 0;
const V1: u16 = 1;

fn prl(r: &mut [craft_db::library::LayerRules]) {
    r[0].spacing_tables.push(SpacingTable::ParallelRunLength {
        lengths: vec![0, 500],
        widths: vec![0, 300],
        spacing: vec![100, 100, 100, 200],
    });
}

#[test]
fn metal_spacing_has_the_gap_and_the_spacing_of_the_table() {
    let t = tech(0, prl);
    let side = [wire(M1, 1, 0, 0, 1000, 400), wire(M1, 2, 0, 550, 1000, 650)];
    assert_eq!(
        measures(&t, &side),
        [(
            Rule::MetalSpacing,
            Some(Measure::Spacing {
                required: 200,
                value: 150
            })
        )]
    );
    let corner = [wire(M1, 1, 0, 0, 100, 100), wire(M1, 2, 150, 140, 250, 250)];
    assert_eq!(
        measures(&t, &corner),
        [(
            Rule::MetalSpacing,
            Some(Measure::Diagonal {
                required: 100,
                dx: 50,
                dy: 40
            })
        )]
    );
}

#[test]
fn a_short_has_no_measure() {
    let t = tech(0, |_| {});
    let bad = [wire(M1, 1, 0, 0, 1000, 100), wire(M1, 2, 500, 0, 1500, 100)];
    assert_eq!(measures(&t, &bad), [(Rule::Short, None)]);
}

#[test]
fn end_of_line_spacing_has_the_gap_in_front_of_the_line_end() {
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
        wire(M1, 2, 0, 1110, 100, 1210),
    ];
    assert_eq!(
        measures(&t, &bad),
        [(
            Rule::EolSpacing,
            Some(Measure::Spacing {
                required: 150,
                value: 110
            })
        )]
    );
}

#[test]
fn width_and_areas_have_the_value_found() {
    let t = tech(0, |r| r[0].area_um2 = Some(0.05));
    let thin = [wire(M1, 1, 0, 0, 1000, 60)];
    assert_eq!(
        measures(&t, &thin),
        [(
            Rule::MinWidth,
            Some(Measure::Width {
                required: 100,
                value: 60
            })
        )]
    );
    let small = [wire(M1, 1, 0, 0, 200, 200)];
    assert_eq!(
        measures(&t, &small),
        [(
            Rule::MinArea,
            Some(Measure::Area {
                required: 50_000,
                value: 40_000
            })
        )]
    );
    let t = tech(0, |r| {
        r[0].min_enclosed_area.push(MinEnclosedArea {
            area_um2: 0.04,
            width: None,
        });
    });
    let ring = [
        wire(M1, 1, 0, 0, 300, 100),
        wire(M1, 1, 0, 200, 300, 300),
        wire(M1, 1, 0, 0, 100, 300),
        wire(M1, 1, 200, 0, 300, 300),
    ];
    assert_eq!(
        measures(&t, &ring),
        [(
            Rule::MinEnclosedArea,
            Some(Measure::Area {
                required: 40_000,
                value: 10_000
            })
        )]
    );
}

fn cut_rule(min: i32, center_to_center: bool) -> impl FnOnce(&mut [craft_db::library::LayerRules]) {
    move |r| {
        r[1].spacing.push(Spacing {
            min,
            rule: SpacingRule::Cut {
                center_to_center,
                same_net: false,
                kind: craft_db::library::CutSpacing::Plain,
            },
        });
    }
}

#[test]
fn edge_cut_spacing_has_a_measure_and_centre_spacing_has_none() {
    let cuts = [wire(V1, 1, 0, 0, 100, 100), wire(V1, 2, 200, 0, 300, 100)];
    assert_eq!(
        measures(&tech(0, cut_rule(150, false)), &cuts),
        [(
            Rule::CutSpacing,
            Some(Measure::Spacing {
                required: 150,
                value: 100
            })
        )]
    );
    assert_eq!(
        measures(&tech(0, cut_rule(250, true)), &cuts),
        [(Rule::CutSpacing, None)]
    );
}

#[test]
fn the_canonical_list_keeps_the_largest_requirement_of_one_marker() {
    let r = Rect {
        lo: Point { x: 0, y: 0 },
        hi: Point { x: 10, y: 10 },
    };
    let v = |required| Violation {
        layer: 1,
        rect: r,
        rule: Rule::CutSpacing,
        owners: [Some(Owner::Net(1)), Some(Owner::Net(2))],
        measure: Some(Measure::Spacing {
            required,
            value: 10,
        }),
    };
    let mut list = vec![v(200), v(150), v(180)];
    canonical(&mut list);
    assert_eq!(list, [v(200)]);
}
