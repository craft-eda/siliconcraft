//! `ADJACENTCUTS` of a cut layer: a legal and an illegal layout per clause, with invented
//! values. 1000 DBU per micron. The stack is `m1` (vertical), `v1`, `m2` (horizontal); the
//! rules are on `v1`. Cuts are 60 by 60.

use std::collections::BTreeSet;

use craft_core::geom::{Point, Rect};
use craft_db::library::{
    AdjacentCuts, AdjacentEnclosure, AdjacentPrl, CutClass, CutSpacing, Direction, EnclosureSide,
    Layer, LayerKind, LayerRules, Spacing, SpacingRule,
};
use craft_kernel::Job;
use sc_drc::shape::rect;
use sc_drc::{Class, Engine, Owner, Partition, Scope, Shape, Store, Tech};

use crate::common::wire;

const M1: u16 = 0;
const V1: u16 = 1;
const M2: u16 = 2;
/// The code of an adjacent cut violation.
const CODE: &str = "DRC0024";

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
        l("m1", LayerKind::Routing, Some(Direction::Vertical), 60),
        l("v1", LayerKind::Cut, None, 60),
        l("m2", LayerKind::Routing, Some(Direction::Horizontal), 60),
    ]
}

/// A rule: a cut with `cuts` adjacent cuts closer than `within` asks `spacing`.
fn rule(spacing: i32, cuts: u8, within: i32) -> AdjacentCuts {
    AdjacentCuts {
        spacing,
        center_to_center: false,
        cuts,
        within,
        except_same_pg: false,
        enclosure: None,
        cut_class: None,
        to_all: false,
        prl: None,
    }
}

/// `ENCLOSURE e` of both metals.
fn enclosure(e: i32) -> AdjacentEnclosure {
    AdjacentEnclosure {
        side: None,
        enclosure: e,
        any_cut: false,
        except_same_metal: false,
        mask: None,
        width: None,
    }
}

fn rules_of(rules: Vec<AdjacentCuts>) -> Vec<LayerRules> {
    let mut r = vec![LayerRules::default(); 3];
    r[1].adjacent_cuts = rules;
    r
}

fn tech(rules: Vec<AdjacentCuts>) -> Tech {
    Tech::new(&layers(), &rules_of(rules), 1000, 0).0
}

fn enclosed(e: AdjacentEnclosure) -> Tech {
    tech(vec![AdjacentCuts {
        enclosure: Some(e),
        ..rule(150, 2, 120)
    }])
}

/// A cut of net `net` with its lower left corner at (`x`, `y`).
fn cut(net: u32, x: i32, y: i32) -> Shape {
    wire(V1, net, x, y, x + 60, y + 60)
}

fn all(t: &Tech, shapes: &[Shape]) -> Vec<sc_drc::Violation> {
    let (e, _) = Engine::build(t.clone(), shapes.to_vec(), Scope::Routed).unwrap();
    sc_drc::check_full(&e, Partition::Adaptive).unwrap()
}

/// The markers of the adjacent cut violations. Each is on `v1` and has no measure.
fn found(t: &Tech, shapes: &[Shape]) -> Vec<Rect> {
    all(t, shapes)
        .into_iter()
        .filter(|v| v.rule.code().as_str() == CODE)
        .map(|v| {
            assert_eq!((v.layer, v.measure), (V1, None), "{v:?}");
            v.rect
        })
        .collect()
}

/// Three cuts in a row of three nets, `gap` apart: the middle one has two neighbours.
fn row(gap: i32) -> Vec<Shape> {
    let p = 60 + gap;
    vec![cut(1, 0, 0), cut(2, p, 0), cut(3, 2 * p, 0)]
}

/// The two markers of [`row`]: the middle cut against each end.
fn row_found(gap: i32) -> Vec<Rect> {
    let p = 60 + gap;
    vec![rect(60, 0, p, 60), rect(p + 60, 0, 2 * p, 60)]
}

#[test]
fn a_cut_with_two_neighbours_asks_the_spacing_of_the_rule() {
    let t = tech(vec![rule(150, 2, 120)]);
    assert_eq!(found(&t, &row(100)), row_found(100));
    // A pair has one neighbour each, however close.
    assert_eq!(found(&t, &row(100)[..2]), []);
    assert_eq!(found(&tech(Vec::new()), &row(100)), []);
}

#[test]
fn a_neighbour_is_closer_than_within() {
    let t = tech(vec![rule(150, 2, 120)]);
    assert_eq!(found(&t, &row(119)), row_found(119));
    assert_eq!(found(&t, &row(120)), []);
}

#[test]
fn the_spacing_of_the_rule_is_met_at_its_value() {
    let t = tech(vec![rule(150, 2, 200)]);
    assert_eq!(found(&t, &row(149)), row_found(149));
    assert_eq!(found(&t, &row(150)), []);
}

#[test]
fn the_cut_asks_the_spacing_of_a_cut_that_is_no_neighbour() {
    // The first cut has two neighbours at 50, which are 70 from each other and so no
    // neighbours; the last is 130 from the first.
    let t = tech(vec![rule(150, 2, 60)]);
    let shapes = [
        cut(1, 0, 0),
        cut(2, 110, 0),
        cut(3, 0, 110),
        cut(4, -190, 0),
    ];
    assert_eq!(
        found(&t, &shapes),
        [
            rect(-130, 0, 0, 60),
            rect(0, 60, 60, 110),
            rect(60, 0, 110, 60)
        ]
    );
}

#[test]
fn a_rule_of_three_leaves_a_cut_with_two_neighbours() {
    let t = tech(vec![rule(150, 3, 120)]);
    assert_eq!(found(&t, &row(100)), []);
    let mut shapes = row(100);
    shapes.push(cut(4, 160, 160));
    assert_eq!(
        found(&t, &shapes),
        [
            rect(60, 0, 160, 60),
            rect(160, 60, 220, 160),
            rect(220, 0, 320, 60)
        ]
    );
}

#[test]
fn the_distance_of_a_neighbour_is_euclidean() {
    let t = tech(vec![rule(100, 2, 100)]);
    // The cut at the corner is 60 and 80 away: exactly 100.
    let at = |dx| vec![cut(1, 0, 0), cut(2, 110, 0), cut(3, -60 - dx, -140)];
    assert_eq!(found(&t, &at(60)), []);
    assert_eq!(
        found(&t, &at(59)),
        [rect(-59, -80, 0, 0), rect(60, 0, 110, 60)]
    );
}

#[test]
fn centertocenter_measures_from_the_centres() {
    let t = tech(vec![AdjacentCuts {
        center_to_center: true,
        ..rule(200, 2, 170)
    }]);
    // The centres are 60 + gap apart.
    assert_eq!(found(&t, &row(109)), row_found(109));
    assert_eq!(found(&t, &row(110)), []);
    let t = tech(vec![AdjacentCuts {
        center_to_center: true,
        ..rule(170, 2, 200)
    }]);
    assert_eq!(found(&t, &row(109)), row_found(109));
    assert_eq!(found(&t, &row(110)), []);
}

#[test]
fn equal_cuts_of_one_net_are_one_neighbour() {
    let t = tech(vec![rule(150, 2, 120)]);
    assert_eq!(
        found(&t, &[cut(1, 0, 0), cut(2, 160, 0), cut(2, 160, 0)]),
        []
    );
    // An obstruction cut on the metal of the net is the cut of the net.
    let obstruction = Shape {
        owner: Owner::Obstruction(0),
        class: Class::Fixed,
        ..cut(2, 160, 0)
    };
    let metal = wire(M2, 2, 160, 0, 220, 60);
    let shapes = [cut(1, 0, 0), cut(2, 160, 0), obstruction, metal];
    assert_eq!(found(&t, &shapes), []);
}

/// The classic statement, in a layer rule.
fn classic(same_net: bool, except_same_pg: bool) -> Tech {
    let mut r = vec![LayerRules::default(); 3];
    r[1].spacing.push(Spacing {
        min: 150,
        rule: SpacingRule::Cut {
            center_to_center: false,
            same_net,
            kind: CutSpacing::AdjacentCuts {
                cuts: 2,
                within: 120,
                except_same_pg,
            },
        },
    });
    let (t, notes) = Tech::new(&layers(), &r, 1000, 0);
    assert_eq!(notes, []);
    t
}

#[test]
fn the_classic_statement_is_checked() {
    let t = classic(false, false);
    assert_eq!(found(&t, &row(100)), row_found(100));
    assert_eq!(found(&t, &row(150)), []);
}

#[test]
fn a_classic_samenet_rule_counts_the_cuts_of_its_net() {
    let t = classic(true, false);
    assert_eq!(found(&t, &row(100)), []);
    let one: Vec<Shape> = row(100)
        .into_iter()
        .map(|s| Shape {
            owner: Owner::Net(1),
            ..s
        })
        .collect();
    assert_eq!(found(&t, &one), row_found(100));
}

#[test]
fn except_same_pg_net_leaves_out_the_cuts_of_one_supply_net() {
    let mut t = tech(vec![AdjacentCuts {
        except_same_pg: true,
        ..rule(150, 2, 120)
    }]);
    let one: Vec<Shape> = row(100)
        .into_iter()
        .map(|s| Shape {
            owner: Owner::Net(7),
            ..s
        })
        .collect();
    assert!(t.wants_supply_nets());
    // A signal net.
    assert_eq!(found(&t, &one), row_found(100));
    t.supply_nets = BTreeSet::from([7]);
    assert_eq!(found(&t, &one), []);
    // Cuts of other nets are not excepted.
    assert_eq!(found(&t, &row(100)), row_found(100));
}

/// The pads of the cut at (`x`, 0) of net `net`: `m2` reaching `m2x` past it left and right
/// and `m1` reaching `m1y` past it below and above.
fn pads(net: u32, x: i32, m1y: i32, m2x: i32) -> [Shape; 2] {
    [
        wire(M1, net, x, -m1y, x + 60, 60 + m1y),
        wire(M2, net, x - m2x, 0, x + 60 + m2x, 60),
    ]
}

/// [`row`] of 100 with the pads of each cut.
fn padded(over: [(i32, i32); 3]) -> Vec<Shape> {
    let mut s = row(100);
    for (k, (m1y, m2x)) in over.into_iter().enumerate() {
        let n = u32::try_from(k).unwrap();
        s.extend(pads(n + 1, 160 * i32::try_from(k).unwrap(), m1y, m2x));
    }
    s
}

#[test]
fn a_cut_with_the_enclosure_of_the_clause_is_left() {
    let t = enclosed(enclosure(20));
    assert_eq!(found(&t, &padded([(20, 20); 3])), []);
    // No metal at all is too little.
    assert_eq!(found(&t, &row(100)), row_found(100));
    // The middle cut decides: one short side of either metal.
    for short in [(19, 20), (20, 19)] {
        assert_eq!(
            found(&t, &padded([(20, 20), short, (20, 20)])),
            row_found(100),
            "{short:?}"
        );
    }
    // The ends have one neighbour, and without ANYCUT their enclosure is of no matter.
    assert_eq!(found(&t, &padded([(0, 0), (20, 20), (0, 0)])), []);
}

#[test]
fn the_enclosure_is_along_the_preferred_direction() {
    let t = enclosed(enclosure(20));
    let mut s = padded([(20, 20); 3]);
    // Wide across `m2` but flush along it: short.
    s.retain(|x| !(x.layer == M2 && x.owner == Owner::Net(2)));
    s.push(wire(M2, 2, 160, -20, 220, 80));
    assert_eq!(found(&t, &s), row_found(100));
}

#[test]
fn above_and_below_look_at_one_metal() {
    for (side, short, other) in [
        (EnclosureSide::Below, (19, 20), (20, 19)),
        (EnclosureSide::Above, (20, 19), (19, 20)),
    ] {
        let t = enclosed(AdjacentEnclosure {
            side: Some(side),
            ..enclosure(20)
        });
        let of = |middle| padded([(20, 20), middle, (20, 20)]);
        assert_eq!(found(&t, &of(short)), row_found(100), "{side:?}");
        assert_eq!(found(&t, &of(other)), [], "{side:?}");
    }
}

#[test]
fn anycut_looks_at_the_neighbours_too() {
    let t = enclosed(AdjacentEnclosure {
        any_cut: true,
        ..enclosure(20)
    });
    assert_eq!(found(&t, &padded([(20, 20); 3])), []);
    assert_eq!(
        found(&t, &padded([(20, 19), (20, 20), (20, 20)])),
        row_found(100)
    );
}

#[test]
fn metalwidth_holds_the_rule_to_narrow_metal() {
    let t = |w| {
        enclosed(AdjacentEnclosure {
            side: Some(EnclosureSide::Above),
            width: Some(w),
            ..enclosure(20)
        })
    };
    // The `m2` of the middle cut is 60 wide.
    let s = padded([(20, 20), (20, 19), (20, 20)]);
    assert_eq!(found(&t(60), &s), row_found(100));
    assert_eq!(found(&t(59), &s), []);
}

#[test]
fn metalmask_holds_for_every_mask_and_says_so() {
    let e = AdjacentEnclosure {
        mask: Some(1),
        ..enclosure(20)
    };
    let r = rules_of(vec![AdjacentCuts {
        enclosure: Some(e),
        ..rule(150, 2, 120)
    }]);
    let (t, notes) = Tech::new(&layers(), &r, 1000, 0);
    let codes: Vec<_> = notes.iter().map(|d| d.code().as_str().to_owned()).collect();
    assert_eq!(codes, ["DRC0109"]);
    assert!(
        notes[0].message.contains("layer `v1`"),
        "{}",
        notes[0].message
    );
    assert_eq!(found(&t, &row(100)), row_found(100));
}

#[test]
fn except_same_metal_counts_the_cuts_of_one_metal_once() {
    let t = enclosed(AdjacentEnclosure {
        side: Some(EnclosureSide::Above),
        except_same_metal: true,
        ..enclosure(20)
    });
    // Three separate metals: two neighbours.
    assert_eq!(found(&t, &row(100)), row_found(100));
    // One `m2` under all three: the others do not exist for any of them.
    let mut one: Vec<Shape> = row(100)
        .into_iter()
        .map(|s| Shape {
            owner: Owner::Net(1),
            ..s
        })
        .collect();
    one.push(wire(M2, 1, 0, 0, 380, 60));
    assert_eq!(found(&t, &one), []);
    // One `m2` under the first two: the first does not exist for the middle one.
    let mut two = row(100);
    two.push(wire(M2, 9, 0, 0, 200, 60));
    assert_eq!(found(&t, &two), []);
}

#[test]
fn except_same_metal_counts_the_neighbours_of_one_metal_as_one() {
    let t = tech(vec![AdjacentCuts {
        enclosure: Some(AdjacentEnclosure {
            side: Some(EnclosureSide::Above),
            except_same_metal: true,
            ..enclosure(20)
        }),
        ..rule(150, 3, 120)
    }]);
    // The second cut has the first and two on its right.
    let mut s = vec![
        cut(1, 0, 0),
        cut(2, 160, 0),
        cut(3, 260, 80),
        cut(4, 260, -80),
    ];
    assert_eq!(found(&t, &s).len(), 3);
    // One `m2` over the two on the right, clear of the second.
    s.push(wire(M2, 9, 300, -80, 320, 140));
    assert_eq!(found(&t, &s), []);
}

/// The classes `sq` (60 by 60) and `bar` (60 by 140) on `v1`.
fn classed(to_all: bool) -> Tech {
    let mut r = rules_of(vec![AdjacentCuts {
        cut_class: Some(0),
        to_all,
        ..rule(150, 2, 120)
    }]);
    r[1].cut_classes = [("sq", 60), ("bar", 140)]
        .into_iter()
        .map(|(name, length)| CutClass {
            name: name.to_owned(),
            width: 60,
            length: Some(length),
            cuts: None,
        })
        .collect();
    Tech::new(&layers(), &r, 1000, 0).0
}

#[test]
fn cutclass_holds_between_cuts_of_the_class_or_to_all() {
    assert_eq!(found(&classed(false), &row(100)), row_found(100));
    // The right cut is a bar: the middle one has one neighbour of the class.
    let mut s = row(100);
    s[2].rect = rect(320, 0, 380, 140);
    assert_eq!(found(&classed(false), &s), []);
    assert_eq!(found(&classed(true), &s), row_found(100));
    // A bar in the middle is not of the class.
    let mut s = row(100);
    s[1].rect = rect(160, 0, 220, 140);
    assert_eq!(found(&classed(true), &s), []);
}

fn prl(p: i32, horizontal: Option<bool>) -> Tech {
    tech(vec![AdjacentCuts {
        prl: Some(AdjacentPrl { prl: p, horizontal }),
        ..rule(150, 2, 120)
    }])
}

/// A cut with a neighbour 100 to the right and one 100 above, each `off` out of line.
fn staggered(off: i32) -> Vec<Shape> {
    vec![cut(1, 0, 0), cut(2, 160, off), cut(3, off, 160)]
}

#[test]
fn prl_leaves_out_cuts_in_line() {
    let t = prl(0, None);
    assert_eq!(found(&t, &staggered(0)), []);
    assert_eq!(
        found(&t, &staggered(1)),
        [rect(1, 60, 60, 160), rect(60, 1, 160, 60)]
    );
    assert_eq!(found(&t, &row(100)), []);
}

#[test]
fn prl_is_a_run_length_above_the_value() {
    // 40 out of line leaves a run length of 20.
    assert_eq!(found(&prl(19, None), &staggered(40)).len(), 2);
    assert_eq!(found(&prl(20, None), &staggered(40)), []);
    // Apart along both axes by 10: a run length of -10.
    assert_eq!(found(&prl(-11, None), &staggered(70)).len(), 2);
    assert_eq!(found(&prl(-10, None), &staggered(70)), []);
}

#[test]
fn prl_of_one_direction_measures_across_it() {
    // Two neighbours beside each other along x, above and below the first cut: run length in x.
    let s = vec![cut(1, 0, 0), cut(2, 20, 160), cut(3, -20, -160)];
    assert_eq!(found(&prl(0, Some(true)), &s).len(), 2);
    assert_eq!(found(&prl(0, Some(false)), &s), []);
    assert_eq!(found(&prl(0, None), &s).len(), 2);
}

#[test]
fn prl_of_one_direction_leaves_out_the_cuts_in_line_along_it() {
    // The cuts of a column are in line along y: left out when y is looked at.
    let column = vec![cut(1, 0, 0), cut(2, 0, 160), cut(3, 0, -160)];
    assert_eq!(found(&prl(-101, Some(true)), &column).len(), 2);
    assert_eq!(found(&prl(-101, Some(false)), &column), []);
    assert_eq!(found(&prl(-101, None), &column), []);
    // The cuts of a row are in line along x.
    assert_eq!(found(&prl(-101, Some(false)), &row(100)).len(), 2);
    assert_eq!(found(&prl(-101, Some(true)), &row(100)), []);
    assert_eq!(found(&prl(-101, None), &row(100)), []);
    // A cut in the column and one out of the row, too far from each other: both count along x.
    let mixed = vec![cut(1, 0, 0), cut(2, 0, 160), cut(3, 160, -30)];
    assert_eq!(found(&prl(-101, Some(true)), &mixed).len(), 2);
}

#[test]
fn a_pair_of_fixed_cuts_is_reported_only_when_a_routed_cut_makes_them_adjacent() {
    let t = tech(vec![rule(150, 2, 120)]);
    let fixed = |mut s: Shape| {
        s.class = Class::Fixed;
        s
    };
    let mut s = row(100);
    s[0] = fixed(s[0]);
    s[1] = fixed(s[1]);
    // The third cut is routed: the fixed pair is named by it, as the pair with it.
    assert_eq!(found(&t, &s), [rect(220, 0, 320, 60)]);
    // The routed cut in the middle of two fixed ones: both pairs hold it.
    let mut s = row(100);
    s[0] = fixed(s[0]);
    s[2] = fixed(s[2]);
    assert_eq!(found(&t, &s), row_found(100));
    s[1] = fixed(s[1]);
    assert_eq!(found(&t, &s), []);
}

#[test]
fn a_keep_out_of_an_obstruction_is_no_neighbour() {
    let t = tech(vec![rule(150, 2, 120)]);
    let mut s = row(100);
    s[2] = Shape {
        owner: Owner::Obstruction(0),
        rect: rect(320, 0, 400, 80),
        class: Class::Fixed,
        ..s[2]
    };
    assert_eq!(found(&t, &s), []);
    // A shape of the size of a cut is one.
    s[2].rect = rect(320, 0, 380, 60);
    assert_eq!(found(&t, &s).len(), 2);
}

/// Every clause at once over a grid of cells.
fn mixed() -> Tech {
    let e = AdjacentEnclosure {
        any_cut: true,
        except_same_metal: true,
        width: Some(100),
        ..enclosure(10)
    };
    tech(vec![
        AdjacentCuts {
            enclosure: Some(e),
            ..rule(150, 2, 120)
        },
        AdjacentCuts {
            prl: Some(AdjacentPrl {
                prl: 0,
                horizontal: None,
            }),
            ..rule(120, 3, 120)
        },
    ])
}

/// `n` clusters of up to four cuts with some metal.
fn cells(n: i32) -> Vec<Shape> {
    let mut out = Vec::new();
    for k in 0..n {
        let (x, y) = ((k % 20) * 900, (k / 20) * 900);
        let net = u32::try_from(k).unwrap() * 4 + 1;
        for (i, (dx, dy)) in [
            (0, 0),
            (150 + k % 7, k % 5),
            (k % 9, 150 + k % 11),
            (170, 150),
        ]
        .into_iter()
        .enumerate()
        {
            if i == 3 && k % 3 == 0 {
                continue;
            }
            let n = net + u32::try_from(i).unwrap();
            out.push(cut(n, x + dx, y + dy));
            let over = (k + i32::try_from(i).unwrap()) % 4 * 5;
            out.push(wire(
                M2,
                n,
                x + dx - over,
                y + dy,
                x + dx + 60 + over,
                y + dy + 60,
            ));
        }
    }
    out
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
    assert!(pairs > 100, "{pairs}");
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
    let (upper, rest): (Vec<Shape>, Vec<Shape>) = shapes.iter().partition(|s| s.layer == M2);
    let (mut e, _) = Engine::build(t, rest, Scope::Routed).unwrap();
    e.edit(&[], &upper);
    let mut got = sc_drc::check_full(&e, Partition::Adaptive).unwrap();
    got.sort();
    assert_eq!(got, want);
}

#[test]
fn the_reach_of_an_edit_covers_the_pairs_it_changes() {
    let t = tech(vec![rule(150, 2, 120)]);
    let base = row(100)[..2].to_vec();
    // The third cut is 100 beyond the second; the violation between the first two is new too.
    let add = row(100)[2];
    let mut s = Store::build(t.clone(), base.clone(), Scope::Routed).unwrap();
    let (_, dirty) = s.edit_rects(&[], &[add]);
    let v = found(&t, &row(100));
    let m = t.edit_reach(V1.into());
    for v in v {
        assert!(
            dirty.iter().any(|d| {
                v.lo.x >= d.lo.x - m
                    && v.lo.x <= d.hi.x + m
                    && v.lo.y >= d.lo.y - m
                    && v.lo.y <= d.hi.y + m
            }),
            "{v:?} {dirty:?} {m}"
        );
    }
    assert!(m >= 150 + 120 + 120, "{m}");
}

#[test]
fn a_via_that_breaks_the_rule_by_itself_is_told() {
    let t = enclosed(enclosure(20));
    let cuts = [
        rect(0, 0, 60, 60),
        rect(160, 0, 220, 60),
        rect(320, 0, 380, 60),
    ];
    let wide = rect(-20, -20, 400, 80);
    let narrow = rect(0, -20, 380, 80);
    assert!(!t.via_breaks_adjacent(1, &cuts, wide, wide));
    // The end cuts lose their enclosure, the middle one keeps it: the rule asks the checked cut.
    assert!(!t.via_breaks_adjacent(1, &cuts, wide, narrow));
    let t = tech(vec![rule(150, 2, 120)]);
    assert!(t.via_breaks_adjacent(1, &cuts, wide, wide));
    assert!(!t.via_breaks_adjacent(1, &cuts[..2], wide, wide));
}
