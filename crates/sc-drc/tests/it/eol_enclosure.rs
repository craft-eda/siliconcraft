//! The enclosures at line ends of `LEF58_ENCLOSUREWITHEOL`: a legal and an illegal layout per
//! clause, with invented values. 1000 DBU per micron. The rules are those of `m2`, which is
//! horizontal and 100 wide, with the cut layer `v1` below and `v2` above; a cut is 60 by 60.

use craft_core::geom::{Point, Rect};
use craft_db::library::{
    CutClass, Direction, EnclosureSide, EolEnclosure, EolEnclosureNeed, Layer, LayerKind,
    LayerRules,
};
use craft_kernel::Job;
use sc_drc::shape::rect;
use sc_drc::{Class, Engine, Measure, Partition, Rule, Scope, Shape, Store, Tech};

use crate::common::wire;

const V1: u16 = 1;
const M2: u16 = 2;
const V2: u16 = 3;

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

fn rules_of(rules: Vec<EolEnclosure>) -> Vec<LayerRules> {
    let mut r = vec![LayerRules::default(); 5];
    r[2].eol_enclosures = rules;
    for l in [1, 3] {
        for (name, width, length) in [("sq", 60, 60), ("bar", 60, 140)] {
            r[l].cut_classes.push(CutClass {
                name: name.to_owned(),
                width,
                length: Some(length),
                cuts: None,
            });
        }
    }
    r
}

fn tech(rules: Vec<EolEnclosure>) -> Tech {
    Tech::new(&layers(), &rules_of(rules), 1000, 0).0
}

/// A rule for line ends under 120 with the pairs (spacing, enclosure).
fn spacings(pairs: &[(i32, i32)]) -> EolEnclosure {
    EolEnclosure {
        eol_width: 120,
        mask: None,
        cut_within: None,
        except_no_cut: None,
        cut_class: None,
        side: None,
        need: EolEnclosureNeed::Spacings(pairs.to_vec()),
    }
}

/// `ENCLOSURESPACING 0 50`: 50 at every line end.
fn always() -> EolEnclosure {
    spacings(&[(0, 50)])
}

/// A wire of `m2` of net `net` from `x0` to `x1`, 100 wide with its lower edge at `y`.
fn m2(net: u32, x0: i32, x1: i32, y: i32) -> Shape {
    wire(M2, net, x0, y, x1, y + 100)
}

/// A square cut of net `net` on `layer` with its lower left corner at (`x`, 20).
fn cut(layer: u16, net: u32, x: i32) -> Shape {
    wire(layer, net, x, 20, x + 60, 80)
}

fn whole(t: &Tech, shapes: &[Shape]) -> Vec<(Rule, u16, Rect, Option<Measure>)> {
    let (e, _) = Engine::build(t.clone(), shapes.to_vec(), Scope::Routed).unwrap();
    sc_drc::check_full(&e, Partition::Adaptive)
        .unwrap()
        .into_iter()
        .map(|v| (v.rule, v.layer, v.rect, v.measure))
        .collect()
}

/// The line end enclosure violations of the layout: cut rectangle, asked and found.
fn found(t: &Tech, shapes: &[Shape]) -> Vec<(Rect, i64, i64)> {
    whole(t, shapes)
        .into_iter()
        .filter(|v| v.0 == Rule::LineEndEnclosure)
        .map(|v| {
            assert_eq!(v.1, M2);
            let Some(Measure::Spacing { required, value }) = v.3 else {
                panic!("{:?}", v.3)
            };
            (v.2, required, value)
        })
        .collect()
}

/// The square cut at `x`, short of `required` with `value`.
fn short(x: i32, required: i64, value: i64) -> Vec<(Rect, i64, i64)> {
    vec![(rect(x, 20, x + 60, 80), required, value)]
}

/// A wire from 0 to 600 with a cut of `v1` whose right side is `enc` from its end; the left
/// end is far.
fn end_of(enc: i32) -> Vec<Shape> {
    vec![m2(1, 0, 600, 0), cut(V1, 1, 600 - 60 - enc)]
}

/// [`end_of`] with a wire of another net `gap` beyond the end, `length` long.
fn facing(enc: i32, gap: i32, length: i32) -> Vec<Shape> {
    let mut s = end_of(enc);
    s.push(m2(2, 600 + gap, 600 + gap + length, 0));
    s
}

#[test]
fn a_cut_short_of_the_enclosure_at_a_line_end_is_a_violation() {
    let t = tech(vec![always()]);
    assert_eq!(found(&t, &end_of(50)), []);
    assert_eq!(found(&t, &end_of(49)), short(491, 50, 49));
    // At the other end.
    assert_eq!(
        found(&t, &[m2(1, 0, 600, 0), cut(V1, 1, 10)]),
        short(10, 50, 10)
    );
    // A cut that sticks out of the line end.
    assert_eq!(found(&t, &end_of(-10)), short(550, 50, -10));
    // The cut of the layer above.
    assert_eq!(
        found(&t, &[m2(1, 0, 600, 0), cut(V2, 1, 510)]),
        short(510, 50, 30)
    );
    // A cut of another net on the same place is not held by this metal.
    assert_eq!(found(&t, &[m2(1, 0, 600, 0), cut(V1, 2, 510)]), []);
}

#[test]
fn only_an_edge_under_the_width_between_two_convex_corners_is_a_line_end() {
    let t = tech(vec![always()]);
    // The wire is 120 wide: its end is no line end.
    let wide = [wire(M2, 1, 0, 0, 600, 120), cut(V1, 1, 510)];
    assert_eq!(found(&t, &wide), []);
    // The end of the wire beside a part that goes on has a concave corner.
    let step = [
        m2(1, 0, 600, 0),
        wire(M2, 1, 500, 50, 800, 150),
        cut(V1, 1, 510),
    ];
    assert_eq!(found(&t, &step), []);
}

#[test]
fn a_via_pad_alone_is_all_line_ends_until_it_is_as_long_as_the_width() {
    let t = tech(vec![always()]);
    let c = wire(V1, 1, 20, 20, 80, 80);
    assert_eq!(
        found(&t, &[m2(1, 0, 100, 0), c]),
        vec![(rect(20, 20, 80, 80), 50, 20)]
    );
    // 50 past the cut at both ends, and longer than the width, so its sides are no line ends.
    assert_eq!(found(&t, &[m2(1, -30, 130, 0), c]), []);
    // Past the cut at one end only.
    assert_eq!(
        found(&t, &[m2(1, 0, 200, 0), c]),
        vec![(rect(20, 20, 80, 80), 50, 20)]
    );
    // Narrow metal along the other way: 50 at the ends, but only 100 long, so the sides,
    // 20 from the cut, are line ends.
    let t = tech(vec![spacings(&[(0, 50)])]);
    let tall = wire(M2, 1, 0, -30, 100, 130);
    assert_eq!(found(&t, &[tall, c]), []);
}

#[test]
fn except_line_end_spacing_exempts_the_exact_gap_only() {
    let rule = EolEnclosure {
        need: EolEnclosureNeed::ExceptSpacing {
            enclosure: 50,
            spacing: 150,
        },
        ..always()
    };
    let t = tech(vec![rule]);
    assert_eq!(found(&t, &facing(30, 150, 300)), []);
    assert_eq!(found(&t, &facing(30, 149, 300)), short(510, 50, 30));
    assert_eq!(found(&t, &facing(30, 151, 300)), short(510, 50, 30));
    assert_eq!(found(&t, &end_of(30)), short(510, 50, 30));
    assert_eq!(found(&t, &facing(50, 149, 300)), []);
    // The nearest metal in front is the line end spacing.
    let mut two = facing(30, 100, 20);
    two.push(m2(3, 750, 900, 0));
    assert_eq!(found(&t, &two), short(510, 50, 30));
}

#[test]
fn enclosure_spacing_takes_the_largest_spacing_below_the_gap() {
    // Spacings in any order.
    let t = tech(vec![spacings(&[(200, 60), (100, 40)])]);
    assert_eq!(found(&t, &facing(30, 100, 300)), []);
    assert_eq!(found(&t, &facing(30, 101, 300)), short(510, 40, 30));
    assert_eq!(found(&t, &facing(30, 200, 300)), short(510, 40, 30));
    assert_eq!(found(&t, &facing(30, 201, 300)), short(510, 60, 30));
    assert_eq!(found(&t, &end_of(30)), short(510, 60, 30));
    assert_eq!(found(&t, &facing(50, 150, 300)), []);
    assert_eq!(found(&t, &facing(50, 250, 300)), short(490, 60, 50));
    // Metal that only the corner of the line end sees is not in front of it.
    let mut beside = end_of(30);
    beside.push(m2(2, 650, 900, 100));
    assert_eq!(found(&t, &beside), short(510, 60, 30));
}

#[test]
fn cut_within_asks_for_the_rule_only_with_another_cut_on_the_metal() {
    let rule = EolEnclosure {
        cut_within: Some(100),
        ..always()
    };
    let t = tech(vec![rule]);
    assert_eq!(found(&t, &end_of(30)), []);
    let with = |c: Shape| {
        let mut s = end_of(30);
        s.push(c);
        found(&t, &s)
    };
    // 99 and 100 to the left of the cut at 510.
    assert_eq!(with(cut(V1, 1, 351)), short(510, 50, 30));
    assert_eq!(with(cut(V1, 1, 350)), []);
    // A cut of the other side of the metal counts, too.
    assert_eq!(with(cut(V2, 1, 351)), short(510, 50, 30));
    // A cut of another net is not on the metal.
    assert_eq!(with(cut(V2, 2, 351)), []);
}

#[test]
fn except_no_cut_exempts_a_long_neighbour_without_a_cut_near() {
    let rule = EolEnclosure {
        except_no_cut: Some((400, 300)),
        ..always()
    };
    let t = tech(vec![rule]);
    assert_eq!(found(&t, &facing(30, 150, 300)), []);
    assert_eq!(found(&t, &facing(30, 150, 299)), short(510, 50, 30));
    assert_eq!(found(&t, &end_of(30)), short(510, 50, 30));
    // A neighbour as far as the distance is no neighbour.
    assert_eq!(found(&t, &facing(30, 400, 300)), short(510, 50, 30));
    let with = |c: Shape| {
        let mut s = facing(30, 150, 600);
        s.push(c);
        found(&t, &s)
    };
    // The cut at 510 ends at 570. A cut of the neighbour 399 and 400 from it.
    for layer in [V1, V2] {
        assert_eq!(with(cut(layer, 2, 969)).first(), short(510, 50, 30).first());
        assert!(!with(cut(layer, 2, 970)).contains(&short(510, 50, 30)[0]));
    }
    // With a side, only the cuts of that side count.
    let t = tech(vec![EolEnclosure {
        side: Some(EnclosureSide::Below),
        except_no_cut: Some((400, 300)),
        ..always()
    }]);
    let mut s = facing(30, 150, 600);
    s.push(cut(V2, 2, 800));
    assert!(!found(&t, &s).contains(&short(510, 50, 30)[0]));
    // With a class, only the cuts of that class count.
    let t = tech(vec![EolEnclosure {
        cut_class: Some("sq".to_owned()),
        except_no_cut: Some((400, 300)),
        ..always()
    }]);
    let mut s = facing(30, 150, 600);
    s.push(wire(V1, 2, 800, 20, 940, 80));
    assert!(!found(&t, &s).contains(&short(510, 50, 30)[0]));
    s.push(cut(V2, 2, 760));
    assert!(found(&t, &s).contains(&short(510, 50, 30)[0]));
}

#[test]
fn a_rule_of_a_cut_class_or_a_side_holds_for_its_cuts_only() {
    let t = tech(vec![EolEnclosure {
        cut_class: Some("bar".to_owned()),
        ..always()
    }]);
    assert_eq!(found(&t, &end_of(30)), []);
    let bar = [m2(1, 0, 600, 0), wire(V1, 1, 430, 20, 570, 80)];
    assert_eq!(found(&t, &bar), vec![(rect(430, 20, 570, 80), 50, 30)]);
    for (side, hit, other) in [
        (EnclosureSide::Below, V1, V2),
        (EnclosureSide::Above, V2, V1),
    ] {
        let t = tech(vec![EolEnclosure {
            side: Some(side),
            ..always()
        }]);
        assert_eq!(
            found(&t, &[m2(1, 0, 600, 0), cut(hit, 1, 510)]),
            short(510, 50, 30),
            "{side:?}"
        );
        assert_eq!(found(&t, &[m2(1, 0, 600, 0), cut(other, 1, 510)]), []);
    }
}

#[test]
fn every_rule_is_a_condition_of_its_own_and_a_cut_is_reported_once() {
    let t = tech(vec![always(), spacings(&[(100, 80)])]);
    assert_eq!(found(&t, &end_of(30)), short(510, 80, 30));
    assert_eq!(found(&t, &facing(60, 90, 300)), []);
    assert_eq!(found(&t, &facing(30, 90, 300)), short(510, 50, 30));
}

#[test]
fn a_fixed_cut_at_a_fixed_line_end_is_not_reported() {
    let t = tech(vec![always()]);
    let fixed = |mut s: Shape| {
        s.class = Class::Fixed;
        s
    };
    let all: Vec<Shape> = end_of(30).into_iter().map(fixed).collect();
    assert_eq!(found(&t, &all), []);
    let via_on_pin = [fixed(m2(1, 0, 600, 0)), cut(V1, 1, 510)];
    assert_eq!(found(&t, &via_on_pin), short(510, 50, 30));
}

#[test]
fn a_mask_rule_holds_for_every_metal_and_is_reported_by_a_note_of_its_own() {
    let notes = |mask| {
        let rules = rules_of(vec![EolEnclosure { mask, ..always() }]);
        Tech::new(&layers(), &rules, 1000, 0)
            .1
            .iter()
            .map(|d| (d.code().as_str().to_owned(), d.message.clone()))
            .collect::<Vec<_>>()
    };
    assert_eq!(notes(None), []);
    let got = notes(Some(2));
    assert_eq!(got.len(), 1, "{got:?}");
    assert_eq!(got[0].0, "DRC0108");
    assert!(got[0].1.contains("`m2`"), "{got:?}");
    let t = tech(vec![EolEnclosure {
        mask: Some(2),
        ..always()
    }]);
    assert_eq!(found(&t, &end_of(30)), short(510, 50, 30));
}

/// Cells of one pattern of each clause: a cut at a line end, the metal in front at a gap, a cut
/// on that metal and another cut on the own metal, at gaps that vary from cell to cell.
fn cells(n: i32) -> Vec<Shape> {
    let mut out = Vec::new();
    for k in 0..n {
        let (x, y, net) = ((k % 16) * 2000, (k / 16) * 400, 3 * k.cast_unsigned());
        let gap = 90 + 17 * (k % 11);
        out.push(wire(M2, net + 1, x, y, x + 600, y + 100));
        out.push(wire(V1, net + 1, x + 510, y + 20, x + 570, y + 80));
        out.push(wire(
            V2,
            net + 1,
            x + 320 + 10 * (k % 7),
            y + 20,
            x + 380 + 10 * (k % 7),
            y + 80,
        ));
        let at = x + 600 + gap;
        out.push(wire(M2, net + 2, at, y, at + 250 + 20 * (k % 5), y + 100));
        if k % 3 == 0 {
            let c = at + 40 + 30 * (k % 6);
            out.push(wire(V1, net + 2, c, y + 20, c + 60, y + 80));
        }
    }
    out
}

fn mixed() -> Tech {
    tech(vec![
        EolEnclosure {
            cut_within: Some(150),
            except_no_cut: Some((300, 300)),
            ..spacings(&[(150, 50), (220, 60)])
        },
        EolEnclosure {
            need: EolEnclosureNeed::ExceptSpacing {
                enclosure: 40,
                spacing: 141,
            },
            ..always()
        },
    ])
}

#[test]
fn the_tiled_check_of_line_ends_equals_the_check_of_one_engine() {
    let t = mixed();
    let shapes = cells(400);
    let (e, _) = Engine::build(t.clone(), shapes.clone(), Scope::Routed).unwrap();
    let mut want = sc_drc::check_full(&e, Partition::Adaptive).unwrap();
    want.sort();
    let n = want
        .iter()
        .filter(|v| v.rule == Rule::LineEndEnclosure)
        .count();
    assert!(n > 100, "{n}");
    let s = Store::build(t, shapes, Scope::Routed).unwrap();
    for parts in [1, 16, 256] {
        let windows = s.windows_of(parts);
        let mut got = s
            .check_windows(&windows, &Job::default())
            .unwrap()
            .violations;
        got.sort();
        assert_eq!(got, want, "parts {parts}");
    }
    // A window that gathers no halo asks for what it misses.
    let mut got = Vec::new();
    for w in s.windows_of(256) {
        got.extend(s.check_window_with(w, 0).unwrap().violations);
    }
    got.sort();
    assert_eq!(got, want);
}

/// Each violation that an added shape creates or removes lies within the reach of an edit of
/// the shape, or of the polygons the edit built again.
#[test]
fn the_reach_of_an_edit_covers_every_line_end_it_changes() {
    let t = mixed();
    let base = vec![
        m2(1, 0, 600, 0),
        cut(V1, 1, 510),
        cut(V2, 1, 420),
        // Short and near: no exemption.
        m2(2, 800, 900, 0),
    ];
    // Longer metal in front, a cut on it, and metal nearer the line end.
    let edits = [
        m2(2, 900, 1600, 0),
        cut(V1, 2, 800),
        m2(3, 741, 760, 0),
        cut(V2, 2, 820),
    ];
    let mut shapes = base;
    let mut changed = 0;
    for add in edits {
        let before = whole(&t, &shapes);
        let mut s = Store::build(t.clone(), shapes.clone(), Scope::Routed).unwrap();
        let (_, dirty) = s.edit_rects(&[], &[add]);
        shapes.push(add);
        let after = whole(&t, &shapes);
        let differ: Vec<_> = before
            .iter()
            .filter(|v| !after.contains(v))
            .chain(after.iter().filter(|v| !before.contains(v)))
            .filter(|v| v.0 == Rule::LineEndEnclosure)
            .collect();
        changed += differ.len();
        let m = t.edit_reach(usize::from(M2));
        for v in differ {
            assert!(
                dirty.iter().any(|d| {
                    d.lo.x - m <= v.2.lo.x
                        && v.2.lo.x <= d.hi.x + m
                        && d.lo.y - m <= v.2.lo.y
                        && v.2.lo.y <= d.hi.y + m
                }),
                "{v:?} {dirty:?}"
            );
        }
    }
    assert!(changed >= 2, "{changed}");
}
