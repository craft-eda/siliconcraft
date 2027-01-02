//! `LEF58_SPACINGTABLE ... LAYER secondLayerName` of a cut layer: a legal and an illegal layout
//! per clause, with invented values. 1000 DBU per micron. The stack is `m1`, `v1`, `m2`, `v2`,
//! `m3`; the table is on `v2` with `LAYER v1`. Both cut layers have the classes `sq` (60 by 60)
//! and `bar` (60 by 140).

use craft_core::geom::{Point, Rect};
use craft_core::id::LayerId;
use craft_db::library::{
    CutClass, CutClassRef, CutEdge, CutExceptEnclosure, CutSameKind, CutSpacingTable,
    CutTableEntry, CutTableLayer, CutTablePrl, Direction, EnclosureSide, Layer, LayerKind,
    LayerRules,
};
use craft_kernel::Job;
use sc_drc::shape::rect;
use sc_drc::{Class, Engine, Owner, Partition, Scope, Shape, Store, Tech};

use crate::common::wire;

const M1: u16 = 0;
const V1: u16 = 1;
const M2: u16 = 2;
const V2: u16 = 3;
const M3: u16 = 4;
/// The code of a violation between cuts of two layers.
const CODE: &str = "DRC0023";
/// The class reference of `ALL`.
const ALL: u32 = u32::MAX;

fn layers() -> Vec<Layer> {
    let l = |name: &str, kind, direction, width| Layer {
        masks: None,
        name: name.to_owned(),
        kind,
        direction,
        pitch: Point { x: 200, y: 200 },
        offset: Point { x: 0, y: 0 },
        width,
        r_kohm_per_um: None,
        c_ff_per_um: None,
        via_r_kohm: None,
    };
    vec![
        l("m1", LayerKind::Routing, Some(Direction::Vertical), 100),
        l("v1", LayerKind::Cut, None, 60),
        l("m2", LayerKind::Routing, Some(Direction::Horizontal), 100),
        l("v2", LayerKind::Cut, None, 60),
        l("m3", LayerKind::Routing, Some(Direction::Vertical), 100),
    ]
}

fn classes() -> Vec<CutClass> {
    [("sq", 60), ("bar", 140)]
        .into_iter()
        .map(|(name, length)| CutClass {
            name: name.to_owned(),
            width: 60,
            length: Some(length),
            cuts: None,
        })
        .collect()
}

fn cref(class: u32) -> CutClassRef {
    CutClassRef { class, edge: None }
}

fn entry(s1: i32, s2: i32) -> CutTableEntry {
    CutTableEntry {
        spacing1: Some(s1),
        spacing2: Some(s2),
    }
}

/// The table of most tests. The columns are the classes of `v2` (`sq`, `bar`), the rows those of
/// `v1`: `v1 sq` asks 50/80 of `v2 sq` and 60/90 of `v2 bar`, `v1 bar` asks 100/130 and 110/140.
fn table() -> CutSpacingTable {
    CutSpacingTable {
        default: None,
        same: None,
        same_mask: false,
        layer: Some(CutTableLayer {
            layer: LayerId::new(V1.into()),
            no_stack: false,
            non_zero_enclosure: false,
            except_enclosure: None,
        }),
        center_to_center: Vec::new(),
        center_and_edge: None,
        prl: None,
        cols: vec![cref(0), cref(1)],
        rows: vec![cref(0), cref(1)],
        entries: vec![
            entry(50, 80),
            entry(60, 90),
            entry(100, 130),
            entry(110, 140),
        ],
    }
}

/// A table of one entry for every pair of classes.
fn flat(s1: i32, s2: i32) -> CutSpacingTable {
    CutSpacingTable {
        entries: vec![entry(s1, s2); 4],
        ..table()
    }
}

fn same(kind: CutSameKind, no_stack: bool, mut t: CutSpacingTable) -> CutSpacingTable {
    t.same = Some(kind);
    if let Some(l) = t.layer.as_mut() {
        l.no_stack = no_stack;
    }
    t
}

fn rules_of(tables: Vec<CutSpacingTable>) -> Vec<LayerRules> {
    let mut r = vec![LayerRules::default(); 5];
    r[usize::from(V1)].cut_classes = classes();
    r[usize::from(V2)].cut_classes = classes();
    r[usize::from(V2)].cut_spacing_tables = tables;
    r
}

fn tech(tables: Vec<CutSpacingTable>) -> Tech {
    Tech::new(&layers(), &rules_of(tables), 1000, 0).0
}

/// A `v1` cut of class `sq` of net `net` with its lower left corner at (`x`, `y`).
fn lo(net: u32, x: i32, y: i32) -> Shape {
    wire(V1, net, x, y, x + 60, y + 60)
}

/// The same on `v2`.
fn up(net: u32, x: i32, y: i32) -> Shape {
    wire(V2, net, x, y, x + 60, y + 60)
}

/// A cut of class `bar`, standing.
fn bar(layer: u16, net: u32, x: i32, y: i32) -> Shape {
    wire(layer, net, x, y, x + 60, y + 140)
}

fn all(t: &Tech, shapes: &[Shape]) -> Vec<sc_drc::Violation> {
    let (e, _) = Engine::build(t.clone(), shapes.to_vec(), Scope::Routed).unwrap();
    sc_drc::check_full(&e, Partition::Adaptive).unwrap()
}

/// The markers of the violations between the two cut layers. Each is on `v2` and has no measure.
fn found(t: &Tech, shapes: &[Shape]) -> Vec<Rect> {
    all(t, shapes)
        .into_iter()
        .filter(|v| v.rule.code().as_str() == CODE)
        .map(|v| {
            assert_eq!((v.layer, v.measure), (V2, None), "{v:?}");
            v.rect
        })
        .collect()
}

/// A `v1 sq` at the origin and a `v2 sq` beside it, `gap` to the right, both at one height.
fn beside(gap: i32) -> Vec<Shape> {
    vec![lo(1, 0, 0), up(2, 60 + gap, 0)]
}

/// The same with the `v2` cut `dx` to the right and `dy` above the corner of the `v1` cut.
fn corner(dx: i32, dy: i32) -> Vec<Shape> {
    vec![lo(1, 0, 0), up(2, 60 + dx, 60 + dy)]
}

#[test]
fn the_first_spacing_is_for_cuts_without_a_parallel_overlap() {
    let t = tech(vec![table()]);
    // 30 and 40 make 50.
    assert_eq!(found(&t, &corner(30, 40)), []);
    assert_eq!(found(&t, &corner(30, 39)), [rect(60, 60, 90, 99)]);
    // Edges at one height do not overlap.
    assert_eq!(found(&t, &corner(50, 0)), []);
    assert_eq!(found(&t, &corner(49, 0)), [rect(60, 60, 109, 60)]);
}

#[test]
fn the_second_spacing_is_for_cuts_with_a_parallel_overlap() {
    let t = tech(vec![table()]);
    assert_eq!(found(&t, &beside(80)), []);
    assert_eq!(found(&t, &beside(79)), [rect(60, 0, 139, 60)]);
    // One unit of overlap is enough.
    assert_eq!(found(&t, &corner(79, -1)), [rect(60, 59, 139, 60)]);
    assert_eq!(found(&t, &corner(80, -1)), []);
    // Above, too.
    assert_eq!(
        found(&t, &[lo(1, 0, 0), up(2, 0, 139)]),
        [rect(0, 60, 60, 139)]
    );
    assert_eq!(found(&t, &[lo(1, 0, 0), up(2, 0, 140)]), []);
}

#[test]
fn the_columns_are_the_classes_of_the_upper_layer_and_the_rows_of_the_lower() {
    let t = tech(vec![table()]);
    // `v1 bar` and `v2 sq`: 130.
    let s = |gap| vec![bar(V1, 1, 0, 0), up(2, 60 + gap, 0)];
    assert_eq!(found(&t, &s(129)), [rect(60, 0, 189, 60)]);
    assert_eq!(found(&t, &s(130)), []);
    // `v1 sq` and `v2 bar`: 90.
    let s = |gap| vec![lo(1, 0, 0), bar(V2, 2, 60 + gap, 0)];
    assert_eq!(found(&t, &s(89)), [rect(60, 0, 149, 60)]);
    assert_eq!(found(&t, &s(90)), []);
}

#[test]
fn a_table_with_a_layer_asks_nothing_of_two_cuts_of_one_layer() {
    let t = tech(vec![table()]);
    for layer in [lo, up] {
        assert_eq!(all(&t, &[layer(1, 0, 0), layer(2, 61, 0)]), []);
    }
}

#[test]
fn cuts_of_two_owners_over_one_another_are_too_close() {
    let t = tech(vec![table()]);
    assert_eq!(
        found(&t, &[lo(1, 0, 0), up(2, 20, 30)]),
        [rect(20, 30, 60, 60)]
    );
    assert_eq!(found(&t, &[lo(1, 0, 0), up(2, 0, 0)]), [rect(0, 0, 60, 60)]);
}

#[test]
fn a_table_without_samenet_asks_nothing_of_one_net() {
    let t = tech(vec![table()]);
    for (x, y) in [(0, 0), (20, 30), (61, 0), (0, 61)] {
        assert_eq!(found(&t, &[lo(1, 0, 0), up(1, x, y)]), [], "{x} {y}");
    }
}

#[test]
fn a_samenet_table_allows_aligned_and_covered_stacks() {
    let t = tech(vec![same(CutSameKind::Net, false, flat(50, 80))]);
    assert_eq!(found(&t, &[lo(1, 0, 0), up(1, 0, 0)]), []);
    assert_eq!(found(&t, &[lo(1, 0, 0), up(1, 1, 0)]), [rect(1, 0, 60, 60)]);
    // The smaller cut inside the larger one, on either layer.
    for y in [0, 40, 80] {
        assert_eq!(found(&t, &[bar(V1, 1, 0, 0), up(1, 0, y)]), [], "{y}");
        assert_eq!(found(&t, &[lo(1, 0, y), bar(V2, 1, 0, 0)]), [], "{y}");
    }
    assert_eq!(
        found(&t, &[bar(V1, 1, 0, 0), up(1, 0, 81)]),
        [rect(0, 81, 60, 140)]
    );
    assert_eq!(
        found(&t, &[lo(1, 0, 0), up(1, 139, 0)]),
        [rect(60, 0, 139, 60)]
    );
    assert_eq!(found(&t, &[lo(1, 0, 0), up(1, 140, 0)]), []);
    // Cuts of two nets are not its matter.
    assert_eq!(found(&t, &beside(1)), []);
}

#[test]
fn a_plain_table_and_a_samenet_table_hold_for_their_own_pairs() {
    let t = tech(vec![table(), same(CutSameKind::Net, false, flat(20, 30))]);
    assert_eq!(found(&t, &beside(79)), [rect(60, 0, 139, 60)]);
    let one = |gap| vec![lo(1, 0, 0), up(1, 60 + gap, 0)];
    assert_eq!(found(&t, &one(29)), [rect(60, 0, 89, 60)]);
    assert_eq!(found(&t, &one(30)), []);
}

#[test]
fn nostack_forbids_a_stack_of_the_pairs_of_its_table() {
    let t = tech(vec![same(CutSameKind::Net, true, flat(50, 80))]);
    assert_eq!(found(&t, &[lo(1, 0, 0), up(1, 0, 0)]), [rect(0, 0, 60, 60)]);
    assert_eq!(found(&t, &[lo(1, 0, 0), up(1, 140, 0)]), []);
    // With no spacing at all, only the overlap is left.
    let t = tech(vec![same(CutSameKind::Net, true, flat(0, 0))]);
    assert_eq!(found(&t, &[lo(1, 0, 0), up(1, 0, 0)]), [rect(0, 0, 60, 60)]);
    assert_eq!(
        found(&t, &[lo(1, 0, 0), up(1, 59, 0)]),
        [rect(59, 0, 60, 60)]
    );
    assert_eq!(found(&t, &[lo(1, 0, 0), up(1, 60, 0)]), []);
    assert_eq!(found(&t, &[lo(1, 0, 0), up(1, 60, 60)]), []);
    // Without `NOSTACK` a spacing of 0 asks nothing.
    let t = tech(vec![same(CutSameKind::Net, false, flat(0, 0))]);
    assert_eq!(found(&t, &[lo(1, 0, 0), up(1, 20, 0)]), []);
}

#[test]
fn a_samemetal_table_needs_one_metal_between_the_two_layers() {
    let t = tech(vec![same(CutSameKind::Metal, false, flat(50, 80))]);
    let pair = |metal: Option<Shape>| {
        let mut s = vec![lo(1, 0, 0), up(1, 100, 0)];
        s.extend(metal);
        found(&t, &s)
    };
    let hit = [rect(60, 0, 100, 60)];
    assert_eq!(pair(Some(wire(M2, 1, 0, 0, 160, 100))), hit);
    assert_eq!(pair(None), []);
    // Metal that holds one of the two, and metal of the layers outside.
    assert_eq!(pair(Some(wire(M2, 1, 0, 0, 100, 100))), []);
    for layer in [M1, M3] {
        assert_eq!(pair(Some(wire(layer, 1, 0, 0, 160, 100))), [], "{layer}");
    }
    // The stack on one metal is allowed.
    let stack = [lo(1, 0, 0), up(1, 0, 0), wire(M2, 1, 0, 0, 160, 100)];
    assert_eq!(found(&t, &stack), []);
}

#[test]
fn prl_says_from_which_run_length_the_second_spacing_holds() {
    let with = |p: CutTablePrl| {
        tech(vec![CutSpacingTable {
            prl: Some(p),
            ..table()
        }])
    };
    let prl = |prl| CutTablePrl {
        prl,
        horizontal: None,
        max_xy: false,
        pairs: Vec::new(),
    };
    // A negative length: cuts within 20 beyond the edge of one another need the second spacing.
    let t = with(prl(-20));
    assert_eq!(found(&t, &corner(55, 19)), [rect(60, 60, 115, 79)]);
    assert_eq!(found(&t, &corner(55, 20)), []);
    // A positive length.
    let t = with(prl(30));
    assert_eq!(found(&t, &corner(79, -30)), []);
    assert_eq!(found(&t, &corner(79, -31)), [rect(60, 29, 139, 60)]);
}

#[test]
fn a_prl_of_a_class_pair_is_for_the_upper_and_lower_class_in_that_order() {
    let t = tech(vec![CutSpacingTable {
        prl: Some(CutTablePrl {
            prl: 0,
            horizontal: None,
            max_xy: false,
            // `v2 sq` to `v1 bar`.
            pairs: vec![(cref(0), cref(1), 1000)],
        }),
        ..table()
    }]);
    // The pair takes the first spacing, 100.
    let s = |gap| vec![bar(V1, 1, 0, 0), up(2, 60 + gap, 0)];
    assert_eq!(found(&t, &s(99)), [rect(60, 0, 159, 60)]);
    assert_eq!(found(&t, &s(100)), []);
    // The classes the other way round keep the run length of the table: 90.
    let s = |gap| vec![lo(1, 0, 0), bar(V2, 2, 60 + gap, 0)];
    assert_eq!(found(&t, &s(89)), [rect(60, 0, 149, 60)]);
}

#[test]
fn a_prl_with_a_direction_reads_the_run_length_of_that_direction() {
    let t = |horizontal| {
        tech(vec![CutSpacingTable {
            prl: Some(CutTablePrl {
                prl: 0,
                horizontal: Some(horizontal),
                max_xy: false,
                pairs: Vec::new(),
            }),
            ..table()
        }])
    };
    let above = |gap| vec![lo(1, 0, 0), up(2, 0, 60 + gap)];
    // Side by side the cuts overlap vertically, one above the other horizontally.
    assert_eq!(found(&t(true), &beside(50)), []);
    assert_eq!(found(&t(true), &above(79)), [rect(0, 60, 60, 139)]);
    assert_eq!(found(&t(false), &above(50)), []);
    assert_eq!(found(&t(false), &beside(79)), [rect(60, 0, 139, 60)]);
}

#[test]
fn maxxy_measures_the_larger_gap_when_the_run_length_holds() {
    let t = |max_xy| {
        tech(vec![CutSpacingTable {
            prl: Some(CutTablePrl {
                prl: -100,
                horizontal: None,
                max_xy,
                pairs: Vec::new(),
            }),
            ..table()
        }])
    };
    // 60 along both axes is 84 as a distance.
    assert_eq!(found(&t(false), &corner(60, 60)), []);
    assert_eq!(found(&t(true), &corner(60, 60)), [rect(60, 60, 120, 120)]);
    assert_eq!(found(&t(true), &corner(80, 60)), []);
}

#[test]
fn centertocenter_measures_between_the_centres_of_its_pair() {
    // `v2 sq` to `v1 bar`.
    let t = tech(vec![CutSpacingTable {
        center_to_center: vec![(cref(0), cref(1))],
        ..flat(150, 150)
    }]);
    // A bar at the origin and a square at its middle height: the centres are 60 + gap apart.
    let s = |gap| vec![bar(V1, 1, 0, 0), up(2, 60 + gap, 40)];
    assert_eq!(found(&t, &s(89)), [rect(60, 40, 149, 100)]);
    assert_eq!(found(&t, &s(90)), []);
    // The other order of the classes is measured from edge to edge.
    let s = |gap| vec![lo(1, 0, 40), bar(V2, 2, 60 + gap, 0)];
    assert_eq!(found(&t, &s(149)), [rect(60, 40, 209, 100)]);
    assert_eq!(found(&t, &s(150)), []);
}

#[test]
fn an_entry_without_a_value_and_a_class_without_a_column_take_the_default() {
    let t = tech(vec![CutSpacingTable {
        default: Some(70),
        cols: vec![cref(0)],
        rows: vec![cref(0)],
        entries: vec![CutTableEntry {
            spacing1: None,
            spacing2: None,
        }],
        ..table()
    }]);
    assert_eq!(found(&t, &beside(69)), [rect(60, 0, 129, 60)]);
    assert_eq!(found(&t, &beside(70)), []);
    // `bar` has no row.
    let s = |gap| vec![bar(V1, 1, 0, 0), up(2, 60 + gap, 0)];
    assert_eq!(found(&t, &s(69)), [rect(60, 0, 129, 60)]);
    assert_eq!(found(&t, &s(70)), []);
}

#[test]
fn side_and_end_pick_the_entry_by_the_edge_that_faces() {
    let edge = |class, edge| CutClassRef {
        class,
        edge: Some(edge),
    };
    // `v1 bar`: 150 to its side, 60 to its end.
    let t = tech(vec![CutSpacingTable {
        cols: vec![cref(0)],
        rows: vec![edge(1, CutEdge::Side), edge(1, CutEdge::End)],
        entries: vec![entry(150, 150), entry(60, 60)],
        ..table()
    }]);
    let right = |gap| vec![bar(V1, 1, 0, 0), up(2, 60 + gap, 0)];
    assert_eq!(found(&t, &right(149)), [rect(60, 0, 209, 60)]);
    assert_eq!(found(&t, &right(150)), []);
    let above = |gap| vec![bar(V1, 1, 0, 0), up(2, 0, 140 + gap)];
    assert_eq!(found(&t, &above(59)), [rect(0, 140, 60, 199)]);
    assert_eq!(found(&t, &above(60)), []);
}

#[test]
fn all_is_every_cut_of_a_layer_without_classes() {
    let mut rules = rules_of(vec![CutSpacingTable {
        cols: vec![cref(0)],
        rows: vec![cref(ALL)],
        entries: vec![entry(50, 70)],
        ..table()
    }]);
    rules[usize::from(V1)].cut_classes.clear();
    let t = Tech::new(&layers(), &rules, 1000, 0).0;
    let s = |gap| vec![wire(V1, 1, 0, 0, 90, 60), up(2, 90 + gap, 0)];
    assert_eq!(found(&t, &s(69)), [rect(90, 0, 159, 60)]);
    assert_eq!(found(&t, &s(70)), []);
}

#[test]
fn a_cut_of_an_obstruction_on_metal_of_the_net_is_of_the_net() {
    let t = tech(vec![table()]);
    let obs = Shape {
        owner: Owner::Obstruction(7),
        class: Class::Fixed,
        ..lo(0, 0, 0)
    };
    assert_eq!(found(&t, &[obs, up(1, 61, 0)]), [rect(60, 0, 61, 60)]);
    assert_eq!(
        found(&t, &[obs, up(1, 61, 0), wire(M2, 1, 0, 0, 160, 100)]),
        []
    );
}

#[test]
fn two_fixed_cuts_are_not_reported() {
    let t = tech(vec![table()]);
    let fixed = |s: Shape| Shape {
        class: Class::Fixed,
        ..s
    };
    let s: Vec<Shape> = beside(10).into_iter().map(fixed).collect();
    assert_eq!(found(&t, &s), []);
    let s = [fixed(lo(1, 0, 0)), up(2, 70, 0)];
    assert_eq!(found(&t, &s), [rect(60, 0, 70, 60)]);
}

/// The notes `DRC0101` for the tables of layer `on`.
fn notes(on: u16, t: CutSpacingTable) -> Vec<String> {
    let mut rules = rules_of(Vec::new());
    rules[usize::from(on)].cut_spacing_tables = vec![t];
    Tech::new(&layers(), &rules, 1000, 0)
        .1
        .iter()
        .map(|d| {
            assert_eq!(d.code().as_str(), "DRC0101");
            d.message.clone()
        })
        .collect()
}

#[test]
fn a_clause_that_is_not_checked_keeps_a_note_and_no_table_of_its_form_is_checked() {
    let note = |layer: &str, what: &str| {
        vec![format!("layer `{layer}`: the rule `{what}` is not checked")]
    };
    assert_eq!(notes(V2, table()), Vec::<String>::new());
    let cases = [
        (
            "LEF58_SPACINGTABLE LAYER CENTERANDEDGE",
            CutSpacingTable {
                center_and_edge: Some((false, vec![(cref(0), cref(0))])),
                ..table()
            },
        ),
        (
            "LEF58_SPACINGTABLE LAYER SAMEVIA",
            same(CutSameKind::Via, false, table()),
        ),
        (
            "LEF58_SPACINGTABLE LAYER SAMEMASK",
            CutSpacingTable {
                same_mask: true,
                ..table()
            },
        ),
    ];
    for (what, t) in cases {
        assert_eq!(notes(V2, t.clone()), note("v2", what));
        assert_eq!(found(&tech(vec![t]), &beside(1)), [], "{what}");
    }
    // The second layer is the cut layer below: not the layer itself and not the one above.
    let what = "LEF58_SPACINGTABLE LAYER that is not the cut layer below";
    assert_eq!(notes(V1, table()), note("v1", what));
    let mut above = table();
    above.layer.as_mut().unwrap().layer = LayerId::new(V2.into());
    assert_eq!(notes(V1, above), note("v1", what));
    // `NOSTACK` says something of one net only.
    let mut plain = table();
    plain.layer.as_mut().unwrap().no_stack = true;
    assert_eq!(
        notes(V2, plain.clone()),
        note(
            "v2",
            "LEF58_SPACINGTABLE LAYER NOSTACK without SAMENET or SAMEMETAL"
        )
    );
    assert_eq!(found(&tech(vec![plain]), &beside(1)), [rect(60, 0, 61, 60)]);
}

#[test]
fn the_halo_of_both_layers_reaches_the_largest_spacing_of_the_table() {
    let t = tech(vec![table()]);
    for l in [V1, V2] {
        assert_eq!(t.halo(l.into()), 140, "{l}");
    }
    let t = tech(Vec::new());
    for l in [V1, V2] {
        assert_eq!(t.halo(l.into()), 0, "{l}");
    }
}

/// Pairs of cuts of two layers at gaps and offsets that vary from cell to cell, with metal of
/// `m2` over some pairs of one net.
fn cells(n: i32) -> Vec<Shape> {
    let mut out = Vec::new();
    for k in 0..n {
        let (x, y, net) = ((k % 16) * 1000, (k / 16) * 700, 2 * k.cast_unsigned());
        let other = if k % 4 == 0 { net } else { net + 1 };
        let (dx, dy) = (40 + 13 * (k % 9), -80 + 19 * (k % 11));
        out.push(if k % 5 == 0 {
            bar(V1, net, x, y)
        } else {
            lo(net, x, y)
        });
        out.push(if k % 7 == 0 {
            bar(V2, other, x + 60 + dx, y + dy)
        } else {
            up(other, x + 60 + dx, y + dy)
        });
        if k % 8 == 0 {
            out.push(wire(M2, net, x, y, x + 320, y + 60));
        }
    }
    out
}

fn mixed() -> Tech {
    tech(vec![
        table(),
        same(CutSameKind::Metal, false, flat(90, 120)),
    ])
}

#[test]
fn the_tiled_local_and_edited_checks_equal_the_check_of_one_engine() {
    let t = mixed();
    let shapes = cells(400);
    let mut want = all(&t, &shapes);
    want.sort();
    let pairs = want
        .iter()
        .filter(|v| v.rule.code().as_str() == CODE)
        .count();
    assert!(pairs > 100 && pairs <= 400, "{pairs}");
    let mut once = want.clone();
    once.dedup();
    assert_eq!(once, want, "a violation is reported once");
    let s = Store::build(t.clone(), shapes.clone(), Scope::Routed).unwrap();
    for parts in [1, 16, 256] {
        let mut got = s
            .check_windows(&s.windows_of(parts), &Job::default())
            .unwrap()
            .violations;
        got.sort();
        assert_eq!(got, want, "parts {parts}");
    }
    let mut got = Vec::new();
    for w in s.windows_of(256) {
        got.extend(s.check_window_with(w, 0).unwrap().violations);
    }
    got.sort();
    assert_eq!(got, want);
    // The check of a local engine.
    let (e, _) = Engine::build(t.clone(), shapes.clone(), Scope::Routed).unwrap();
    let mut got = e.check_local(rect(-1000, -1000, 20_000, 20_000));
    got.sort();
    assert_eq!(got, want);
    // An engine that gets the upper cuts by an edit.
    let (upper, rest): (Vec<Shape>, Vec<Shape>) = shapes.iter().partition(|s| s.layer == V2);
    let (mut e, _) = Engine::build(t, rest, Scope::Routed).unwrap();
    e.edit(&[], &upper);
    let mut got = sc_drc::check_full(&e, Partition::Adaptive).unwrap();
    got.sort();
    assert_eq!(got, want);
}

/// Each violation that an added cut creates lies within the reach of an edit of a dirty
/// rectangle, for a cut of either layer.
#[test]
fn the_reach_of_an_edit_of_one_cut_layer_covers_the_pair() {
    let t = mixed();
    for (base, add) in [
        (up(2, 180, 0), bar(V1, 1, 0, 0)),
        (bar(V1, 1, 0, 0), up(2, 180, 0)),
    ] {
        let mut s = Store::build(t.clone(), vec![base], Scope::Routed).unwrap();
        let (_, dirty) = s.edit_rects(&[], &[add]);
        let v = found(&t, &[base, add]);
        assert_eq!(v, [rect(60, 0, 180, 60)]);
        let m = t.edit_reach(add.layer.into());
        let at = v[0].lo;
        assert!(
            dirty.iter().any(|d| d.lo.x - m <= at.x
                && at.x <= d.hi.x + m
                && d.lo.y - m <= at.y
                && at.y <= d.hi.y + m),
            "{dirty:?}"
        );
    }
}

/// A table of one spacing `s` for every pair and every run length with `NONZEROENCLOSURE`. The
/// reference asks for a first spacing of 0; the same value shows that the run length is read.
fn non_zero(s: i32) -> CutSpacingTable {
    let mut t = flat(s, s);
    t.layer.as_mut().unwrap().non_zero_enclosure = true;
    t
}

/// The same with `EXCEPTENCLOSURE enclosure [side]`.
fn except(s: i32, enclosure: i32, side: Option<EnclosureSide>) -> CutSpacingTable {
    let mut t = flat(s, s);
    t.layer.as_mut().unwrap().except_enclosure = Some(CutExceptEnclosure { enclosure, side });
    t
}

/// Metal on `layer` of net `net` about the 60 by 60 cut at (`x`, `y`), with the overhangs
/// `[left, right, bottom, top]`.
fn about(layer: u16, net: u32, x: i32, y: i32, o: [i32; 4]) -> Shape {
    wire(layer, net, x - o[0], y - o[2], x + 60 + o[1], y + 60 + o[3])
}

/// The `v1` cut of net 1 and a `v2` cut of net 2 at (`x`, `y`) with the metal `metal` of net 2
/// about it: the markers found.
fn with_metal(t: &Tech, (x, y): (i32, i32), layer: u16, o: [i32; 4]) -> Vec<Rect> {
    found(t, &[lo(1, 0, 0), up(2, x, y), about(layer, 2, x, y, o)])
}

/// The four places of the `v2` cut with a parallel overlap and a gap of 70, the edge of it that
/// faces the `v1` cut (left, right, bottom, top) and the marker.
fn places() -> [((i32, i32), usize, Rect); 4] {
    [
        ((130, 0), 0, rect(60, 0, 130, 60)),
        ((-130, 0), 1, rect(-70, 0, 0, 60)),
        ((0, 130), 2, rect(0, 60, 60, 130)),
        ((0, -130), 3, rect(0, -70, 60, 0)),
    ]
}

#[test]
fn nonzeroenclosure_holds_for_a_facing_edge_with_metal_above_beyond_it() {
    let t = tech(vec![non_zero(80)]);
    for (at, edge, marker) in places() {
        // Metal past every edge but the facing one, which it is flush with.
        let mut o = [5; 4];
        o[edge] = 0;
        assert_eq!(with_metal(&t, at, M3, o), [], "{at:?}");
        // 1 past the facing edge alone.
        let mut o = [0; 4];
        o[edge] = 1;
        assert_eq!(with_metal(&t, at, M3, o), [marker], "{at:?}");
        // The metal between the two cut layers is not the metal above.
        assert_eq!(with_metal(&t, at, M2, [5; 4]), [], "{at:?}");
        assert_eq!(found(&t, &[lo(1, 0, 0), up(2, at.0, at.1)]), [], "{at:?}");
    }
}

#[test]
fn every_edge_of_a_direction_faces_a_cut_that_overlaps() {
    let t = tech(vec![non_zero(80)]);
    for edge in 0..4 {
        let mut o = [0; 4];
        o[edge] = 1;
        assert_eq!(
            with_metal(&t, (20, 30), M3, o),
            [rect(20, 30, 60, 60)],
            "{edge}"
        );
    }
    assert_eq!(with_metal(&t, (20, 30), M3, [0; 4]), []);
}

#[test]
fn nonzeroenclosure_reads_the_metal_of_the_net_of_the_upper_cut() {
    let t = tech(vec![non_zero(80)]);
    let s = [lo(1, 0, 0), up(2, 130, 0), about(M3, 3, 130, 0, [5; 4])];
    assert_eq!(found(&t, &s), []);
    // A rectangle that does not hold the cut is no enclosure of it.
    let s = [lo(1, 0, 0), up(2, 130, 0), wire(M3, 2, 120, 0, 160, 60)];
    assert_eq!(found(&t, &s), []);
}

#[test]
fn a_cut_of_an_obstruction_takes_the_metal_of_the_net_it_lands_on() {
    let t = tech(vec![non_zero(80)]);
    let obs = Shape {
        owner: Owner::Obstruction(7),
        class: Class::Fixed,
        ..up(0, 130, 0)
    };
    assert_eq!(found(&t, &[lo(1, 0, 0), obs]), []);
    let s = [lo(1, 0, 0), obs, about(M3, 2, 130, 0, [5; 4])];
    assert_eq!(found(&t, &s), [rect(60, 0, 130, 60)]);
}

#[test]
fn the_enclosure_clauses_ask_nothing_of_cuts_without_a_parallel_overlap() {
    let s = [
        lo(1, 0, 0),
        up(2, 100, 100),
        about(M3, 2, 100, 100, [20; 4]),
    ];
    assert_eq!(
        found(&tech(vec![flat(80, 80)]), &s),
        [rect(60, 60, 100, 100)]
    );
    assert_eq!(found(&tech(vec![non_zero(80)]), &s), []);
    assert_eq!(found(&tech(vec![except(80, 0, None)]), &s), []);
}

#[test]
fn exceptenclosure_holds_only_with_more_than_the_value_on_all_four_sides() {
    for side in [None, Some(EnclosureSide::Above)] {
        let t = tech(vec![except(80, 10, side)]);
        for (at, _, marker) in places() {
            assert_eq!(with_metal(&t, at, M3, [11; 4]), [marker], "{at:?}");
            for short in 0..4 {
                let mut o = [11; 4];
                o[short] = 10;
                assert_eq!(with_metal(&t, at, M3, o), [], "{at:?} {short}");
            }
            assert_eq!(with_metal(&t, at, M2, [50; 4]), [], "{at:?}");
        }
    }
    // With the value 0, flush metal exempts and 1 past every edge does not.
    let t = tech(vec![except(80, 0, None)]);
    assert_eq!(with_metal(&t, (130, 0), M3, [0; 4]), []);
    assert_eq!(with_metal(&t, (130, 0), M3, [1; 4]), [rect(60, 0, 130, 60)]);
}

#[test]
fn exceptenclosure_below_reads_the_metal_between_the_two_cut_layers() {
    let t = tech(vec![except(80, 10, Some(EnclosureSide::Below))]);
    let marker = [rect(60, 0, 130, 60)];
    assert_eq!(with_metal(&t, (130, 0), M2, [11; 4]), marker);
    assert_eq!(with_metal(&t, (130, 0), M2, [11, 11, 10, 11]), []);
    assert_eq!(with_metal(&t, (130, 0), M3, [50; 4]), []);
}

#[test]
fn each_edge_of_the_upper_cut_takes_the_metal_that_reaches_farthest_past_it() {
    // A cross: the bar along x covers the left and right edges, the bar along y the others.
    let cross = [
        lo(1, 0, 0),
        up(2, 130, 0),
        wire(M3, 2, 110, 0, 210, 60),
        wire(M3, 2, 130, -20, 190, 80),
    ];
    let marker = [rect(60, 0, 130, 60)];
    assert_eq!(found(&tech(vec![except(80, 19, None)]), &cross), marker);
    assert_eq!(found(&tech(vec![except(80, 20, None)]), &cross), []);
}

#[test]
fn nostack_holds_whatever_the_enclosure() {
    let mut t = same(CutSameKind::Net, true, non_zero(80));
    t.cols = vec![cref(0), cref(1)];
    let t = tech(vec![t]);
    assert_eq!(found(&t, &[lo(1, 0, 0), up(1, 0, 0)]), [rect(0, 0, 60, 60)]);
    assert_eq!(found(&t, &[lo(1, 0, 0), up(1, 130, 0)]), []);
}

#[test]
fn a_clause_is_taken_as_met_where_the_metal_is_not_known() {
    for table in [non_zero(80), except(80, 10, None)] {
        let mut t = tech(vec![table]);
        let s = [lo(1, 0, 0), up(2, 130, 0)];
        assert_eq!(found(&t, &s), []);
        t.unknown_enclosure = true;
        assert_eq!(found(&t, &s), [rect(60, 0, 130, 60)]);
        // The run length is known all the same.
        assert_eq!(found(&t, &[lo(1, 0, 0), up(2, 100, 100)]), []);
    }
    // The clash of two cuts of one net, as the router asks it, takes them as met.
    let t = tech(vec![same(CutSameKind::Net, false, non_zero(80))]);
    let cut = |x: i32, y: i32| rect(x, y, x + 60, y + 60);
    let clash = |x, y| t.own_cuts_clash_on((V2.into(), cut(x, y)), (V1.into(), cut(0, 0)));
    assert!(clash(130, 0));
    assert!(!clash(100, 100));
}

#[test]
fn the_tiled_and_edited_checks_read_the_metal_of_the_clauses() {
    let t = tech(vec![
        non_zero(90),
        except(120, 5, Some(EnclosureSide::Below)),
    ]);
    let mut shapes = cells(400);
    for (k, c) in cells(400).iter().enumerate() {
        if c.layer == V2 && k % 3 != 0 {
            let r = c.rect;
            let over = i32::try_from(k % 4).unwrap() * 3;
            shapes.push(Shape {
                layer: M3,
                rect: rect(r.lo.x - over, r.lo.y - over, r.hi.x + over, r.hi.y + over),
                ..*c
            });
        }
    }
    let mut want = all(&t, &shapes);
    want.sort();
    let pairs = want
        .iter()
        .filter(|v| v.rule.code().as_str() == CODE)
        .count();
    assert!(pairs > 40, "{pairs}");
    let s = Store::build(t.clone(), shapes.clone(), Scope::Routed).unwrap();
    for parts in [1, 16, 256] {
        let mut got = s
            .check_windows(&s.windows_of(parts), &Job::default())
            .unwrap()
            .violations;
        got.sort();
        assert_eq!(got, want, "parts {parts}");
    }
    let mut got = Vec::new();
    for w in s.windows_of(256) {
        got.extend(s.check_window_with(w, 0).unwrap().violations);
    }
    got.sort();
    assert_eq!(got, want);
    // An engine that gets the metal above by an edit.
    let (metal, rest): (Vec<Shape>, Vec<Shape>) = shapes.iter().partition(|s| s.layer == M3);
    let (mut e, _) = Engine::build(t, rest, Scope::Routed).unwrap();
    e.edit(&[], &metal);
    let mut got = sc_drc::check_full(&e, Partition::Adaptive).unwrap();
    got.sort();
    assert_eq!(got, want);
}

#[test]
fn the_reach_of_an_edit_of_the_metal_covers_the_pairs_it_changes() {
    for (table, layer) in [
        (non_zero(80), M3),
        (except(80, 0, Some(EnclosureSide::Below)), M2),
    ] {
        let t = tech(vec![table]);
        // A long wire that ends flush with the left edge of the upper cut, then a wider piece
        // over the cut.
        let base = vec![lo(1, 0, 0), up(2, 130, 0), wire(layer, 2, 130, 0, 3000, 60)];
        let add = wire(layer, 2, 120, -5, 200, 65);
        assert_eq!(found(&t, &base), []);
        let mut after = base.clone();
        after.push(add);
        let v = found(&t, &after);
        assert_eq!(v, [rect(60, 0, 130, 60)]);
        let mut s = Store::build(t.clone(), base, Scope::Routed).unwrap();
        let (_, dirty) = s.edit_rects(&[], &[add]);
        let m = t.edit_reach(V2.into());
        let at = v[0].lo;
        assert!(
            dirty.iter().any(|d| d.lo.x - m <= at.x
                && at.x <= d.hi.x + m
                && d.lo.y - m <= at.y
                && at.y <= d.hi.y + m),
            "{dirty:?}"
        );
    }
}
