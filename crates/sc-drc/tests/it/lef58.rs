//! The clauses of the `LEF58` rules, one hand-made layout each, with the version that passes.

use craft_core::geom::Rect;
use craft_db::library::{
    ConvexOnly, CornerKind, CornerSpacing, CornerSpacingRow, CutClass, CutClassRef, CutEdge,
    CutEnclosure, CutEnclosureKind, CutEnclosureWidth, CutSameKind, CutSpacingTable, CutTableEntry,
    CutTablePrl, EnclosureSide, EolEndToEnd, EolKeepOut, EolLength, EolParallelEdge, EolSpacing,
    ExceptEol, LayerRules, MinimumCut, RectOnly,
};
use sc_drc::shape::rect;
use sc_drc::{Class, Owner, Rule, Shape, Tech};

use crate::common::{check, tech, wire};

const M1: u16 = 0;
const V1: u16 = 1;
const M2: u16 = 2;

fn fixed(layer: u16, net: u32, x0: i32, y0: i32, x1: i32, y1: i32) -> Shape {
    Shape {
        layer,
        owner: Owner::Net(net),
        rect: rect(x0, y0, x1, y1),
        class: Class::Fixed,
        mask: None,
    }
}

/// The rectangles of `rule` in a full check.
fn of(t: &Tech, shapes: &[Shape], rule: Rule) -> Vec<Rect> {
    check(t, shapes)
        .into_iter()
        .filter(|v| v.0 == rule)
        .map(|v| v.2)
        .collect()
}

fn eol(f: impl FnOnce(&mut EolSpacing)) -> Tech {
    let mut e = EolSpacing {
        space: 100,
        eol_width: 120,
        exact_width: false,
        wrong_dir_space: None,
        opposite_width: None,
        within: 50,
        wrong_dir_within: None,
        same_mask: false,
        end_prl: None,
        end_to_end: None,
        length: None,
        parallel_edge: None,
        enclose_cut: None,
    };
    f(&mut e);
    tech(0, |r| r[0].eol_spacing.push(e))
}

const LINE: (i32, i32, i32, i32) = (0, 0, 100, 1000);

fn line() -> Shape {
    wire(M1, 1, LINE.0, LINE.1, LINE.2, LINE.3)
}

#[test]
fn the_wrong_direction_space_is_for_the_side_of_a_wire() {
    let t = eol(|e| e.wrong_dir_space = Some(200));
    // `m1` is horizontal: the end of a vertical line is a side, and takes 200.
    let across = [line(), wire(M1, 2, -100, 1150, 300, 1400)];
    assert_eq!(of(&t, &across, Rule::Lef58Eol), [rect(0, 1000, 100, 1150)]);
    let clear = [line(), wire(M1, 2, -100, 1200, 300, 1400)];
    assert_eq!(of(&t, &clear, Rule::Lef58Eol), []);
    // The end of a horizontal line takes the 100.
    let right = [
        wire(M1, 1, 0, 0, 1000, 100),
        wire(M1, 2, 1150, -100, 1400, 300),
    ];
    assert_eq!(of(&t, &right, Rule::Lef58Eol), []);
    let near = [
        wire(M1, 1, 0, 0, 1000, 100),
        wire(M1, 2, 1090, -100, 1400, 300),
    ];
    assert_eq!(of(&t, &near, Rule::Lef58Eol), [rect(1000, 0, 1090, 100)]);
}

#[test]
fn the_end_prl_space_is_for_a_short_run_only() {
    let t = eol(|e| e.end_prl = Some((150, 30)));
    let short = [line(), wire(M1, 2, 80, 1120, 500, 1400)];
    assert_eq!(of(&t, &short, Rule::Lef58Eol), [rect(80, 1000, 100, 1120)]);
    let long = [line(), wire(M1, 2, 40, 1120, 500, 1400)];
    assert_eq!(of(&t, &long, Rule::Lef58Eol), []);
}

#[test]
fn end_to_end_with_an_extension_looks_beside_the_line_end() {
    let t = eol(|e| {
        e.end_to_end = Some(EolEndToEnd {
            space: 150,
            cut_space: None,
            extension: Some((40, None)),
            other_end_width: None,
        });
    });
    let beside = [line(), wire(M1, 2, 170, 1100, 270, 2000)];
    assert_eq!(
        of(&t, &beside, Rule::Lef58Eol),
        [rect(100, 1000, 170, 1100)]
    );
    let clear = [line(), wire(M1, 2, 190, 1100, 290, 2000)];
    assert_eq!(of(&t, &clear, Rule::Lef58Eol), []);
}

#[test]
fn end_to_end_without_an_extension_needs_a_run() {
    let t = eol(|e| {
        e.end_to_end = Some(EolEndToEnd {
            space: 150,
            cut_space: None,
            extension: None,
            other_end_width: None,
        });
    });
    let beside = [line(), wire(M1, 2, 130, 1100, 230, 2000)];
    assert_eq!(of(&t, &beside, Rule::Lef58Eol), []);
}

#[test]
fn the_within_reaches_beside_the_line_end() {
    let t = eol(|_| {});
    let beside = [line(), wire(M1, 2, 130, 1050, 500, 1300)];
    assert_eq!(
        of(&t, &beside, Rule::Lef58Eol),
        [rect(100, 1000, 130, 1050)]
    );
    let clear = [line(), wire(M1, 2, 150, 1050, 500, 1300)];
    assert_eq!(of(&t, &clear, Rule::Lef58Eol), []);
}

#[test]
fn an_end_with_a_concave_corner_is_no_line_end() {
    let t = eol(|_| {});
    // The edge from (200, 500) to (100, 500) is short, but ends at a concave corner.
    let step = [
        wire(M1, 1, 0, 0, 200, 500),
        wire(M1, 1, 0, 500, 100, 900),
        wire(M1, 2, 110, 550, 500, 900),
    ];
    assert_eq!(of(&t, &step, Rule::Lef58Eol), []);
}

#[test]
fn only_a_facing_edge_counts_and_only_an_open_gap() {
    let t = eol(|_| {});
    // The side of the neighbour reaches into the box; its facing edge does not.
    let side = [line(), wire(M1, 2, 130, 500, 500, 1300)];
    assert_eq!(of(&t, &side, Rule::Lef58Eol), []);
    // Metal in the gap hides the edge behind it.
    let filled = [
        line(),
        wire(M1, 2, -100, 1090, 300, 1400),
        wire(M1, 3, 0, 1000, 100, 1090),
    ];
    assert_eq!(of(&t, &filled, Rule::Lef58Eol), []);
}

#[test]
fn a_fixed_line_end_needs_a_routed_part_in_the_box() {
    let t = eol(|_| {});
    // The neighbour's edge is partly routed, but only outside the box.
    let outside = [
        fixed(M1, 1, 0, 0, 100, 1000),
        fixed(M1, 2, -100, 1090, 300, 1400),
        wire(M1, 2, 300, 1090, 900, 1400),
    ];
    assert_eq!(of(&t, &outside, Rule::Lef58Eol), []);
    let inside = [
        fixed(M1, 1, 0, 0, 100, 1000),
        wire(M1, 2, -100, 1090, 900, 1400),
    ];
    assert_eq!(of(&t, &inside, Rule::Lef58Eol), [rect(0, 1000, 100, 1090)]);
}

#[test]
fn the_length_clauses_read_the_sides_of_the_line_end() {
    let gap = |extra: &mut Vec<Shape>| {
        extra.push(wire(M1, 2, -100, 1090, 300, 1400));
    };
    // Both sides are long: a maximum length of 200 lets it pass.
    let mut plain = vec![line()];
    gap(&mut plain);
    let max = eol(|e| e.length = Some(EolLength::Max(200)));
    assert_eq!(of(&max, &plain, Rule::Lef58Eol), []);
    let max_long = eol(|e| e.length = Some(EolLength::Max(1000)));
    assert_eq!(
        of(&max_long, &plain, Rule::Lef58Eol),
        [rect(0, 1000, 100, 1090)]
    );
    // One side of 200, one of 1000.
    let mut flag = vec![line(), wire(M1, 1, 100, 0, 400, 800)];
    gap(&mut flag);
    let one = eol(|e| {
        e.length = Some(EolLength::Min {
            length: 500,
            two_sides: false,
        });
    });
    assert_eq!(of(&one, &flag, Rule::Lef58Eol), [rect(0, 1000, 100, 1090)]);
    let two = eol(|e| {
        e.length = Some(EolLength::Min {
            length: 500,
            two_sides: true,
        });
    });
    assert_eq!(of(&two, &flag, Rule::Lef58Eol), []);
}

#[test]
fn two_parallel_edges_need_metal_on_both_sides() {
    let par = |two_edges| {
        eol(|e| {
            e.parallel_edge = Some(EolParallelEdge {
                subtract_eol_width: false,
                space: 100,
                within: 100,
                prl: None,
                min_length: None,
                two_edges,
                same_metal: false,
                non_eol_corner_only: false,
                parallel_same_mask: false,
            });
        })
    };
    let across = wire(M1, 2, -100, 1090, 300, 1400);
    let right = wire(M1, 3, 150, 500, 400, 1000);
    let left = wire(M1, 4, -300, 500, -50, 1000);
    let one = [line(), across, right];
    assert_eq!(
        of(&par(false), &one, Rule::Lef58Eol),
        [rect(0, 1000, 100, 1090)]
    );
    assert_eq!(of(&par(true), &one, Rule::Lef58Eol), []);
    // A parallel edge runs along the line: metal in the box without one does not count.
    let crossing = [line(), wire(M1, 5, -300, 1020, 150, 1040)];
    assert_eq!(of(&par(false), &crossing, Rule::Lef58Eol), []);
    let both = [line(), across, right, left];
    assert_eq!(
        of(&par(true), &both, Rule::Lef58Eol),
        [rect(0, 1000, 100, 1090)]
    );
}

fn keepout(f: impl FnOnce(&mut EolKeepOut)) -> Tech {
    let mut e = EolKeepOut {
        mask: None,
        eol_width: 120,
        backward: 30,
        side: 20,
        forward: 200,
        except_within: None,
        corner_only: false,
        clauses: craft_db::library::KeepOutClauses::default(),
    };
    f(&mut e);
    tech(0, |r| r[0].eol_keepout.push(e))
}

#[test]
fn the_keep_out_reaches_forward_on_all_four_ends() {
    let t = keepout(|_| {});
    // Up, down, right and left of the line end, 150 away; 210 is outside.
    let cases: [(Shape, Shape, Shape, Rect); 4] = [
        (
            wire(M1, 1, 0, 0, 100, 1000),
            wire(M1, 2, -100, 1150, 300, 1400),
            wire(M1, 2, -100, 1210, 300, 1400),
            rect(0, 1000, 100, 1150),
        ),
        (
            wire(M1, 1, 0, 0, 100, 1000),
            wire(M1, 2, -100, -400, 300, -150),
            wire(M1, 2, -100, -400, 300, -210),
            rect(0, -150, 100, 0),
        ),
        (
            wire(M1, 1, 0, 0, 1000, 100),
            wire(M1, 2, 1150, -100, 1400, 300),
            wire(M1, 2, 1210, -100, 1400, 300),
            rect(1000, 0, 1150, 100),
        ),
        (
            wire(M1, 1, 0, 0, 1000, 100),
            wire(M1, 2, -400, -100, -150, 300),
            wire(M1, 2, -400, -100, -210, 300),
            rect(-150, 0, 0, 100),
        ),
    ];
    for (a, bad, clear, want) in cases {
        assert_eq!(of(&t, &[a, bad], Rule::EolKeepOut), [want]);
        assert_eq!(of(&t, &[a, clear], Rule::EolKeepOut), []);
    }
}

#[test]
fn the_keep_out_is_for_line_ends_and_routed_pairs() {
    let t = keepout(|_| {});
    let wide = [
        wire(M1, 1, 0, 0, 120, 1000),
        wire(M1, 2, -100, 1150, 300, 1400),
    ];
    assert_eq!(of(&t, &wide, Rule::EolKeepOut), []);
    let both_fixed = [
        fixed(M1, 1, 0, 0, 100, 1000),
        fixed(M1, 2, -100, 1150, 300, 1400),
    ];
    assert_eq!(of(&t, &both_fixed, Rule::EolKeepOut), []);
    let one_fixed = [
        fixed(M1, 1, 0, 0, 100, 1000),
        wire(M1, 2, -100, 1150, 300, 1400),
    ];
    assert_eq!(
        of(&t, &one_fixed, Rule::EolKeepOut),
        [rect(0, 1000, 100, 1150)]
    );
}

#[test]
fn except_within_leaves_out_the_side_bands() {
    let t = keepout(|e| e.except_within = Some((50, 100)));
    // The bands are 50 to 100 beside the line end: metal that reaches one passes.
    let in_band = [line(), wire(M1, 2, 0, 1060, 500, 1090)];
    assert_eq!(of(&t, &in_band, Rule::EolKeepOut), []);
    let past_band = [line(), wire(M1, 2, 0, 1120, 140, 1190)];
    assert_eq!(
        of(&t, &past_band, Rule::EolKeepOut),
        [rect(0, 1000, 100, 1120)]
    );
}

#[test]
fn corner_only_looks_at_the_corners_in_the_region() {
    let t = keepout(|e| {
        e.backward = 0;
        e.side = 50;
        e.corner_only = true;
    });
    // The lower left corner is in the region.
    let low = [line(), wire(M1, 2, 120, 1100, 500, 1300)];
    assert_eq!(of(&t, &low, Rule::EolKeepOut), [rect(100, 1000, 120, 1100)]);
    let left = [line(), wire(M1, 2, -30, 1100, 500, 1300)];
    assert_eq!(of(&t, &left, Rule::EolKeepOut), [rect(-30, 1000, 0, 1100)]);
    // The upper right corner is in the region.
    let high = [line(), wire(M1, 2, -400, 700, -20, 1100)];
    assert_eq!(of(&t, &high, Rule::EolKeepOut), [rect(-20, 1000, 0, 1100)]);
    // Crosses the region with no corner in it.
    let across = [line(), wire(M1, 2, -400, 1100, 500, 1150)];
    assert_eq!(of(&t, &across, Rule::EolKeepOut), []);
}

fn corner(only: Option<ConvexOnly>, except: Option<i32>, rows: &[(i32, i32, Option<i32>)]) -> Tech {
    let c = CornerSpacing {
        corner: CornerKind::Convex {
            same_mask: false,
            only,
            except_eol: except.map(|eol_width| ExceptEol {
                eol_width,
                jog_length: None,
                edge_length: None,
                include_l_shape: false,
            }),
        },
        except_same: None,
        rows: rows
            .iter()
            .map(|&(width, spacing, spacing2)| CornerSpacingRow {
                width,
                spacing,
                spacing2,
            })
            .collect(),
    };
    tech(0, |r| r[0].corner_spacing.push(c))
}

#[test]
fn a_rule_with_two_spacings_is_not_applied() {
    let t = corner(None, None, &[(0, 200, Some(300))]);
    let bad = [wire(M1, 1, 0, 0, 300, 300), wire(M1, 2, 350, 400, 700, 700)];
    assert_eq!(of(&t, &bad, Rule::CornerSpacing), []);
}

#[test]
fn corners_that_touch_are_a_short_only() {
    let t = corner(None, None, &[(0, 200, None)]);
    let bad = [wire(M1, 1, 0, 0, 300, 300), wire(M1, 2, 300, 300, 600, 600)];
    assert_eq!(of(&t, &bad, Rule::CornerSpacing), []);
}

#[test]
fn except_eol_skips_a_corner_on_a_line_end_of_either_shape() {
    let t = corner(None, Some(120), &[(0, 200, None)]);
    let narrow = [
        wire(M1, 1, 0, 0, 500, 500),
        wire(M1, 2, 550, 550, 650, 1500),
    ];
    assert_eq!(of(&t, &narrow, Rule::CornerSpacing), []);
    let wide = [
        wire(M1, 1, 0, 0, 500, 500),
        wire(M1, 2, 550, 550, 1050, 1500),
    ];
    assert_eq!(
        of(&t, &wide, Rule::CornerSpacing),
        [rect(500, 500, 550, 550)]
    );
}

#[test]
fn the_row_of_a_corner_is_the_last_narrower_than_its_rectangle() {
    let t = corner(None, None, &[(0, 100, None), (200, 300, None)]);
    let wide = [
        wire(M1, 1, 0, 0, 500, 500),
        wire(M1, 2, 750, 500, 1250, 1000),
    ];
    assert_eq!(
        of(&t, &wide, Rule::CornerSpacing),
        [rect(500, 500, 750, 500)]
    );
}

#[test]
fn a_rectangle_not_wider_than_the_first_width_has_no_corner_row() {
    let t = corner(None, None, &[(100, 200, None), (400, 300, None)]);
    // The left wire is `w` wide, the right one is narrower than the first row in both layouts, so
    // only the corner of the left one can have a row.
    let pair = |w: i32| {
        [
            wire(M1, 1, 0, 0, 500, w),
            wire(M1, 2, 600, w + 50, 1100, w + 130),
        ]
    };
    assert_eq!(of(&t, &pair(100), Rule::CornerSpacing), []);
    assert_eq!(
        of(&t, &pair(101), Rule::CornerSpacing),
        [rect(500, 101, 600, 151)]
    );
}

#[test]
fn corner_to_corner_measures_the_diagonal() {
    let plain = corner(None, None, &[(0, 200, None)]);
    let diag = corner(Some(ConvexOnly::CornerToCorner), None, &[(0, 200, None)]);
    let pair = [wire(M1, 1, 0, 0, 300, 300), wire(M1, 2, 450, 450, 800, 800)];
    assert_eq!(
        of(&plain, &pair, Rule::CornerSpacing),
        [rect(300, 300, 450, 450)]
    );
    assert_eq!(of(&diag, &pair, Rule::CornerSpacing), []);
}

#[test]
fn a_concave_corner_in_fixed_metal_is_not_rect_only() {
    let t = tech(0, |r| {
        r[0].rect_only = Some(RectOnly {
            except_non_core_pins: false,
        });
    });
    let far = [
        fixed(M1, 1, 0, 0, 1000, 100),
        fixed(M1, 1, 0, 100, 100, 1000),
        wire(M1, 1, 1000, 0, 2000, 100),
    ];
    assert_eq!(of(&t, &far, Rule::RectOnly), []);
}

fn min_cut(width: i32, from: Option<EnclosureSide>, length: Option<(i32, i32)>) -> Tech {
    tech(0, |r| {
        r[2].minimum_cut.push(MinimumCut {
            cuts: 2,
            width,
            within: None,
            from,
            length,
        });
    })
}

#[test]
fn a_minimum_cut_rule_holds_from_its_width_on_its_side() {
    let cut = wire(V1, 1, 0, 0, 100, 100);
    let metal = wire(M2, 1, -100, -100, 200, 200);
    let bad = [cut, metal];
    let want = [rect(0, 0, 100, 100)];
    assert_eq!(of(&min_cut(300, None, None), &bad, Rule::MinimumCut), want);
    assert_eq!(of(&min_cut(301, None, None), &bad, Rule::MinimumCut), []);
    // The cut is below `m2`.
    assert_eq!(
        of(
            &min_cut(300, Some(EnclosureSide::Below), None),
            &bad,
            Rule::MinimumCut
        ),
        want
    );
    assert_eq!(
        of(
            &min_cut(300, Some(EnclosureSide::Above), None),
            &bad,
            Rule::MinimumCut
        ),
        []
    );
}

#[test]
fn a_minimum_cut_rule_reads_the_cuts_of_its_owner_in_the_routed_scope() {
    let t = min_cut(300, None, None);
    let other = [
        wire(V1, 2, 0, 0, 100, 100),
        wire(M2, 1, -100, -100, 200, 200),
    ];
    assert_eq!(of(&t, &other, Rule::MinimumCut), []);
    let both_fixed = [
        fixed(V1, 1, 0, 0, 100, 100),
        fixed(M2, 1, -100, -100, 200, 200),
    ];
    assert_eq!(of(&t, &both_fixed, Rule::MinimumCut), []);
}

#[test]
fn a_minimum_cut_length_is_for_a_cut_off_the_wide_metal() {
    let t = min_cut(300, None, Some((800, 200)));
    let stub = wire(M2, 1, 0, 1000, 100, 1500);
    let cut = wire(V1, 1, 0, 1100, 100, 1200);
    let bad = [wire(M2, 1, 0, 0, 300, 1000), stub, cut];
    assert_eq!(of(&t, &bad, Rule::MinimumCut), [rect(0, 1000, 100, 1100)]);
    // The wide metal is too short.
    let short = [wire(M2, 1, 0, 400, 300, 1000), stub, cut];
    assert_eq!(of(&t, &short, Rule::MinimumCut), []);
    // The cut is on the wide metal.
    let held = [wire(M2, 1, 0, 0, 300, 1000), wire(V1, 1, 0, 800, 100, 900)];
    assert_eq!(of(&t, &held, Rule::MinimumCut), []);
    // The cut's metal does not reach the wide metal.
    let apart = [
        wire(M2, 1, 0, 0, 300, 1000),
        wire(M2, 1, 0, 1050, 100, 1500),
        cut,
    ];
    assert_eq!(of(&t, &apart, Rule::MinimumCut), []);
}

fn class(name: &str, width: i32, length: Option<i32>) -> CutClass {
    CutClass {
        name: name.to_owned(),
        width,
        length,
        cuts: None,
    }
}

fn cref(class: u32, edge: Option<CutEdge>) -> CutClassRef {
    CutClassRef { class, edge }
}

fn table(default: Option<i32>, entry: (Option<i32>, Option<i32>)) -> CutSpacingTable {
    CutSpacingTable {
        same_mask: false,
        default,
        same: None,
        layer: None,
        center_to_center: Vec::new(),
        center_and_edge: None,
        prl: None,
        cols: vec![cref(0, None)],
        rows: vec![cref(0, None)],
        entries: vec![CutTableEntry {
            spacing1: entry.0,
            spacing2: entry.1,
        }],
    }
}

fn with_cuts(classes: Vec<CutClass>, tables: Vec<CutSpacingTable>) -> Tech {
    tech(0, |r: &mut [LayerRules]| {
        r[1].cut_classes = classes;
        r[1].cut_spacing_tables = tables;
    })
}

fn cut(net: u32, x0: i32, y0: i32, x1: i32, y1: i32) -> Shape {
    wire(V1, net, x0, y0, x1, y1)
}

#[test]
fn a_cut_of_no_class_takes_the_default() {
    let t = with_cuts(
        vec![class("a", 100, None)],
        vec![table(Some(0), (Some(150), Some(150)))],
    );
    let long = [cut(1, 0, 0, 100, 200), cut(2, 220, 0, 320, 200)];
    assert_eq!(of(&t, &long, Rule::CutClassSpacing), []);
    let square = [cut(1, 0, 0, 100, 100), cut(2, 220, 0, 320, 100)];
    assert_eq!(
        of(&t, &square, Rule::CutClassSpacing),
        [rect(100, 0, 220, 100)]
    );
}

#[test]
fn the_end_and_side_columns_follow_the_direction_of_the_pair() {
    let mut t = table(Some(0), (None, None));
    t.cols = vec![cref(0, Some(CutEdge::Side)), cref(0, Some(CutEdge::End))];
    t.rows = t.cols.clone();
    let e = |s| CutTableEntry {
        spacing1: Some(s),
        spacing2: Some(s),
    };
    t.entries = vec![e(300), e(0), e(0), e(120)];
    let t = with_cuts(vec![class("a", 100, Some(200))], vec![t]);
    // Stacked long cuts face with their ends.
    let ends = [cut(1, 0, 0, 100, 200), cut(2, 0, 400, 100, 600)];
    assert_eq!(of(&t, &ends, Rule::CutClassSpacing), []);
    let near_ends = [cut(1, 0, 0, 100, 200), cut(2, 0, 300, 100, 500)];
    assert_eq!(
        of(&t, &near_ends, Rule::CutClassSpacing),
        [rect(0, 200, 100, 300)]
    );
    // Beside each other they face with their sides.
    let sides = [cut(1, 0, 0, 100, 200), cut(2, 300, 0, 400, 200)];
    assert_eq!(
        of(&t, &sides, Rule::CutClassSpacing),
        [rect(100, 0, 300, 200)]
    );
}

#[test]
fn the_second_spacing_is_for_a_parallel_run() {
    let prl = |v: i32, pair: Option<i32>| {
        let mut t = table(Some(0), (Some(100), Some(300)));
        t.prl = Some(CutTablePrl {
            prl: v,
            horizontal: None,
            max_xy: false,
            pairs: pair
                .map(|p| (cref(0, None), cref(0, None), p))
                .into_iter()
                .collect(),
        });
        with_cuts(vec![class("a", 100, None)], vec![t])
    };
    // A run of 100 over the 50 of the table: 300 is needed.
    let run = [cut(1, 0, 0, 100, 100), cut(2, 200, 0, 300, 100)];
    assert_eq!(
        of(&prl(50, None), &run, Rule::CutClassSpacing),
        [rect(100, 0, 200, 100)]
    );
    // A run of exactly 50 is no run, and the 100 holds.
    let edge = [cut(1, 0, 0, 100, 100), cut(2, 200, 50, 300, 150)];
    assert_eq!(of(&prl(50, None), &edge, Rule::CutClassSpacing), []);
    // No run at all.
    let apart = [cut(1, 0, 0, 100, 100), cut(2, 200, 200, 300, 300)];
    assert_eq!(of(&prl(50, None), &apart, Rule::CutClassSpacing), []);
    // A class pair with its own run of 200.
    assert_eq!(of(&prl(50, Some(200)), &run, Rule::CutClassSpacing), []);
}

#[test]
fn center_to_center_measures_between_the_centres() {
    let mut c = table(Some(0), (Some(200), Some(200)));
    let pair = [cut(1, 0, 0, 100, 100), cut(2, 250, 0, 350, 100)];
    let edge = with_cuts(vec![class("a", 100, None)], vec![c.clone()]);
    assert_eq!(
        of(&edge, &pair, Rule::CutClassSpacing),
        [rect(100, 0, 250, 100)]
    );
    c.center_to_center = vec![(cref(0, None), cref(0, None))];
    let centre = with_cuts(vec![class("a", 100, None)], vec![c]);
    assert_eq!(of(&centre, &pair, Rule::CutClassSpacing), []);
}

#[test]
fn a_same_net_table_is_for_one_net_and_replaces_the_general_one() {
    let mut net = table(Some(100), (None, None));
    net.same = Some(CutSameKind::Net);
    let only = with_cuts(vec![class("a", 100, None)], vec![net.clone()]);
    let two = [cut(1, 0, 0, 100, 100), cut(2, 180, 0, 280, 100)];
    assert_eq!(of(&only, &two, Rule::CutClassSpacing), []);
    let one = [cut(1, 0, 0, 100, 100), cut(1, 180, 0, 280, 100)];
    assert_eq!(
        of(&only, &one, Rule::CutClassSpacing),
        [rect(100, 0, 180, 100)]
    );
    // The general 150 does not hold within one net: 120 passes the net's 100.
    let both = with_cuts(
        vec![class("a", 100, None)],
        vec![table(Some(150), (None, None)), net],
    );
    let gap = [cut(1, 0, 0, 100, 100), cut(1, 220, 0, 320, 100)];
    assert_eq!(of(&both, &gap, Rule::CutClassSpacing), []);
}

#[test]
fn a_same_metal_table_needs_the_cuts_on_one_rectangle_below() {
    let mut m = table(Some(150), (None, None));
    m.same = Some(CutSameKind::Metal);
    let t = with_cuts(vec![class("a", 100, None)], vec![m]);
    let cuts = [cut(1, 0, 0, 100, 100), cut(1, 220, 0, 320, 100)];
    let apart = [cuts[0], cuts[1]];
    assert_eq!(of(&t, &apart, Rule::CutClassSpacing), []);
    let on_metal = [cuts[0], cuts[1], wire(M1, 1, -50, -50, 400, 150)];
    assert_eq!(
        of(&t, &on_metal, Rule::CutClassSpacing),
        [rect(100, 0, 220, 100)]
    );
}

fn enclosed(rules: Vec<CutEnclosure>, c: Vec<CutClass>) -> Tech {
    tech(0, |r| {
        r[1].cut_classes = c;
        r[1].cut_enclosure = rules;
    })
}

fn end_side(class: u32, side: EnclosureSide, end: i32, s: i32, width: Option<i32>) -> CutEnclosure {
    CutEnclosure {
        cut_class: Some(class),
        side: Some(side),
        kind: CutEnclosureKind::EndSide { end, side: s },
        width: width.map(|width| CutEnclosureWidth {
            width,
            except_extra_cut: None,
            prl: None,
        }),
    }
}

#[test]
fn an_enclosure_rule_is_for_its_class_and_side() {
    let a = || class("a", 100, None);
    let b = || class("b", 200, None);
    let via = wire(V1, 1, 0, 0, 100, 100);
    let thin = wire(M2, 1, 0, 0, 100, 100);
    let t = enclosed(
        vec![end_side(1, EnclosureSide::Above, 50, 50, None)],
        vec![a(), b()],
    );
    assert_eq!(of(&t, &[via, thin], Rule::CutClassEnclosure), []);
    let below = enclosed(
        vec![end_side(0, EnclosureSide::Below, 50, 50, None)],
        vec![a(), b()],
    );
    assert_eq!(of(&below, &[via, thin], Rule::CutClassEnclosure), []);
    let above = enclosed(
        vec![end_side(0, EnclosureSide::Above, 50, 50, None)],
        vec![a(), b()],
    );
    assert_eq!(
        of(&above, &[via, thin], Rule::CutClassEnclosure),
        [rect(0, 0, 100, 100)]
    );
}

#[test]
fn the_end_of_a_long_cut_is_along_its_length() {
    let t = enclosed(
        vec![end_side(0, EnclosureSide::Above, 50, 0, None)],
        vec![class("a", 100, Some(200))],
    );
    let via = wire(V1, 1, 0, 0, 200, 100);
    let along = wire(M2, 1, -50, 0, 250, 100);
    assert_eq!(of(&t, &[via, along], Rule::CutClassEnclosure), []);
    let across = wire(M2, 1, 0, -50, 200, 150);
    assert_eq!(
        of(&t, &[via, across], Rule::CutClassEnclosure),
        [rect(0, 0, 200, 100)]
    );
}

#[test]
fn the_rules_of_the_widest_width_at_most_the_metal_decide() {
    let t = enclosed(
        vec![
            end_side(0, EnclosureSide::Above, 40, 40, None),
            end_side(0, EnclosureSide::Above, 10, 10, Some(250)),
        ],
        vec![class("a", 100, None)],
    );
    let via = wire(V1, 1, 0, 0, 100, 100);
    // Thin metal with an overhang of 10: the rule of 40 is the only one that applies.
    let thin = wire(M2, 1, -10, -10, 110, 110);
    assert_eq!(
        of(&t, &[via, thin], Rule::CutClassEnclosure),
        [rect(0, 0, 100, 100)]
    );
    // Wide metal with an overhang of 10: only the rule of 10 applies.
    let wide = wire(M2, 1, -10, -10, 290, 290);
    assert_eq!(of(&t, &[via, wide], Rule::CutClassEnclosure), []);
}

#[test]
fn the_widest_rectangle_of_the_metal_is_the_one_measured() {
    let t = enclosed(
        vec![
            end_side(0, EnclosureSide::Above, 0, 0, None),
            end_side(0, EnclosureSide::Above, 100, 100, Some(250)),
        ],
        vec![class("a", 100, None)],
    );
    let via = wire(V1, 1, 0, 0, 100, 100);
    // A wide rectangle and a thin one cross at the cut.
    let wide = wire(M2, 1, -20, -20, 280, 280);
    let thin = wire(M2, 1, 0, -1000, 100, 1000);
    assert_eq!(
        of(&t, &[via, wide, thin], Rule::CutClassEnclosure),
        [rect(0, 0, 100, 100)]
    );
}

#[test]
fn another_rectangle_that_holds_the_cut_can_satisfy_the_rule() {
    let t = enclosed(
        vec![end_side(0, EnclosureSide::Above, 50, 10, None)],
        vec![class("a", 100, None)],
    );
    let via = wire(V1, 1, 0, 0, 100, 100);
    // The widest rectangle has an end overhang of 20 and fails; the one across it has 60.
    let widest = wire(M2, 1, -60, -20, 160, 130);
    let across = wire(M2, 1, -20, -60, 120, 200);
    assert_eq!(of(&t, &[via, widest, across], Rule::CutClassEnclosure), []);
    // With the second one too short in the end direction both fail.
    let short = wire(M2, 1, -20, -40, 120, 200);
    assert_eq!(
        of(&t, &[via, widest, short], Rule::CutClassEnclosure),
        [rect(0, 0, 100, 100)]
    );
}

#[test]
fn a_rule_of_a_width_above_the_metal_does_not_apply() {
    let t = enclosed(
        vec![end_side(0, EnclosureSide::Above, 80, 80, Some(200))],
        vec![class("a", 100, None)],
    );
    let via = wire(V1, 1, 0, 0, 100, 100);
    let metal = wire(M2, 1, -20, -20, 120, 120);
    assert_eq!(of(&t, &[via, metal], Rule::CutClassEnclosure), []);
}

#[test]
fn a_plain_enclosure_holds_in_either_order() {
    let t = enclosed(
        vec![CutEnclosure {
            cut_class: Some(0),
            side: Some(EnclosureSide::Above),
            kind: CutEnclosureKind::Plain {
                overhang1: 50,
                overhang2: 0,
            },
            width: None,
        }],
        vec![class("a", 100, None)],
    );
    let via = wire(V1, 1, 0, 0, 100, 100);
    let x = wire(M2, 1, -50, 0, 150, 100);
    let y = wire(M2, 1, 0, -50, 100, 150);
    assert_eq!(of(&t, &[via, x], Rule::CutClassEnclosure), []);
    assert_eq!(of(&t, &[via, y], Rule::CutClassEnclosure), []);
    let short = wire(M2, 1, -40, -40, 140, 140);
    assert_eq!(
        of(&t, &[via, short], Rule::CutClassEnclosure),
        [rect(0, 0, 100, 100)]
    );
}

#[test]
fn the_tech_tests_two_cuts_of_one_owner_with_the_checkers_table() {
    let t = with_cuts(
        vec![class("a", 100, None)],
        vec![table(Some(0), (Some(150), Some(150)))],
    );
    let a = rect(0, 0, 100, 100);
    assert!(t.cut_pair_violates(1, a, rect(220, 0, 320, 100)));
    assert!(!t.cut_pair_violates(1, a, rect(250, 0, 350, 100)));
    // Cuts that touch are a short, not a spacing.
    assert!(!t.cut_pair_violates(1, a, rect(50, 0, 150, 100)));
    // The checker answers the same for one owner.
    let shapes = [cut(1, 0, 0, 100, 100), cut(1, 220, 0, 320, 100)];
    assert_eq!(
        of(&t, &shapes, Rule::CutClassSpacing),
        [rect(100, 0, 220, 100)]
    );
    assert_eq!(t.cut_table_reach(1), 150);
    assert_eq!(t.cut_reach(1), 150);
}

#[test]
fn two_cuts_of_one_net_clash_as_the_checker_says() {
    let tabled = with_cuts(
        vec![class("a", 100, None)],
        vec![table(Some(0), (Some(150), Some(150)))],
    );
    let a = rect(0, 0, 100, 100);
    for gap in [50, 149, 150, 151] {
        let b = rect(100 + gap, 0, 200 + gap, 100);
        let found = check(
            &tabled,
            &[cut(1, 0, 0, 100, 100), cut(1, b.lo.x, 0, b.hi.x, 100)],
        );
        assert_eq!(
            tabled.own_cuts_clash(1, a, b),
            !found.is_empty(),
            "gap {gap}"
        );
        assert_eq!(found.is_empty(), gap >= 150, "gap {gap}");
    }
    assert_eq!(tabled.own_cut_reach(1), 150);
    // A cut on the other in part is a short, an equal one is the same cut.
    assert!(tabled.own_cuts_clash(1, a, rect(50, 0, 150, 100)));
    assert!(!tabled.own_cuts_clash(1, a, a));
}
