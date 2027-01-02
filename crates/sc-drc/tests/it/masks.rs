//! Layers with two masks: every rule with a mask condition has two layouts that differ only in
//! a mask, one legal and one not. Invented values.

use std::collections::BTreeSet;
use std::num::NonZeroU8;

use craft_core::geom::{Point, Rect};
use craft_core::id::LayerId;
use craft_db::library::{
    AdjacentCuts, AdjacentEnclosure, AreaRule, ConvexOnly, CornerKind, CornerSpacing,
    CornerSpacingRow, CutClass, CutClassRef, CutSpacingTable, CutTableEntry, CutTableLayer,
    EolEnclosure, EolEnclosureNeed, EolKeepOut, EolParallelEdge, EolSpacing, KeepOutClauses,
    KeepOutLineEnd, KeepOutMask, Layer, LayerRules, LineEndGap, RightWayOnGridOnly,
    RoutingSpacingTable, RoutingTableKind, Spacing, SpacingRule, SpanLengthRow, SpanLengthTable,
    TwoWidthsRow,
};
use craft_db::tracks::{TrackMask, TrackPattern};
use craft_kernel::Job;
use sc_drc::right_way::Wire;
use sc_drc::rules::{Axis, SpacingPair};
use sc_drc::shape::rect;
use sc_drc::{Class, Engine, OnGrid, Owner, Partition, Rule, Scope, Shape, Store, Tech, Violation};

use crate::common::{layers, wire};

const M1: u16 = 0;
const V1: u16 = 1;
const M2: u16 = 2;

fn two_masks() -> Vec<Layer> {
    let mut l = layers();
    for x in &mut l {
        x.masks = Some(2);
    }
    l
}

fn rules(f: impl FnOnce(&mut [LayerRules])) -> Vec<LayerRules> {
    let mut r = vec![LayerRules::default(); 3];
    f(&mut r);
    r
}

/// The technology of the two-mask layers with the rules `f` sets; it must check every one of
/// them, so it has no note.
fn tech(f: impl FnOnce(&mut [LayerRules])) -> Tech {
    let (t, notes) = Tech::new(&two_masks(), &rules(f), 1000, 0);
    assert_eq!(notes, [], "a rule is not checked");
    t
}

/// The shape `s` of mask `mask`; 0 for none.
fn of(mask: u8, mut s: Shape) -> Shape {
    s.mask = NonZeroU8::new(mask);
    s
}

fn m1(mask: u8, net: u32, x0: i32, y0: i32, x1: i32, y1: i32) -> Shape {
    of(mask, wire(M1, net, x0, y0, x1, y1))
}

fn all(t: &Tech, shapes: &[Shape]) -> Vec<Violation> {
    let (e, _) = Engine::build(t.clone(), shapes.to_vec(), Scope::Routed).unwrap();
    sc_drc::check_full(&e, Partition::Adaptive).unwrap()
}

/// The markers of the violations of `rule`.
fn found(t: &Tech, shapes: &[Shape], rule: Rule) -> Vec<Rect> {
    all(t, shapes)
        .into_iter()
        .filter(|v| v.rule == rule)
        .map(|v| v.rect)
        .collect()
}

// --- A shape without a mask ---------------------------------------------------------------

#[test]
fn a_shape_without_a_mask_is_a_violation_of_its_own_code() {
    let t = tech(|_| {});
    let legal = [m1(1, 1, 0, 0, 1000, 100)];
    assert_eq!(all(&t, &legal), []);
    let bad = [m1(0, 1, 0, 0, 1000, 100)];
    let v = all(&t, &bad);
    assert_eq!(v.len(), 1);
    assert_eq!(v[0].rule, Rule::NoMask);
    assert_eq!(v[0].rule.code().as_str(), "DRC0025");
    assert_eq!((v[0].layer, v[0].rect), (M1, rect(0, 0, 1000, 100)));
    assert_eq!(v[0].owners, [Some(Owner::Net(1)), None]);
    // A cut too.
    let cut = [of(0, wire(V1, 1, 0, 0, 100, 100))];
    assert_eq!(found(&t, &cut, Rule::NoMask), [rect(0, 0, 100, 100)]);
    // A layer with one mask asks for none, and neither does a router's technology.
    let one = Tech::new(&layers(), &rules(|_| {}), 1000, 0).0;
    assert_eq!(all(&one, &bad), []);
    let router = Tech::ignoring_masks(&two_masks(), &rules(|_| {}), 1000, 0).0;
    assert_eq!(all(&router, &bad), []);
}

#[test]
fn keep_outs_shapes_out_of_scope_and_unrecorded_pins_ask_for_no_mask() {
    let mut t = tech(|_| {});
    let shape = |owner, class, layer, r: Rect| Shape {
        layer,
        owner,
        rect: r,
        class,
        mask: None,
    };
    let blockage = shape(Owner::Blockage(0), Class::Fixed, M1, rect(0, 0, 500, 100));
    // An obstruction of the cut layer that is not of the cut size blocks it and is no metal.
    let block = shape(
        Owner::Obstruction(0),
        Class::Fixed,
        V1,
        rect(0, 300, 700, 900),
    );
    let cut = shape(
        Owner::Obstruction(1),
        Class::Fixed,
        V1,
        rect(2000, 0, 2100, 100),
    );
    let pin = shape(Owner::Net(1), Class::Fixed, M1, rect(3000, 0, 3500, 100));
    let s = [blockage, block, cut, pin];
    let check = |t: &Tech, scope| {
        let (e, _) = Engine::build(t.clone(), s.to_vec(), scope).unwrap();
        sc_drc::check_full(&e, Partition::Adaptive)
            .unwrap()
            .into_iter()
            .filter(|v| v.rule == Rule::NoMask)
            .map(|v| v.rect)
            .collect::<Vec<_>>()
    };
    assert_eq!(check(&t, Scope::Routed), []);
    assert_eq!(check(&t, Scope::All), [pin.rect, cut.rect]);
    t.mask_unrecorded = BTreeSet::from([(M1, pin.rect)]);
    assert_eq!(check(&t, Scope::All), [cut.rect]);
}

#[test]
fn touching_shapes_of_one_net_may_differ_in_mask() {
    let t = tech(|_| {});
    let stitched = [m1(1, 1, 0, 0, 500, 100), m1(2, 1, 400, 0, 900, 100)];
    assert_eq!(all(&t, &stitched), []);
    let abutting = [m1(1, 1, 0, 0, 500, 100), m1(2, 1, 500, 0, 900, 100)];
    assert_eq!(all(&t, &abutting), []);
}

// --- Spacing tables -----------------------------------------------------------------------

/// `SPACING 100` with the table `t` on `m1`.
fn with_table(t: RoutingTableKind, same_mask: bool) -> Tech {
    tech(|r| {
        r[0].spacing.push(Spacing {
            min: 100,
            rule: SpacingRule::Plain,
        });
        r[0].routing_spacing_tables.push(RoutingSpacingTable {
            wrong_direction: false,
            same_mask,
            except_eol: None,
            kind: t,
        });
    })
}

fn prl_300() -> RoutingTableKind {
    RoutingTableKind::ParallelRunLength {
        lengths: vec![0],
        widths: vec![0],
        spacing: vec![300],
        except_within: vec![None],
    }
}

fn two_widths_300(mask: Option<u32>) -> RoutingTableKind {
    RoutingTableKind::TwoWidths {
        mask,
        rows: vec![TwoWidthsRow {
            width: 0,
            prl: None,
            spacing: vec![300],
        }],
    }
}

fn span_300() -> RoutingTableKind {
    RoutingTableKind::DirectionalSpanLength(SpanLengthTable {
        exact_span_lengths: Vec::new(),
        prl: vec![0],
        rows: vec![SpanLengthRow {
            span_length: 0,
            allowance: None,
            exact_self: None,
            eol: None,
            spacing: vec![300],
        }],
    })
}

/// Two squares of the masks `a` and `b`, `gap` apart along y (a span length table without
/// `WRONGDIRECTION` on a horizontal layer is for gaps along y).
fn squares(a: u8, b: u8, gap: i32) -> [Shape; 2] {
    [
        m1(a, 1, 0, 0, 400, 400),
        m1(b, 2, 0, 400 + gap, 400, 800 + gap),
    ]
}

fn spaced(t: &Tech, s: &[Shape]) -> bool {
    !found(t, s, Rule::MetalSpacing).is_empty()
}

#[test]
fn a_same_mask_table_asks_its_spacing_of_one_mask_only() {
    for (name, t) in [
        ("PARALLELRUNLENGTH", with_table(prl_300(), true)),
        ("TWOWIDTHS", with_table(two_widths_300(None), true)),
        ("DIRECTIONALSPANLENGTH", with_table(span_300(), true)),
    ] {
        assert!(spaced(&t, &squares(1, 1, 299)), "{name}");
        assert!(spaced(&t, &squares(2, 2, 299)), "{name}");
        assert!(!spaced(&t, &squares(1, 2, 299)), "{name}");
        assert!(!spaced(&t, &squares(1, 1, 300)), "{name}");
        // A missing mask is not guessed.
        assert!(!spaced(&t, &squares(1, 0, 299)), "{name}");
        assert!(!spaced(&t, &squares(0, 0, 299)), "{name}");
        // The plain spacing holds between any two masks.
        assert!(spaced(&t, &squares(1, 2, 99)), "{name}");
    }
}

#[test]
fn a_table_of_one_mask_number_holds_between_shapes_of_it() {
    let t = with_table(two_widths_300(Some(2)), false);
    // The query asks for the table only when both shapes are of the mask.
    let asked = |a: u8, b: u8| {
        let q = SpacingPair {
            mask: [NonZeroU8::new(a), NonZeroU8::new(b)],
            ..SpacingPair::unknown(Axis::Y, 400, 400)
        };
        t.spacing(0, &q).largest()
    };
    assert_eq!(asked(2, 2), 300);
    assert_eq!([asked(2, 1), asked(1, 2), asked(2, 0)], [100; 3]);
    assert!(spaced(&t, &squares(2, 2, 299)));
    assert!(!spaced(&t, &squares(1, 1, 299)));
    assert!(!spaced(&t, &squares(2, 1, 299)));
}

#[test]
fn the_parts_of_a_stitched_polygon_are_checked_by_mask() {
    let t = with_table(prl_300(), true);
    // A U of one net: two bars 200 apart and a bridge at the left.
    let u = |upper: u8| {
        [
            m1(1, 1, 0, 0, 1000, 100),
            m1(2, 1, 0, 0, 100, 400),
            m1(upper, 1, 0, 300, 1000, 400),
        ]
    };
    assert_eq!(
        found(&t, &u(1), Rule::MetalSpacing),
        [rect(0, 100, 1000, 300)]
    );
    assert_eq!(found(&t, &u(2), Rule::MetalSpacing), []);
    // Two bars of one mask joined through the other mask, and no edge of the polygon between
    // them: the gap is filled by metal of mask 2.
    let filled = |upper: u8| {
        [
            m1(1, 1, 0, 0, 1000, 100),
            m1(2, 1, 0, 100, 1000, 300),
            m1(upper, 1, 0, 300, 1000, 400),
        ]
    };
    assert_eq!(
        found(&t, &filled(1), Rule::MetalSpacing),
        [rect(0, 100, 1000, 300)]
    );
    assert_eq!(found(&t, &filled(2), Rule::MetalSpacing), []);
}

// --- Cut tables ---------------------------------------------------------------------------

fn cref() -> CutClassRef {
    CutClassRef {
        class: 0,
        edge: None,
    }
}

fn cut_table(same_mask: bool, spacing: i32) -> CutSpacingTable {
    CutSpacingTable {
        default: None,
        same: None,
        same_mask,
        layer: None,
        center_to_center: Vec::new(),
        center_and_edge: None,
        prl: None,
        cols: vec![cref()],
        rows: vec![cref()],
        entries: vec![CutTableEntry {
            spacing1: Some(spacing),
            spacing2: Some(spacing),
        }],
    }
}

fn square_class() -> CutClass {
    CutClass {
        name: "sq".to_owned(),
        width: 100,
        length: None,
        cuts: None,
    }
}

fn cut(mask: u8, net: u32, x: i32) -> Shape {
    of(mask, wire(V1, net, x, 0, x + 100, 100))
}

#[test]
fn a_same_mask_cut_table_takes_the_place_of_the_other_for_one_mask() {
    let t = |same: i32, other: i32| {
        tech(|r| {
            r[1].cut_classes.push(square_class());
            r[1].cut_spacing_tables = vec![cut_table(true, same), cut_table(false, other)];
        })
    };
    let pair = |b: u8, gap: i32| [cut(1, 1, 0), cut(b, 2, 100 + gap)];
    let bad = |t: &Tech, s: &[Shape]| !found(t, s, Rule::CutClassSpacing).is_empty();
    let t1 = t(300, 100);
    assert!(bad(&t1, &pair(1, 200)));
    assert!(!bad(&t1, &pair(2, 200)));
    assert!(!bad(&t1, &pair(0, 200)));
    // The table without `SAMEMASK` is the one of two masks, also where it is the larger.
    let t2 = t(100, 300);
    assert!(!bad(&t2, &pair(1, 200)));
    assert!(bad(&t2, &pair(2, 200)));
}

/// `m1`, a lower cut layer, an upper cut layer and `m2`; the upper one has the `LAYER` table.
fn cut_layers(table: CutSpacingTable) -> Tech {
    let mut l = two_masks();
    let mut upper = l[1].clone();
    "v2".clone_into(&mut upper.name);
    l.insert(2, upper);
    let mut r = vec![LayerRules::default(); 4];
    r[1].cut_classes.push(square_class());
    r[2].cut_classes.push(square_class());
    r[2].cut_spacing_tables = vec![table];
    let (t, notes) = Tech::new(&l, &r, 1000, 0);
    assert_eq!(notes, []);
    t
}

#[test]
fn a_same_mask_table_between_two_cut_layers() {
    let mut table = cut_table(true, 300);
    table.layer = Some(CutTableLayer {
        layer: LayerId::new(1),
        no_stack: false,
        non_zero_enclosure: false,
        except_enclosure: None,
    });
    let t = cut_layers(table);
    let pair = |m: u8| [cut(1, 1, 0), of(m, wire(2, 2, 300, 0, 400, 100))];
    assert_eq!(
        found(&t, &pair(1), Rule::CutLayerSpacing),
        [rect(100, 0, 300, 100)]
    );
    assert_eq!(found(&t, &pair(2), Rule::CutLayerSpacing), []);
}

// --- End of line and corners --------------------------------------------------------------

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
    tech(|r| r[0].eol_spacing.push(e))
}

#[test]
fn a_same_mask_end_of_line_rule_asks_metal_of_the_mask_of_the_line_end() {
    let t = eol(|e| e.same_mask = true);
    let pair = |m: u8| [m1(1, 1, 0, 0, 100, 1000), m1(m, 2, -100, 1090, 300, 1400)];
    assert_eq!(
        found(&t, &pair(1), Rule::Lef58Eol),
        [rect(0, 1000, 100, 1090)]
    );
    assert_eq!(found(&t, &pair(2), Rule::Lef58Eol), []);
    assert_eq!(found(&t, &pair(0), Rule::Lef58Eol), []);
}

#[test]
fn a_parallel_edge_of_the_same_mask() {
    let t = eol(|e| {
        e.parallel_edge = Some(EolParallelEdge {
            subtract_eol_width: false,
            space: 100,
            within: 100,
            prl: None,
            min_length: None,
            two_edges: false,
            same_metal: false,
            non_eol_corner_only: false,
            parallel_same_mask: true,
        });
    });
    let pair = |beside: u8| {
        [
            m1(1, 1, 0, 0, 100, 1000),
            m1(2, 2, -100, 1090, 300, 1400),
            m1(beside, 3, 150, 500, 400, 1000),
        ]
    };
    assert_eq!(
        found(&t, &pair(1), Rule::Lef58Eol),
        [rect(0, 1000, 100, 1090)]
    );
    assert_eq!(found(&t, &pair(2), Rule::Lef58Eol), []);
}

#[test]
fn a_same_mask_corner_rule() {
    let t = tech(|r| {
        r[0].corner_spacing.push(CornerSpacing {
            corner: CornerKind::Convex {
                same_mask: true,
                only: None::<ConvexOnly>,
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
    let pair = |m: u8| [m1(1, 1, 0, 0, 300, 300), m1(m, 2, 450, 450, 800, 800)];
    assert_eq!(
        found(&t, &pair(1), Rule::CornerSpacing),
        [rect(300, 300, 450, 450)]
    );
    assert_eq!(found(&t, &pair(2), Rule::CornerSpacing), []);
}

// --- Keep-out -----------------------------------------------------------------------------

fn keepout(corner_only: bool, mask: KeepOutMask) -> Tech {
    tech(|r| {
        r[0].eol_keepout.push(EolKeepOut {
            eol_width: 120,
            backward: 30,
            side: 80,
            forward: 200,
            except_within: None,
            corner_only,
            mask: Some(mask),
            clauses: KeepOutClauses::default(),
        });
    })
}

fn number(mask: u32, two_sides: bool, same_mask: bool) -> KeepOutMask {
    KeepOutMask::Number {
        mask,
        two_sides,
        same_mask,
    }
}

/// Whether the line end at the top of the wire of mask `end` has one of `others` in its window.
fn kept_out(t: &Tech, end: u8, others: &[Shape]) -> bool {
    let mut s = vec![m1(end, 1, 0, 0, 100, 1000)];
    s.extend_from_slice(others);
    found(t, &s, Rule::EolKeepOut)
        .iter()
        .any(|r| r.lo.y == 1000 || r.hi.y == 1000)
}

/// A wide wire right of the line end with its lower left corner in the window.
fn right(mask: u8) -> Shape {
    m1(mask, 2, 130, 1150, 280, 1600)
}

/// The same left of the line end.
fn left(mask: u8) -> Shape {
    m1(mask, 3, -200, 1150, -30, 1600)
}

#[test]
fn the_mask_clauses_of_a_keep_out() {
    for corners in [true, false] {
        let t = keepout(corners, number(1, false, false));
        assert!(kept_out(&t, 1, &[right(2)]), "{corners}");
        assert!(!kept_out(&t, 2, &[right(2)]), "{corners}");
        assert!(!kept_out(&t, 0, &[right(2)]), "{corners}");

        let t = keepout(corners, KeepOutMask::Same);
        assert!(kept_out(&t, 1, &[right(1)]), "{corners}");
        assert!(!kept_out(&t, 1, &[right(2)]), "{corners}");
        assert!(!kept_out(&t, 1, &[right(0)]), "{corners}");

        let t = keepout(corners, KeepOutMask::Different);
        assert!(kept_out(&t, 1, &[right(2)]), "{corners}");
        assert!(!kept_out(&t, 1, &[right(1)]), "{corners}");
        assert!(!kept_out(&t, 1, &[right(0)]), "{corners}");

        let t = keepout(corners, number(1, false, true));
        assert!(kept_out(&t, 1, &[right(1)]), "{corners}");
        assert!(!kept_out(&t, 1, &[right(2)]), "{corners}");
        assert!(!kept_out(&t, 2, &[right(2)]), "{corners}");
    }
}

#[test]
fn two_sides_asks_for_the_other_mask_on_both_sides() {
    for corners in [true, false] {
        let t = keepout(corners, number(1, true, false));
        assert!(kept_out(&t, 1, &[left(2), right(2)]), "{corners}");
        assert!(!kept_out(&t, 1, &[left(1), right(2)]), "{corners}");
        assert!(!kept_out(&t, 1, &[left(2), right(1)]), "{corners}");
        assert!(!kept_out(&t, 1, &[right(2)]), "{corners}");
        // Metal straight ahead is on no side.
        let ahead = m1(2, 4, 0, 1150, 150, 1600);
        assert!(!kept_out(&t, 1, &[left(2), ahead]), "{corners}");
    }
}

#[test]
fn a_line_end_gap_of_one_mask_excepts_line_ends_of_that_mask() {
    let t = tech(|r| {
        r[0].eol_keepout.push(EolKeepOut {
            eol_width: 120,
            backward: 30,
            side: 80,
            forward: 200,
            except_within: None,
            corner_only: true,
            mask: None,
            clauses: KeepOutClauses {
                line_end: Some(KeepOutLineEnd::Gap),
                ..KeepOutClauses::default()
            },
        });
        r[0].line_end_gaps = vec![LineEndGap {
            gap: 300,
            width: 120,
            mask: Some(1),
        }];
    });
    // A neighbour in the window and a line end aligned with it at the gap.
    let bad = |other: u8| {
        let s = [
            m1(1, 1, 0, 0, 100, 1000),
            m1(1, 2, 130, 1150, 600, 1250),
            m1(other, 3, -600, 1150, -170, 1250),
        ];
        found(&t, &s, Rule::EolKeepOut)
            .iter()
            .any(|r| r.lo.y == 1000 || r.hi.y == 1000)
    };
    assert!(!bad(1));
    assert!(bad(2));
}

// --- Area, enclosure and adjacent cuts ----------------------------------------------------

#[test]
fn an_area_rule_of_a_mask() {
    let area = |mask, a: i32| AreaRule {
        area_um2: f64::from(a) / 1e6,
        mask: Some(mask),
        except_min_width: None,
        except_edge_length: None,
        except_min_size: Vec::new(),
        except_step: None,
        rect_width: None,
        except_rectangle: false,
    };
    let t = tech(|r| r[0].area_rules = vec![area(1, 40_000), area(2, 60_000)]);
    let short = |m: u8| found(&t, &[m1(m, 1, 0, 0, 500, 100)], Rule::MinArea);
    assert_eq!(short(1), []);
    assert_eq!(short(2), [rect(0, 0, 500, 100)]);
    assert_eq!(short(0), []);
}

#[test]
fn a_line_end_enclosure_of_a_mask() {
    let t = tech(|r| {
        r[2].eol_enclosures.push(EolEnclosure {
            eol_width: 120,
            mask: Some(1),
            cut_within: None,
            except_no_cut: None,
            cut_class: None,
            side: None,
            need: EolEnclosureNeed::Spacings(vec![(0, 150)]),
        });
    });
    // A wire of `m2` ending 20 beyond a cut.
    let end = |m: u8| {
        [
            of(m, wire(M2, 1, 0, 0, 100, 600)),
            of(1, wire(V1, 1, 20, 520, 80, 580)),
        ]
    };
    assert_eq!(
        found(&t, &end(1), Rule::LineEndEnclosure),
        [rect(20, 520, 80, 580)]
    );
    assert_eq!(found(&t, &end(2), Rule::LineEndEnclosure), []);
}

#[test]
fn an_adjacent_cut_rule_of_a_metal_mask() {
    let t = tech(|r| {
        r[1].adjacent_cuts.push(AdjacentCuts {
            spacing: 150,
            center_to_center: false,
            cuts: 2,
            within: 120,
            except_same_pg: false,
            enclosure: Some(AdjacentEnclosure {
                side: None,
                enclosure: 20,
                any_cut: false,
                except_same_metal: false,
                mask: Some(1),
                width: None,
            }),
            cut_class: None,
            to_all: false,
            prl: None,
        });
    });
    // Three cuts in a row, 100 apart, with pads flush with them of the mask `m`.
    let row = |m: u8| {
        let mut s = Vec::new();
        for (net, x) in [(1, 0), (2, 160), (3, 320)] {
            s.push(of(1, wire(V1, net, x, 0, x + 60, 60)));
            for layer in [M1, M2] {
                s.push(of(m, wire(layer, net, x - 20, 0, x + 80, 60)));
            }
        }
        s
    };
    // The pads are short along `m2`, which is vertical.
    assert_eq!(
        found(&t, &row(1), Rule::AdjacentCutSpacing),
        [rect(60, 0, 160, 60), rect(220, 0, 320, 60)]
    );
    assert_eq!(found(&t, &row(2), Rule::AdjacentCutSpacing), []);
}

// --- The mask of the track ----------------------------------------------------------------

#[test]
fn a_wire_has_the_mask_of_its_track() {
    // Tracks at y = 100, 300, ... of the masks 1, 2, 1, ...
    let pattern = TrackPattern {
        start: 100,
        count: 3,
        step: 200,
        mask: Some(TrackMask {
            first: NonZeroU8::MIN,
            same: false,
        }),
    };
    let g = OnGrid::new(vec![Some((true, vec![pattern]))]).with_masks(vec![Some((2, 100))]);
    let on = |y: i32, mask: u8, width: i32| Wire {
        layer: M1,
        owner: Owner::Net(1),
        a: Point { x: 0, y },
        b: Point { x: 900, y },
        rect: rect(-50, y - width / 2, 950, y + width / 2),
        mask: NonZeroU8::new(mask),
    };
    assert_eq!(g.check(&[on(100, 1, 100), on(300, 2, 100)]), []);
    let v = g.check(&[on(300, 1, 100)]);
    assert_eq!(v.len(), 1);
    assert_eq!(v[0].rule, Rule::TrackMask);
    assert_eq!(v[0].rule.code().as_str(), "DRC0026");
    assert_eq!(v[0].rect, rect(-50, 250, 950, 350));
    // A wire without a mask is a shape without one; a wider wire may take the other mask.
    assert_eq!(g.check(&[on(300, 0, 100)]), []);
    assert_eq!(g.check(&[on(300, 1, 200)]), []);
    // Tracks without a mask say nothing.
    let plain = TrackPattern {
        mask: None,
        ..pattern
    };
    let g = OnGrid::new(vec![Some((true, vec![plain]))]).with_masks(vec![Some((2, 100))]);
    assert_eq!(g.check(&[on(300, 1, 100)]), []);
}

// --- Notes and tiles ----------------------------------------------------------------------

#[test]
fn a_checker_of_masks_keeps_a_note_for_the_clauses_it_does_not_judge() {
    let r = rules(|r| {
        r[0].right_way_on_grid_only = Some(RightWayOnGridOnly { check_mask: true });
        r[0].eol_keepout.push(EolKeepOut {
            eol_width: 120,
            backward: 30,
            side: 80,
            forward: 200,
            except_within: None,
            corner_only: true,
            mask: Some(number(1, true, true)),
            clauses: KeepOutClauses::default(),
        });
    });
    let messages = |t: (Tech, Vec<craft_api::diag::Diagnostic>)| {
        t.1.into_iter()
            .map(|d| format!("{} {}", d.code().as_str(), d.message))
            .collect::<Vec<_>>()
    };
    let note = |what: &str| format!("DRC0101 layer `m1`: the rule `{what}` is not checked");
    assert_eq!(
        messages(Tech::new(&two_masks(), &r, 1000, 0)),
        [
            note("LEF58_EOLKEEPOUT MASK with TWOSIDES and SAMEMASK (the mask part)"),
            note("LEF58_RIGHTWAYONGRIDONLY CHECKMASK (wires wider than the default width)"),
        ]
    );
    let other = |layer: &str| {
        format!("DRC0101 layer `{layer}`: the rule `MASK (the masks of the layer)` is not checked")
    };
    assert_eq!(
        messages(Tech::ignoring_masks(&two_masks(), &r, 1000, 0)),
        [
            note("MASK (the masks of the layer)"),
            note("LEF58_EOLKEEPOUT MASK, DIFFMASK or SAMEMASK (the mask part)"),
            note("LEF58_RIGHTWAYONGRIDONLY CHECKMASK (the mask part)"),
            other("v1"),
            other("m2"),
        ]
    );
}

#[test]
fn a_router_technology_asks_nothing_of_masks() {
    let r = rules(|r| {
        r[0].routing_spacing_tables.push(RoutingSpacingTable {
            wrong_direction: false,
            same_mask: true,
            except_eol: None,
            kind: prl_300(),
        });
        r[1].cut_classes.push(square_class());
        r[1].cut_spacing_tables = vec![cut_table(true, 300)];
    });
    let router = Tech::ignoring_masks(&two_masks(), &r, 1000, 0).0;
    let plain = Tech::new(&two_masks(), &rules(|_| {}), 1000, 0).0;
    assert_eq!(router.max_spacing(0), plain.max_spacing(0));
    assert_eq!(router.max_halo(), plain.max_halo());
    let mut s = squares(1, 1, 200).to_vec();
    s.extend([cut(1, 3, 2000), cut(1, 4, 2200)]);
    assert_eq!(all(&router, &s), []);
    let checker = Tech::new(&two_masks(), &r, 1000, 0).0;
    assert_eq!(all(&checker, &s).len(), 2);
}

#[test]
fn the_tiled_check_of_masked_shapes_equals_the_check_of_one_engine() {
    let t = with_table(prl_300(), true);
    let mut s = Vec::new();
    for i in 0..400_i32 {
        let (x, y) = ((i % 20) * 1300, (i / 20) * 1300);
        let (net, mask) = (u32::try_from(i).unwrap(), u8::try_from(i % 3).unwrap());
        // A stitched U and a neighbour 200 above it.
        s.push(m1(mask, net * 2, x, y, x + 900, y + 100));
        s.push(m1(2 - mask, net * 2, x, y, x + 100, y + 400));
        s.push(m1(mask, net * 2, x, y + 300, x + 900, y + 400));
        s.push(m1(mask, net * 2 + 1, x, y + 600, x + 900, y + 700));
    }
    let whole = all(&t, &s);
    assert!(whole.iter().any(|v| v.rule == Rule::MetalSpacing));
    assert!(whole.iter().any(|v| v.rule == Rule::NoMask));
    let store = Store::build(t, s, Scope::Routed).unwrap();
    for parts in [1, 7, 64] {
        let windows = store.windows_of(parts);
        let tiled = store.check_windows(&windows, &Job::default()).unwrap();
        assert_eq!(tiled.violations, whole, "{parts} windows");
    }
}

// --- The router's queries -----------------------------------------------------------------

/// `reading_masks` reads the layers it is given: on the others a mask asks for nothing, as in
/// `ignoring_masks`, and the note says that the masks of the layer are not read.
#[test]
fn a_router_reads_masks_on_the_layers_it_gives_them_only() {
    let table = || RoutingSpacingTable {
        wrong_direction: false,
        same_mask: true,
        except_eol: None,
        kind: prl_300(),
    };
    let r = rules(|r| {
        r[usize::from(M1)].routing_spacing_tables = vec![table()];
        r[usize::from(M2)].routing_spacing_tables = vec![table()];
    });
    let (t, notes) = Tech::reading_masks(&two_masks(), &r, 1000, 0, &|l| l == usize::from(M1));
    assert_eq!(
        [
            t.masks_of(usize::from(M1)),
            t.masks_of(usize::from(V1)),
            t.masks_of(usize::from(M2))
        ],
        [2, 1, 1]
    );
    let said: Vec<&str> = notes.iter().map(|n| n.message.as_str()).collect();
    assert!(said.iter().all(|m| !m.contains("`m1`")), "{said:?}");
    assert!(
        said.iter()
            .any(|m| m.contains("`m2`") && m.contains("MASK (the masks of the layer)")),
        "{said:?}"
    );
    for (layer, marked) in [(M1, true), (M2, false)] {
        let shapes = [
            of(1, wire(layer, 1, 0, 0, 1000, 100)),
            of(1, wire(layer, 2, 0, 300, 1000, 400)),
        ];
        assert_eq!(spaced(&t, &shapes), marked, "layer {layer}");
    }
}

/// The room at a line end of a rule with a mask clause is that of the masks it judges.
#[test]
fn the_room_at_a_line_end_follows_the_mask_clause_of_its_rule() {
    let room = |mask: Option<KeepOutMask>| {
        tech(|r| {
            r[usize::from(M1)].eol_keepout = vec![EolKeepOut {
                eol_width: 120,
                forward: 200,
                side: 30,
                backward: 0,
                corner_only: false,
                except_within: None,
                mask,
                clauses: KeepOutClauses {
                    exact_aligned: Some(200),
                    ..KeepOutClauses::default()
                },
            }];
        })
    };
    let m = NonZeroU8::new;
    let has = |t: &Tech, end, other| {
        t.line_end_clear_of(usize::from(M1), 100, end, other)
            .is_some()
    };
    let pairs = [(m(1), m(1)), (m(1), m(2)), (m(2), m(1)), (m(1), None)];
    let judged = |mask| {
        let t = room(mask);
        pairs.map(|(a, b)| has(&t, a, b))
    };
    assert_eq!(judged(None), [true; 4]);
    assert_eq!(judged(Some(KeepOutMask::Same)), [true, false, false, false]);
    assert_eq!(
        judged(Some(KeepOutMask::Different)),
        [false, true, true, false]
    );
    assert_eq!(
        judged(Some(KeepOutMask::Number {
            mask: 2,
            two_sides: false,
            same_mask: false
        })),
        [false, false, true, false]
    );
    // A technology that reads no masks keeps the room for every pair.
    let r = rules(|r| {
        r[usize::from(M1)]
            .eol_keepout
            .clone_from(&room(Some(KeepOutMask::Same)).layers[usize::from(M1)].eol_keepout);
    });
    let router = Tech::ignoring_masks(&two_masks(), &r, 1000, 0).0;
    assert!(has(&router, m(1), m(2)));
}

/// A line end enclosure of `MASK 2` makes the metal of that mask longer only.
#[test]
fn the_line_end_enclosure_of_one_mask_lengthens_metal_of_that_mask() {
    let t = tech(|r| {
        r[usize::from(M1)].eol_enclosures = vec![EolEnclosure {
            eol_width: 120,
            mask: Some(2),
            cut_within: None,
            except_no_cut: None,
            cut_class: None,
            side: None,
            need: EolEnclosureNeed::Spacings(vec![(0, 100)]),
        }];
    });
    let (cut, have) = (rect(0, 0, 100, 100), rect(-20, 0, 120, 100));
    let grown = |mask| {
        t.line_end_metal_of(
            (usize::from(M1), NonZeroU8::new(mask)),
            usize::from(V1),
            cut,
            have,
            Axis::X,
            &|_| false,
        )
    };
    assert_eq!(grown(1), have);
    assert_eq!(grown(2), rect(-100, 0, 200, 100));
}

/// The shapes with a mask of the polygons in a region: the maximal rectangles carry none.
#[test]
fn the_masked_shapes_of_a_region_are_those_with_a_mask() {
    let t = tech(|_| {});
    let shapes = [
        m1(1, 1, 0, 0, 500, 100),
        m1(2, 1, 500, 0, 1000, 100),
        m1(0, 2, 0, 500, 500, 600),
        m1(1, 3, 5000, 0, 5500, 100),
    ];
    let (e, _) = Engine::build(t, shapes.to_vec(), Scope::Routed).unwrap();
    let got: Vec<(Rect, Option<u8>)> = e
        .masked_shapes(M1, rect(0, 0, 2000, 2000))
        .into_iter()
        .map(|(_, r, m)| (r, m.map(NonZeroU8::get)))
        .collect();
    assert_eq!(
        got,
        [
            (rect(0, 0, 500, 100), Some(1)),
            (rect(500, 0, 1000, 100), Some(2))
        ]
    );
}
