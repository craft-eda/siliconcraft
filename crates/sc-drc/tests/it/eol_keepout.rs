//! The clauses of `LEF58_EOLKEEPOUT` that limit it, one hand-made layout each with the version
//! that passes, on both sides of each limit. All numbers are invented.
//!
//! `m1` is horizontal. The trigger is a vertical wire 100 wide whose top line end is at `y` 1000;
//! with the base rule its window is `x` in (-80, 180) and `y` in (970, 1200). The other metal is
//! 150 or wider where it can, so that it has no line end of its own that would find the
//! trigger.

use craft_core::geom::Rect;
use craft_db::library::{
    EnclosureSide, EolKeepOut, KeepOutClauses, KeepOutCut, KeepOutEdge, KeepOutLineEnd,
    KeepOutOtherEol, KeepOutWay, LineEndGap,
};
use sc_drc::shape::rect;
use sc_drc::{Class, Engine, Owner, Partition, Rule, Scope, Shape, Store, Tech, Violation};

use crate::common::{check, layers, tech, wire};

const M1: u16 = 0;
const V1: u16 = 1;

fn base() -> EolKeepOut {
    EolKeepOut {
        eol_width: 120,
        backward: 30,
        side: 80,
        forward: 200,
        except_within: None,
        corner_only: true,
        mask: None,
        clauses: KeepOutClauses::default(),
    }
}

/// The technology with the base rule as `f` changes it, and the line end gaps `gaps`.
fn with_gaps(gaps: &[(i32, i32, Option<u32>)], f: impl FnOnce(&mut EolKeepOut)) -> Tech {
    let mut k = base();
    f(&mut k);
    tech(1, |r| {
        r[0].eol_keepout.push(k);
        r[0].line_end_gaps = gaps
            .iter()
            .map(|&(gap, width, mask)| LineEndGap { gap, width, mask })
            .collect();
    })
}

fn keepout(f: impl FnOnce(&mut EolKeepOut)) -> Tech {
    with_gaps(&[], f)
}

fn limited(f: impl FnOnce(&mut KeepOutClauses)) -> Tech {
    keepout(|k| f(&mut k.clauses))
}

fn m1(net: u32, x0: i32, y0: i32, x1: i32, y1: i32) -> Shape {
    wire(M1, net, x0, y0, x1, y1)
}

fn trigger() -> Shape {
    m1(1, 0, 0, 100, 1000)
}

/// The rectangles of the keep-out violations.
fn marks(t: &Tech, shapes: &[Shape]) -> Vec<Rect> {
    check(t, shapes)
        .into_iter()
        .filter(|v| v.0 == Rule::EolKeepOut)
        .map(|v| v.2)
        .collect()
}

/// Whether the trigger of `shapes` breaks the keep-out: a marker starts at its line end.
fn broken(t: &Tech, others: &[Shape]) -> bool {
    let mut shapes = vec![trigger()];
    shapes.extend_from_slice(others);
    marks(t, &shapes)
        .iter()
        .any(|r| r.lo.y == 1000 || r.hi.y == 1000)
}

/// A wire from above, right of the trigger and too wide to have a line end: its lower left
/// corner is in the window of the trigger.
fn above() -> Shape {
    m1(2, 130, 1150, 280, 1600)
}

#[test]
fn a_corner_in_the_window_breaks_the_base_rule() {
    let t = keepout(|_| {});
    assert_eq!(
        marks(&t, &[trigger(), above()]),
        [rect(100, 1000, 130, 1150)]
    );
    assert!(!broken(&t, &[m1(2, 130, 1200, 280, 1600)]));
}

#[test]
fn an_edge_with_both_corners_in_the_window_is_one_violation() {
    let t = keepout(|_| {});
    // The lower edge of the neighbour is in the window whole, so its two side edges each have a
    // corner there too.
    let inside = m1(2, -20, 1150, 130, 1600);
    assert_eq!(marks(&t, &[trigger(), inside]), [rect(0, 1000, 100, 1150)]);
    // A second neighbour keeps its own violation, a corner on the edge of the first included.
    let beside = m1(3, 130, 1150, 280, 1600);
    assert_eq!(
        marks(&t, &[trigger(), inside, beside]),
        [rect(0, 1000, 100, 1150), rect(100, 1000, 130, 1150)]
    );
}

#[test]
fn a_line_end_below_the_lower_width_has_no_keep_out() {
    for (lower, want) in [(90, true), (100, true), (101, false)] {
        let t = limited(|c| c.lower_width = Some(lower));
        assert_eq!(broken(&t, &[above()]), want, "lower {lower}");
    }
    // The upper width stays: an end of 120 is no line end.
    let t = limited(|c| c.lower_width = Some(90));
    let wide = [m1(1, 0, 0, 120, 1000), above()];
    assert_eq!(marks(&t, &wide), []);
}

#[test]
fn right_way_and_wrong_way_only_pick_the_direction_of_the_line_end() {
    // The top edge of the vertical trigger runs in the preferred direction of `m1`.
    let right = limited(|c| c.way = Some(KeepOutWay::RightWayOnly));
    let wrong = limited(|c| c.way = Some(KeepOutWay::WrongWayOnly));
    assert!(broken(&right, &[above()]));
    assert!(!broken(&wrong, &[above()]));
    // The right end of a horizontal wire runs across it.
    let turned = [m1(1, 0, 0, 1000, 100), m1(2, 1150, 130, 1600, 230)];
    assert_eq!(marks(&right, &turned), []);
    assert_eq!(marks(&wrong, &turned), [rect(1000, 100, 1150, 130)]);
}

#[test]
fn a_neighbour_from_the_excepted_edge_passes() {
    let front = limited(|c| c.except_from = Some(KeepOutEdge::Front));
    let back = limited(|c| c.except_from = Some(KeepOutEdge::Back));
    // Comes in over the front edge at 1200.
    assert!(!broken(&front, &[above()]));
    assert!(broken(&back, &[above()]));
    // Ends at the front edge: it does not come from beyond it.
    let short = |top| m1(2, 130, 1060, 280, top);
    assert!(broken(&front, &[short(1200)]));
    assert!(!broken(&front, &[short(1201)]));
    // Comes in over the back edge at 970.
    let below = m1(2, 130, 500, 280, 1140);
    assert!(broken(&front, &[below]));
    assert!(!broken(&back, &[below]));
    assert!(broken(&back, &[m1(2, 130, 970, 280, 1140)]));
    assert!(!broken(&back, &[m1(2, 130, 969, 280, 1140)]));
    // Comes in from the side: neither edge.
    let side = m1(2, 130, 1060, 600, 1190);
    assert!(broken(&front, &[side]));
    assert!(broken(&back, &[side]));
}

#[test]
fn except_within_excepts_the_neighbour_that_meets_a_side_band() {
    let t = keepout(|k| k.except_within = Some((50, 100)));
    // The bands are `x` in (-100, -50) and (150, 200). The corner at 130 is in the window and
    // outside both; the wire it is a corner of decides.
    assert!(!broken(&t, &[above()]));
    assert!(broken(&t, &[m1(2, 0, 1150, 150, 1400)]));
    assert!(!broken(&t, &[m1(2, 0, 1150, 151, 1400)]));
}

#[test]
fn other_eol_asks_for_a_neighbouring_line_end() {
    let any = limited(|c| c.other_eol = Some(KeepOutOtherEol { widths: None }));
    assert!(broken(&any, &[m1(2, 130, 1150, 249, 1600)]));
    assert!(!broken(&any, &[m1(2, 130, 1150, 250, 1600)]));
    let widths = limited(|c| {
        c.other_eol = Some(KeepOutOtherEol {
            widths: Some((110, 130)),
        });
    });
    for (w, want) in [(109, false), (110, true), (129, true), (130, false)] {
        let n = m1(2, 130, 1150, 130 + w, 1600);
        assert_eq!(broken(&widths, &[n]), want, "neighbour {w}");
    }
}

/// Metal below the window of the trigger, `x` from `x0` to `x1`, up to `top`: no corner of it
/// is in the window.
fn flank(x0: i32, x1: i32, top: i32) -> Shape {
    m1(3, x0, 500, x1, top)
}

/// A wire from above in front of the line end, over both ends of its edge.
fn ahead() -> Shape {
    m1(2, -30, 1150, 120, 1600)
}

#[test]
fn metal_on_the_side_of_the_neighbour_excepts_it() {
    // The window on the side of the neighbour: `x` in (100, 200), `y` in (950, 1250).
    let t = limited(|c| c.except_same_side = Some((50, 100, 250)));
    assert!(broken(&t, &[above()]));
    assert!(!broken(&t, &[above(), flank(140, 290, 960)]));
    // Behind the back of the window.
    assert!(broken(&t, &[above(), flank(140, 290, 950)]));
    // Beyond the side of the window.
    assert!(!broken(&t, &[above(), flank(199, 350, 960)]));
    assert!(broken(&t, &[above(), flank(200, 350, 960)]));
    // On the other side.
    assert!(broken(&t, &[above(), flank(-190, -40, 960)]));
    // A neighbour in front of the line end is on neither side.
    assert!(broken(&t, &[ahead(), flank(140, 290, 960)]));
}

#[test]
fn no_metal_on_the_opposite_side_excepts_the_neighbour() {
    // The window on the other side: `x` in (-100, 0), `y` in (950, 1250).
    let t = limited(|c| c.except_no_opposite_side = Some((50, 100, 250)));
    assert!(!broken(&t, &[above()]));
    assert!(broken(&t, &[above(), flank(-190, -40, 960)]));
    assert!(!broken(&t, &[above(), flank(-190, -40, 950)]));
    assert!(broken(&t, &[above(), flank(-300, -99, 960)]));
    assert!(!broken(&t, &[above(), flank(-300, -100, 960)]));
    // Metal on the side of the neighbour is not opposite.
    assert!(!broken(&t, &[above(), flank(140, 290, 960)]));
    // A neighbour in front of the line end has no opposite side: the exception does not hold.
    assert!(broken(&t, &[ahead()]));
}

#[test]
fn a_neighbour_with_the_exact_line_end_spacing_is_excepted() {
    let t = limited(|c| c.line_end = Some(KeepOutLineEnd::Spacing(300)));
    // A horizontal neighbour: its left line end holds the corner in the window.
    let n = m1(2, 130, 1150, 600, 1250);
    assert!(broken(&t, &[n]));
    for (gap, want) in [(300, false), (299, true), (301, true)] {
        let other = m1(3, -600, 1150, 130 - gap, 1250);
        assert_eq!(broken(&t, &[n, other]), want, "gap {gap}");
    }
    // Only a line end of the neighbour counts: the left side of the wide wire from above is
    // none, whatever lies 300 from it.
    assert!(broken(&t, &[above(), m1(3, -600, 1150, -170, 1600)]));
    // The triggering wire is not another wire.
    let own = limited(|c| c.line_end = Some(KeepOutLineEnd::Spacing(150)));
    assert!(broken(&own, &[m1(2, 30, 1150, 80, 1600)]));
    // Metal that does not run beside the line end does not count.
    assert!(broken(&t, &[n, m1(3, -600, 1250, -170, 1350)]));
}

#[test]
fn the_line_end_gap_condition_excepts_the_neighbour_or_the_trigger() {
    let gap = |c: &[(i32, i32, Option<u32>)]| {
        with_gaps(c, |k| k.clauses.line_end = Some(KeepOutLineEnd::Gap))
    };
    let t = gap(&[(300, 120, None)]);
    let n = m1(2, 130, 1150, 600, 1250);
    let aligned = m1(3, -600, 1150, -170, 1250);
    assert!(broken(&t, &[n]));
    assert!(!broken(&t, &[n, aligned]));
    // Not at the gap, not aligned, not narrower than the width.
    assert!(broken(&t, &[n, m1(3, -600, 1150, -171, 1250)]));
    assert!(broken(&t, &[n, m1(3, -600, 1150, -170, 1240)]));
    assert!(broken(&gap(&[(300, 100, None)]), &[n, aligned]));
    // A condition of one mask cannot be shown on shapes without masks.
    assert!(broken(&gap(&[(300, 120, Some(1))]), &[n, aligned]));
    // The triggering line end meets it: the wire in front is beyond the window.
    assert!(!broken(&t, &[above(), m1(3, 0, 1300, 100, 1700)]));
    assert!(broken(&t, &[above(), m1(3, 0, 1299, 100, 1700)]));
}

fn cut(net: u32, x0: i32, y0: i32, x1: i32, y1: i32) -> Shape {
    wire(V1, net, x0, y0, x1, y1)
}

#[test]
fn a_line_end_without_a_cut_near_it_has_no_keep_out() {
    let t = |side| limited(|c| c.within_cut = Some(KeepOutCut { within: 50, side }));
    let any = t(None);
    assert!(!broken(&any, &[above()]));
    assert!(broken(&any, &[above(), cut(1, 30, 900, 70, 950)]));
    assert!(!broken(&any, &[above(), cut(1, 30, 900, 70, 949)]));
    // A cut under another wire.
    assert!(!broken(&any, &[above(), cut(2, 150, 1150, 190, 1190)]));
    assert!(!broken(&any, &[above(), cut(2, 30, 900, 70, 950)]));
    // `v1` is above `m1`.
    let cut_near = cut(1, 30, 900, 70, 950);
    assert!(broken(&t(Some(EnclosureSide::Above)), &[above(), cut_near]));
    assert!(!broken(
        &t(Some(EnclosureSide::Below)),
        &[above(), cut_near]
    ));
}

#[test]
fn a_cut_of_other_metal_is_not_a_cut_of_the_line_end() {
    let t = limited(|c| {
        c.within_cut = Some(KeepOutCut {
            within: 50,
            side: None,
        });
    });
    // A cut of net 2, on its own metal beside the trigger, that reaches over the trigger.
    let other = m1(2, 170, 600, 320, 960);
    assert!(!broken(&t, &[above(), other, cut(2, 95, 900, 200, 950)]));
}

#[test]
fn from_below_and_from_above_pick_the_cut_layer() {
    // On `m2` the cut layer `v1` is below. The trigger is a horizontal wire 100 wide with its
    // right end at `x` 1000; a wide wire has a corner in front of it.
    let t = |side| {
        let mut k = base();
        k.clauses.within_cut = Some(KeepOutCut { within: 50, side });
        tech(1, |r| r[2].eol_keepout.push(k))
    };
    let shapes = [
        wire(2, 1, 0, 0, 1000, 100),
        wire(2, 2, 1150, 130, 1600, 280),
        cut(1, 900, 30, 950, 70),
    ];
    assert_eq!(marks(&t(None), &shapes).len(), 1);
    assert_eq!(marks(&t(Some(EnclosureSide::Below)), &shapes).len(), 1);
    assert_eq!(marks(&t(Some(EnclosureSide::Above)), &shapes), []);
}

#[test]
fn with_other_eol_the_neighbour_needs_a_cut_too() {
    let t = limited(|c| {
        c.within_cut = Some(KeepOutCut {
            within: 50,
            side: None,
        });
        c.other_eol = Some(KeepOutOtherEol { widths: None });
    });
    let mine = cut(1, 30, 900, 70, 950);
    let n = m1(2, 130, 1150, 230, 1600);
    assert!(!broken(&t, &[n, mine]));
    assert!(broken(&t, &[n, mine, cut(2, 160, 1200, 200, 1240)]));
    assert!(!broken(&t, &[n, mine, cut(2, 160, 1201, 200, 1240)]));
}

#[test]
fn a_line_end_without_metal_in_front_is_excepted_by_the_eol_spacing() {
    let t = limited(|c| c.except_eol_spacing = Some(400));
    assert!(!broken(&t, &[above()]));
    assert!(broken(&t, &[above(), m1(3, 0, 1400, 100, 1800)]));
    assert!(!broken(&t, &[above(), m1(3, 0, 1401, 100, 1800)]));
    // No parallel run with the line end.
    assert!(!broken(&t, &[above(), m1(3, 100, 1400, 200, 1800)]));
    assert!(broken(&t, &[above(), m1(3, 99, 1400, 200, 1800)]));
}

#[test]
fn metal_of_the_own_polygon_is_not_in_the_keep_out() {
    let t = limited(|c| c.except_same_metal = true);
    // A jog of the trigger wire reaches into the window.
    let jog = [m1(1, 0, 500, 160, 600), m1(1, 130, 500, 160, 990)];
    assert!(!broken(&t, &jog));
    assert!(broken(&t, &[m1(2, 130, 500, 160, 990)]));
}

#[test]
fn exactly_aligned_line_ends_take_the_exact_forward_extension() {
    let t = |exact| {
        limited(|c| {
            c.except_from = Some(KeepOutEdge::Back);
            c.exact_aligned = Some(exact);
        })
    };
    // The exact extension below the forward one.
    let short = t(150);
    assert!(!broken(&short, &[m1(2, 0, 1150, 100, 1600)]));
    assert_eq!(
        marks(&short, &[trigger(), m1(2, 0, 1149, 100, 1600)]),
        [rect(0, 1000, 100, 1149)]
    );
    // Another width, or moved: the extension of the rule.
    assert!(broken(&short, &[m1(2, 0, 1150, 110, 1600)]));
    assert!(broken(&short, &[m1(2, 10, 1150, 110, 1600)]));
    // The exact extension above the forward one.
    let long = t(250);
    assert!(broken(&long, &[m1(2, 0, 1249, 100, 1600)]));
    assert!(!broken(&long, &[m1(2, 0, 1250, 100, 1600)]));
    assert!(!broken(&long, &[m1(2, 10, 1220, 110, 1600)]));
    // The corners at the far end of a short wire are not on the aligned edge.
    assert!(broken(&short, &[m1(2, 0, 1150, 100, 1190)]));
}

#[test]
fn the_technology_names_a_condition_it_cannot_judge() {
    let notes = |gaps: &[(i32, i32, Option<u32>)]| {
        let mut k = base();
        k.clauses.line_end = Some(KeepOutLineEnd::Gap);
        let mut rules = vec![craft_db::library::LayerRules::default(); 3];
        rules[0].eol_keepout.push(k);
        rules[0].line_end_gaps = gaps
            .iter()
            .map(|&(gap, width, mask)| LineEndGap { gap, width, mask })
            .collect();
        Tech::new(&layers(), &rules, 1000, 1)
            .1
            .iter()
            .map(|d| (d.code().as_str().to_owned(), d.message.clone()))
            .collect::<Vec<_>>()
    };
    assert_eq!(notes(&[(300, 120, None)]), []);
    for (gaps, word) in [
        (&[][..], "EXCEPTLINEENDGAP"),
        (&[(300, 120, Some(1))][..], "LEF58_LINEENDGAP MASK"),
    ] {
        let n = notes(gaps);
        assert!(
            n.iter().any(|(c, m)| c == "DRC0101" && m.contains(word)),
            "{word}: {n:?}"
        );
    }
}

/// The violations of the store over the window `w` and of a full check there.
fn window_and_full(t: &Tech, shapes: &[Shape], w: Rect) -> (Vec<Violation>, Vec<Violation>) {
    let store = Store::build(t.clone(), shapes.to_vec(), Scope::Routed).unwrap();
    let found = store.check_window(w).unwrap().violations;
    let (e, _) = Engine::build(t.clone(), shapes.to_vec(), Scope::Routed).unwrap();
    let full = sc_drc::check_full(&e, Partition::Adaptive)
        .unwrap()
        .into_iter()
        .filter(|v| w.contains(v.rect.lo))
        .collect();
    (found, full)
}

#[test]
fn a_window_sees_the_metal_that_an_exception_reads_far_from_the_marker() {
    // The window around the marker only.
    let w = rect(90, 990, 120, 1010);
    let trig = Shape {
        class: Class::Routed,
        owner: Owner::Net(1),
        layer: M1,
        rect: rect(0, 0, 100, 1000),
        mask: None,
    };
    // Metal 900 to the other side decides about the exception.
    let t = limited(|c| c.except_no_opposite_side = Some((50, 900, 250)));
    let shapes = [trig, above(), flank(-900, -750, 960)];
    let (found, full) = window_and_full(&t, &shapes, w);
    assert_eq!(full.len(), 1, "{full:?}");
    assert_eq!(found, full);
    // Metal 900 to the same side.
    let t = limited(|c| c.except_same_side = Some((50, 900, 250)));
    let shapes = [trig, above(), flank(950, 1100, 960)];
    let (found, full) = window_and_full(&t, &shapes, w);
    assert_eq!(full, []);
    assert_eq!(found, full);
    // Metal 900 in front.
    let t = limited(|c| c.except_eol_spacing = Some(900));
    let shapes = [trig, above(), m1(3, 0, 1890, 100, 2400)];
    let (found, full) = window_and_full(&t, &shapes, w);
    assert_eq!(full.len(), 1, "{full:?}");
    assert_eq!(found, full);
    // The other wire of a line end spacing, 900 from the neighbour.
    let t = limited(|c| c.line_end = Some(KeepOutLineEnd::Spacing(900)));
    let shapes = [
        trig,
        m1(2, 130, 1150, 600, 1250),
        m1(3, -1400, 1150, -770, 1250),
    ];
    let (found, full) = window_and_full(&t, &shapes, w);
    assert_eq!(full, []);
    assert_eq!(found, full);
}

#[test]
fn an_edit_reaches_the_metal_that_an_exception_reads() {
    let t = limited(|c| c.except_no_opposite_side = Some((50, 900, 250)));
    assert!(t.edit_reach(0) >= 1000, "{}", t.edit_reach(0));
    let t = limited(|c| c.except_same_side = Some((50, 900, 250)));
    assert!(t.edit_reach(0) >= 1000, "{}", t.edit_reach(0));
    let t = limited(|c| c.except_eol_spacing = Some(900));
    assert!(t.edit_reach(0) >= 900, "{}", t.edit_reach(0));
    let t = limited(|c| c.exact_aligned = Some(900));
    assert!(t.edit_reach(0) >= 900 && t.halo(0) >= 900);
    assert!(t.edge_reach(0) >= 900, "{}", t.edge_reach(0));
}

#[test]
fn a_fixed_pair_is_not_judged() {
    let t = keepout(|_| {});
    let fixed = |s: Shape| Shape {
        class: Class::Fixed,
        ..s
    };
    assert_eq!(marks(&t, &[fixed(trigger()), fixed(above())]), []);
}
