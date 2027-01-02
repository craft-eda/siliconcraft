//! The routing layer spacing tables of `LEF58_SPACINGTABLE`: a layout one DBU inside and one on
//! each bound, with invented values.
#![allow(
    clippy::needless_pass_by_value,
    clippy::many_single_char_names,
    clippy::similar_names,
    reason = "test code"
)]

use craft_db::library::{
    ExactSpanLength, LayerRules, RoutingSpacingTable, RoutingTableKind, Spacing, SpacingRule,
    SpanAllowance, SpanLengthRow, SpanLengthTable, SpanRowEol, TwoWidthsRow,
};
use sc_drc::{Rule, Shape, Tech};

use crate::common::{check, tech, wire};

const M1: u16 = 0;
const M2: u16 = 2;

fn table(kind: RoutingTableKind) -> RoutingSpacingTable {
    RoutingSpacingTable {
        wrong_direction: false,
        same_mask: false,
        except_eol: None,
        kind,
    }
}

fn by_prl(lengths: &[i32], widths: &[i32], spacing: &[i32]) -> RoutingSpacingTable {
    table(RoutingTableKind::ParallelRunLength {
        lengths: lengths.to_vec(),
        widths: widths.to_vec(),
        spacing: spacing.to_vec(),
        except_within: vec![None; widths.len()],
    })
}

fn by_two(rows: &[(i32, Option<i32>, &[i32])]) -> RoutingSpacingTable {
    table(RoutingTableKind::TwoWidths {
        mask: None,
        rows: rows
            .iter()
            .map(|&(width, prl, s)| TwoWidthsRow {
                width,
                prl,
                spacing: s.to_vec(),
            })
            .collect(),
    })
}

fn row(span_length: i32, spacing: &[i32]) -> SpanLengthRow {
    SpanLengthRow {
        span_length,
        allowance: None,
        exact_self: None,
        eol: None,
        spacing: spacing.to_vec(),
    }
}

fn by_span(prl: &[i32], rows: Vec<SpanLengthRow>) -> RoutingSpacingTable {
    table(RoutingTableKind::DirectionalSpanLength(SpanLengthTable {
        exact_span_lengths: Vec::new(),
        prl: prl.to_vec(),
        rows,
    }))
}

fn wrong(mut t: RoutingSpacingTable) -> RoutingSpacingTable {
    t.wrong_direction = true;
    t
}

fn except_eol(mut t: RoutingSpacingTable, width: i32) -> RoutingSpacingTable {
    t.except_eol = Some(width);
    t
}

/// The tables on both routing layers, with the classic plain spacing `plain` when above 0.
fn with_plain(tables: &[RoutingSpacingTable], plain: i32) -> Tech {
    tech(0, |r: &mut [LayerRules]| {
        for l in [0, 2] {
            r[l].routing_spacing_tables = tables.to_vec();
            if plain > 0 {
                r[l].spacing.push(Spacing {
                    min: plain,
                    rule: SpacingRule::Plain,
                });
            }
        }
    })
}

fn with(t: RoutingSpacingTable) -> Tech {
    with_plain(&[t], 0)
}

/// Two rectangles of `w` by `h` (along x and y) of two nets, `dx` apart along x and `dy` along
/// y; a negative value is the overlap.
fn two(layer: u16, a: (i32, i32), b: (i32, i32), dx: i32, dy: i32) -> [Shape; 2] {
    let (x, y) = (a.0 + dx, a.1 + dy);
    [
        wire(layer, 1, 0, 0, a.0, a.1),
        wire(layer, 2, x, y, x + b.0, y + b.1),
    ]
}

fn bad(t: &Tech, s: &[Shape]) -> bool {
    check(t, s).iter().any(|v| v.0 == Rule::MetalSpacing)
}

const SQUARE: (i32, i32) = (400, 400);

/// Whether a spacing of 300 is asked for along x and along y on `layer`, by a layout one DBU
/// inside it and one on it.
fn axes(t: &Tech, layer: u16) -> [bool; 2] {
    [true, false].map(|x| {
        let at = |g: i32| {
            let (dx, dy) = if x { (g, -400) } else { (-400, g) };
            bad(t, &two(layer, SQUARE, SQUARE, dx, dy))
        };
        assert!(!at(300), "a gap on the spacing is legal");
        at(299)
    })
}

/// Expected axes of a table without and with `WRONGDIRECTION`, on the horizontal and on the
/// vertical layer.
fn check_axes(t: RoutingSpacingTable, plain: [[bool; 2]; 2], along: [[bool; 2]; 2]) {
    for (l, layer) in [M1, M2].into_iter().enumerate() {
        assert_eq!(axes(&with(t.clone()), layer), plain[l], "layer {layer}");
        assert_eq!(
            axes(&with(wrong(t.clone())), layer),
            along[l],
            "layer {layer}"
        );
    }
}

const BOTH: [[bool; 2]; 2] = [[true, true], [true, true]];
/// Along the preferred direction: x on the horizontal `m1`, y on the vertical `m2`.
const ALONG: [[bool; 2]; 2] = [[true, false], [false, true]];
const CROSS: [[bool; 2]; 2] = [[false, true], [true, false]];

#[test]
fn a_parallel_run_length_table_is_for_both_axes_or_along_the_direction() {
    check_axes(by_prl(&[0], &[0], &[300]), BOTH, ALONG);
}

#[test]
fn a_two_widths_table_is_for_both_axes_or_along_the_direction() {
    check_axes(by_two(&[(0, None, &[300])]), BOTH, ALONG);
}

#[test]
fn a_span_length_table_is_for_the_cross_axis_or_along_the_direction() {
    check_axes(by_span(&[0], vec![row(0, &[300])]), CROSS, ALONG);
}

#[test]
fn the_larger_of_the_tables_of_both_directions_counts() {
    let t = with_plain(
        &[
            by_prl(&[0], &[0], &[200]),
            wrong(by_prl(&[0], &[0], &[300])),
        ],
        0,
    );
    assert_eq!(axes(&t, M1), [true, false]);
    assert!(bad(&t, &two(M1, SQUARE, SQUARE, -400, 199)));
    assert!(!bad(&t, &two(M1, SQUARE, SQUARE, -400, 200)));
}

#[test]
fn a_threshold_must_be_exceeded() {
    let prl = with(by_prl(&[0, 200], &[0, 150], &[100, 100, 100, 300]));
    // Gap 150 along y between rectangles that run `run` side by side, `w` high.
    let at = |t: &Tech, run: i32, w: i32| bad(t, &two(M1, (1000, w), (1000, w), -run, 150));
    assert!(at(&prl, 201, 151));
    assert!(!at(&prl, 200, 151));
    assert!(!at(&prl, 201, 150));
    let two_w = with(by_two(&[
        (0, None, &[100, 100]),
        (150, Some(200), &[100, 300]),
    ]));
    assert!(at(&two_w, 201, 151));
    assert!(!at(&two_w, 200, 151));
    assert!(!at(&two_w, 201, 150));
    // The span along y of both rectangles is `w`; the run is along x.
    let span = with(by_span(&[200], vec![row(0, &[100]), row(500, &[300])]));
    assert!(at(&span, 201, 501));
    assert!(!at(&span, 200, 501));
    assert!(!at(&span, 201, 500));
}

#[test]
fn the_span_length_is_the_extent_along_the_gap_not_the_width() {
    let t = with(wrong(by_span(&[0], vec![row(0, &[100]), row(500, &[300])])));
    // End to end along x: 1000 long and 100 wide.
    assert!(bad(&t, &two(M1, (1000, 100), (1000, 100), 299, -100)));
    assert!(!bad(&t, &two(M1, (1000, 100), (1000, 100), 300, -100)));
    // 400 long and 600 wide: the span along x is 400.
    assert!(!bad(&t, &two(M1, (400, 600), (400, 600), 150, -600)));
}

#[test]
fn a_two_widths_table_reads_both_widths() {
    let t = with(by_two(&[(0, None, &[100, 200]), (150, None, &[200, 400])]));
    let at = |w1: i32, w2: i32, g: i32| bad(&t, &two(M1, (1000, w1), (1000, w2), -1000, g));
    assert!(at(200, 200, 399));
    assert!(!at(200, 200, 400));
    assert!(at(200, 100, 199));
    assert!(!at(200, 100, 200));
    assert!(at(100, 200, 199));
    assert!(!at(100, 200, 200));
}

#[test]
fn a_negative_run_length_is_measured_in_the_maxxy_style() {
    // At (299, 40) the corners are 301 apart: legal between corners, not in the window.
    let at = |t: &Tech, dx: i32, dy: i32| bad(t, &two(M1, SQUARE, SQUARE, dx, dy));
    for t in [
        with(by_prl(&[-50], &[0], &[300])),
        with(by_two(&[
            (0, None, &[100, 100]),
            (150, Some(-50), &[100, 300]),
        ])),
        with(wrong(by_span(&[-50], vec![row(0, &[300])]))),
    ] {
        assert!(at(&t, 299, 40));
        assert!(!at(&t, 300, 40));
        assert!(!at(&t, 299, 50));
    }
    let across = with(by_span(&[-50], vec![row(0, &[300])]));
    assert!(at(&across, 40, 299));
    assert!(!at(&across, 40, 300));
    assert!(!at(&across, 50, 299));
    assert!(!at(&with(by_prl(&[0], &[0], &[300])), 299, 40));
    // A column that is not exceeded applies between corners.
    assert!(at(&with(by_prl(&[-50], &[0], &[300])), 200, 50));
}

#[test]
fn a_window_longer_than_the_spacing_is_searched() {
    let t = with(by_prl(&[-500], &[0], &[100]));
    assert!(bad(&t, &two(M1, SQUARE, SQUARE, 99, 400)));
    assert!(!bad(&t, &two(M1, SQUARE, SQUARE, 100, 400)));
    assert!(!bad(&t, &two(M1, SQUARE, SQUARE, 99, 500)));
}

#[test]
fn an_entry_of_0_cancels_the_table_and_the_rows_have_no_order() {
    let t = with(by_span(&[0], vec![row(0, &[300]), row(500, &[0])]));
    let at =
        |t: &Tech, w1: i32, w2: i32, g: i32| bad(t, &two(M1, (1000, w1), (1000, w2), -1000, g));
    assert!(!at(&t, 600, 400, 100));
    assert!(at(&t, 400, 400, 299));
    let smaller = with(by_span(&[0], vec![row(0, &[300]), row(500, &[100])]));
    assert!(!at(&smaller, 600, 600, 150));
    assert!(at(&smaller, 600, 600, 99));
    assert!(at(&smaller, 600, 400, 299));
    assert!(!at(&smaller, 600, 400, 300));
    // A span that exceeds no row asks for nothing; the other shape still does.
    let from = with(by_span(&[0], vec![row(500, &[300])]));
    assert!(at(&from, 600, 400, 299));
    assert!(!at(&from, 500, 400, 100));
}

#[test]
fn except_eol_leaves_line_ends_to_the_end_of_line_rules() {
    let t = with(except_eol(by_prl(&[0], &[0], &[300]), 150));
    // Line end to line end, `w` wide.
    let ends = |t: &Tech, w: i32, g: i32| bad(t, &two(M1, (1000, w), (1000, w), g, -w));
    assert!(!ends(&t, 149, 200));
    assert!(ends(&t, 150, 299));
    // Sides of 1000: no line end.
    assert!(bad(&t, &two(M1, (1000, 100), (1000, 100), -1000, 299)));
    // One line end against a side is enough.
    assert!(!bad(&t, &two(M1, (1000, 100), (200, 1000), 200, -500)));
}

#[test]
fn a_line_end_is_an_edge_of_the_polygon_not_of_a_rectangle() {
    let t = with(except_eol(by_prl(&[0], &[0], &[300]), 150));
    // The right side of the low bar is a part of a polygon edge 400 long.
    let low = wire(M1, 1, 0, 0, 500, 100);
    let up = wire(M1, 1, 400, 0, 500, 400);
    let other = wire(M1, 2, 700, -500, 900, 600);
    assert!(bad(&t, &[low, up, other]));
    assert!(!bad(&t, &[low, other]));
}

#[test]
fn a_row_without_except_eol_and_one_with_its_own_spacing() {
    let with_eol = |eol: Option<SpanRowEol>| {
        let mut r = row(0, &[300]);
        r.eol = eol;
        with(except_eol(wrong(by_span(&[0], vec![r])), 150))
    };
    let ends = |t: &Tech, g: i32| bad(t, &two(M1, (1000, 100), (1000, 100), g, -100));
    assert!(!ends(&with_eol(None), 100));
    let kept = with_eol(Some(SpanRowEol::NoExceptEol));
    assert!(ends(&kept, 299));
    assert!(!ends(&kept, 300));
    let own = with_eol(Some(SpanRowEol::Spacing(200)));
    assert!(ends(&own, 199));
    assert!(!ends(&own, 200));
}

/// Rectangles `w1` and `w2` high side by side, a gap `g` along y.
fn beside(t: &Tech, w1: i32, w2: i32, g: i32) -> bool {
    bad(t, &two(M1, (1000, w1), (1000, w2), -1000, g))
}

#[test]
fn exact_spacing_is_against_a_neighbour_of_the_first_row() {
    let mut first = row(0, &[300]);
    first.allowance = Some(SpanAllowance::Exact(100));
    let t = with(by_span(&[0], vec![first, row(500, &[300])]));
    assert!(!beside(&t, 400, 400, 100));
    assert!(beside(&t, 400, 400, 101));
    assert!(beside(&t, 400, 400, 99));
    assert!(beside(&t, 600, 400, 100));
    let mut second = row(500, &[300]);
    second.allowance = Some(SpanAllowance::Exact(100));
    let t = with(by_span(&[0], vec![row(0, &[300]), second]));
    assert!(!beside(&t, 600, 400, 100));
    assert!(!beside(&t, 400, 600, 100));
    assert!(beside(&t, 600, 600, 100));
}

#[test]
fn spacing_to_min_span_lowers_the_threshold() {
    let mut second = row(500, &[300]);
    second.allowance = Some(SpanAllowance::ToMinSpan(150));
    let t = with(by_span(&[0], vec![row(0, &[200]), second]));
    assert!(beside(&t, 600, 400, 149));
    assert!(!beside(&t, 600, 400, 150));
    assert!(beside(&t, 600, 600, 299));
}

#[test]
fn exact_self_spacing_is_within_one_row() {
    let mut second = row(500, &[300]);
    second.exact_self = Some(120);
    let t = with(by_span(&[0], vec![row(0, &[300]), second]));
    assert!(!beside(&t, 600, 700, 120));
    assert!(beside(&t, 600, 700, 121));
    assert!(beside(&t, 600, 400, 120));
}

#[test]
fn exact_span_length_spacing_is_for_two_exact_spans() {
    let mut table = by_span(&[0], vec![row(0, &[300])]);
    let RoutingTableKind::DirectionalSpanLength(s) = &mut table.kind else {
        unreachable!()
    };
    s.exact_span_lengths.push(ExactSpanLength {
        from: 400,
        to: 600,
        prl: Some(500),
        spacing: vec![130, 170],
    });
    let t = with(table);
    assert!(!beside(&t, 400, 600, 130));
    assert!(!beside(&t, 600, 400, 170));
    assert!(beside(&t, 400, 600, 131));
    assert!(beside(&t, 401, 600, 130));
    // A run of 500 is not above the `PRL`.
    assert!(bad(&t, &two(M1, (1000, 400), (1000, 600), -500, 130)));
}

#[test]
fn except_within_applies_when_both_values_are_below_the_spacing() {
    let within = |hi: i32| {
        let mut t = by_prl(&[0], &[0], &[300]);
        let RoutingTableKind::ParallelRunLength { except_within, .. } = &mut t.kind else {
            unreachable!()
        };
        except_within[0] = Some((100, hi));
        with(t)
    };
    let t = within(200);
    assert!(beside(&t, 400, 400, 99));
    assert!(!beside(&t, 400, 400, 100));
    assert!(!beside(&t, 400, 400, 199));
    assert!(beside(&t, 400, 400, 200));
    assert!(beside(&within(300), 400, 400, 150));
}

#[test]
fn an_allowance_relaxes_its_own_table_and_the_largest_rule_counts() {
    let mut first = row(0, &[300]);
    first.allowance = Some(SpanAllowance::Exact(100));
    let exact = by_span(&[0], vec![first]);
    assert!(beside(
        &with_plain(std::slice::from_ref(&exact), 150),
        400,
        400,
        100
    ));
    let other = by_prl(&[0], &[0], &[150]);
    assert!(beside(&with_plain(&[exact, other], 0), 400, 400, 100));
    let classic = with_plain(&[by_prl(&[0], &[0], &[300])], 400);
    assert!(beside(&classic, 400, 400, 399));
    assert!(!beside(&classic, 400, 400, 400));
}

#[test]
fn a_table_with_a_mask_clause_is_named_and_not_checked() {
    let mut same = by_prl(&[0], &[0], &[300]);
    same.same_mask = true;
    let mut masked = by_two(&[(0, None, &[300])]);
    let RoutingTableKind::TwoWidths { mask, .. } = &mut masked.kind else {
        unreachable!()
    };
    *mask = Some(1);
    let mut span = by_span(&[0], vec![row(0, &[300])]);
    span.same_mask = true;
    let mut rules = vec![LayerRules::default(); 3];
    rules[0].routing_spacing_tables = vec![same.clone(), same, masked, span];
    let (t, notes) = Tech::new(&crate::common::layers(), &rules, 1000, 0);
    let got: Vec<_> = notes
        .iter()
        .map(|d| (d.code().as_str().to_owned(), d.message.clone()))
        .collect();
    let note = |form: &str| {
        (
            "DRC0101".to_owned(),
            format!("layer `m1`: the rule `LEF58_SPACINGTABLE {form}` is not checked"),
        )
    };
    assert_eq!(
        got,
        [
            note("PARALLELRUNLENGTH with SAMEMASK"),
            note("TWOWIDTHS with SAMEMASK or MASK"),
            note("DIRECTIONALSPANLENGTH with SAMEMASK"),
        ]
    );
    assert!(!beside(&t, 400, 400, 100));
    assert_eq!(t.max_spacing(0), 0);
}

/// The query against a second reading of the tables, written here from the reference and the
/// design page with none of the code of the crate.
mod naive {
    use craft_db::library::{
        ExactSpanLength, LayerRules, RoutingSpacingTable, RoutingTableKind, Spacing, SpacingRule,
        SpacingTable, SpanAllowance, SpanLengthTable, SpanRowEol,
    };
    use sc_drc::Tech;
    use sc_drc::rules::{Axis, FacingEdge, Required, SpacingPair};

    use super::{by_prl, by_span, by_two, row};

    struct Concrete {
        axis: Axis,
        width: [i64; 2],
        span: [i64; 2],
        edge: [FacingEdge; 2],
        run: i64,
        gap: Option<i64>,
    }

    fn put(out: &mut Required, s: i64, maxxy: bool) {
        let v = if maxxy {
            &mut out.maxxy
        } else {
            &mut out.euclid
        };
        *v = (*v).max(s);
    }

    fn at_distance(c: &Concrete, maxxy: bool, v: i64) -> bool {
        let across = if maxxy { 0 } else { (-c.run).max(0) };
        c.gap.is_some_and(|g| g * g + across * across == v * v)
    }

    fn last<T>(list: &[T], passes: impl Fn(&T) -> bool) -> Option<usize> {
        (0..list.len()).filter(|&i| passes(&list[i])).last()
    }

    fn read(t: &RoutingSpacingTable, c: &Concrete, out: &mut Required) {
        let span_form = matches!(t.kind, RoutingTableKind::DirectionalSpanLength(_));
        let along_direction = c.axis == Axis::along(true);
        let applies = if t.wrong_direction {
            along_direction
        } else {
            !span_form || !along_direction
        };
        if !applies {
            return;
        }
        let excepted = t.except_eol.is_some_and(|w| {
            c.edge
                .iter()
                .any(|e| matches!(e, FacingEdge::LineEnd(l) if *l < i64::from(w)))
        });
        let i = i64::from;
        match &t.kind {
            RoutingTableKind::ParallelRunLength {
                lengths,
                widths,
                spacing,
                except_within,
            } => {
                if excepted {
                    return;
                }
                let wide = c.width[0].max(c.width[1]);
                let r = last(widths, |&w| i(w) < wide).unwrap_or(0);
                let k = last(lengths, |&l| i(l) < c.run).unwrap_or(0);
                let s = i(spacing[r * lengths.len() + k]);
                let maxxy = lengths[k] < 0 && i(lengths[k]) < c.run && c.run <= 0;
                if let (Some((lo, hi)), Some(g)) = (except_within[r], c.gap) {
                    let across = if maxxy { 0 } else { (-c.run).max(0) };
                    let d2 = g * g + across * across;
                    if i(lo) < s && i(hi) < s && d2 >= i(lo) * i(lo) && d2 < i(hi) * i(hi) {
                        return;
                    }
                }
                put(out, s, maxxy);
            }
            RoutingTableKind::TwoWidths { rows, .. } => {
                if excepted {
                    return;
                }
                let pick = |w: i64| {
                    last(rows, |r| {
                        i(r.width) < w && r.prl.is_none_or(|p| i(p) < c.run)
                    })
                    .unwrap_or(0)
                };
                for [a, b] in [[0, 1], [1, 0]] {
                    let (x, y) = (pick(c.width[a]), pick(c.width[b]));
                    let negative = |k: usize| rows[k].prl.is_some_and(|p| p < 0 && i(p) < c.run);
                    let maxxy = c.run <= 0 && (negative(x) || negative(y));
                    put(out, i(rows[x].spacing[y]), maxxy);
                }
            }
            RoutingTableKind::DirectionalSpanLength(table) => read_span(table, excepted, c, out),
        }
    }

    fn read_span(table: &SpanLengthTable, excepted: bool, c: &Concrete, out: &mut Required) {
        let i = i64::from;
        let Some(col) = last(&table.prl, |&p| i(p) < c.run) else {
            return;
        };
        let maxxy = c.run <= 0;
        let picked = c.span.map(|s| last(&table.rows, |r| i(r.span_length) < s));
        let entries = picked.map(|k| {
            let r = &table.rows[k?];
            let v = i(r.spacing[col]);
            if !excepted {
                return Some(v);
            }
            match r.eol? {
                SpanRowEol::NoExceptEol => Some(v),
                SpanRowEol::Spacing(e) => Some(if v == 0 { 0 } else { i(e) }),
            }
        });
        if entries.contains(&Some(0)) {
            return;
        }
        let Some(mut s) = entries.into_iter().flatten().max() else {
            return;
        };
        for side in [0, 1] {
            let (Some(k), Some(0)) = (picked[side], picked[1 - side]) else {
                continue;
            };
            match table.rows[k].allowance {
                Some(SpanAllowance::ToMinSpan(v)) => s = s.min(i(v)),
                Some(SpanAllowance::Exact(v)) if at_distance(c, maxxy, i(v)) => return,
                _ => {}
            }
        }
        if let (Some(a), Some(b)) = (picked[0], picked[1])
            && a == b
            && table.rows[a]
                .exact_self
                .is_some_and(|v| at_distance(c, maxxy, i(v)))
        {
            return;
        }
        let exact = table.exact_span_lengths.iter().any(|e| {
            let pair = [i(e.from), i(e.to)];
            (pair == c.span || pair == [c.span[1], c.span[0]])
                && c.run > e.prl.map_or(0, i)
                && e.spacing.iter().any(|&v| at_distance(c, maxxy, i(v)))
        });
        if !exact {
            put(out, s, maxxy);
        }
    }

    fn all(tables: &[RoutingSpacingTable], c: &Concrete) -> Required {
        let mut out = Required::default();
        for t in tables {
            read(t, c, &mut out);
        }
        out
    }

    struct Stream(u64);

    impl Stream {
        fn below(&mut self, n: usize) -> usize {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            usize::try_from((self.0 >> 33) % n as u64).unwrap()
        }
        fn pick<T: Copy>(&mut self, v: &[T]) -> T {
            v[self.below(v.len())]
        }
        /// Some of `v`, in order, at least one.
        fn some<T: Copy>(&mut self, v: &[T]) -> Vec<T> {
            let n = 1 + self.below(3);
            let mut at: Vec<usize> = (0..n).map(|_| self.below(v.len())).collect();
            at.sort_unstable();
            at.dedup();
            at.into_iter().map(|i| v[i]).collect()
        }
        /// A row of `n` spacings that do not decrease, each at least that of `from`.
        fn spacings(&mut self, n: usize, from: &[i32]) -> Vec<i32> {
            let mut out: Vec<i32> = Vec::new();
            for k in 0..n {
                let least = out.last().copied().unwrap_or(0);
                let least = least.max(from.get(k).copied().unwrap_or(0));
                out.push(least + self.pick(&[0, 0, 100, 200]));
            }
            out
        }
    }

    const RUNS: [i32; 5] = [-200, -100, 0, 100, 200];
    const SIZES: [i32; 4] = [0, 100, 200, 300];

    fn table(s: &mut Stream) -> RoutingSpacingTable {
        let mut t = match s.below(3) {
            0 => {
                let (lengths, widths) = (s.some(&RUNS), s.some(&SIZES));
                let spacing: Vec<i32> = widths
                    .iter()
                    .flat_map(|_| s.spacings(lengths.len(), &[]))
                    .collect();
                let mut t = by_prl(&lengths, &widths, &spacing);
                if let RoutingTableKind::ParallelRunLength { except_within, .. } = &mut t.kind {
                    for e in except_within.iter_mut() {
                        *e = s.pick(&[None, None, Some((100, 200))]);
                    }
                }
                t
            }
            1 => {
                let widths = s.some(&SIZES);
                let prls = s.some(&RUNS);
                let mut before = Vec::new();
                // The spacings of a file may break the order the reference asks for.
                let ordered = s.below(2) == 0;
                let rows: Vec<(i32, Option<i32>, Vec<i32>)> = widths
                    .iter()
                    .enumerate()
                    .map(|(k, &w)| {
                        before = if ordered {
                            s.spacings(widths.len(), &before)
                        } else {
                            widths
                                .iter()
                                .map(|_| s.pick(&[0, 100, 200, 300, 400]))
                                .collect()
                        };
                        let prl = (k > 0).then(|| prls.get(k - 1).copied()).flatten();
                        (w, prl, before.clone())
                    })
                    .collect();
                let rows: Vec<(i32, Option<i32>, &[i32])> =
                    rows.iter().map(|r| (r.0, r.1, r.2.as_slice())).collect();
                by_two(&rows)
            }
            _ => {
                let prl = s.some(&RUNS);
                let rows = s
                    .some(&SIZES)
                    .into_iter()
                    .map(|len| {
                        let mut r = row(len, &s.spacings(prl.len(), &[]));
                        r.allowance = s.pick(&[
                            None,
                            Some(SpanAllowance::Exact(100)),
                            Some(SpanAllowance::ToMinSpan(100)),
                        ]);
                        r.exact_self = s.pick(&[None, Some(100)]);
                        r.eol = s.pick(&[
                            None,
                            Some(SpanRowEol::NoExceptEol),
                            Some(SpanRowEol::Spacing(200)),
                            Some(SpanRowEol::Spacing(500)),
                        ]);
                        r
                    })
                    .collect();
                let mut t = by_span(&prl, rows);
                if let RoutingTableKind::DirectionalSpanLength(table) = &mut t.kind
                    && s.below(2) == 0
                {
                    table.exact_span_lengths.push(ExactSpanLength {
                        from: s.pick(&[101, 201]),
                        to: s.pick(&[101, 301]),
                        prl: s.pick(&[None, Some(-100), Some(100)]),
                        spacing: vec![100],
                    });
                }
                t
            }
        };
        t.wrong_direction = s.below(3) == 0;
        t.except_eol = s.pick(&[None, None, Some(150)]);
        assert_eq!(t.fault(), None);
        t
    }

    const RUNS_TRIED: [i32; 13] = [
        -300, -200, -199, -101, -100, -99, 0, 1, 100, 101, 200, 201, 1000,
    ];
    const SPANS_TRIED: [i64; 5] = [1, 101, 201, 301, 401];
    const EDGES_TRIED: [FacingEdge; 3] = [
        FacingEdge::NoLineEnd,
        FacingEdge::LineEnd(100),
        FacingEdge::LineEnd(150),
    ];

    /// The classic rules of the property test: the plain spacing `plain` and, when `table`, a
    /// parallel run length table.
    fn classic_of(table: bool, plain: i32, width: [i64; 2], run: i64) -> i64 {
        let entry = if table {
            let r = usize::from(width[0].max(width[1]) > 100);
            let k = usize::from(run > 100);
            i64::from([[0, 100], [100, 300]][r][k])
        } else {
            0
        };
        entry.max(i64::from(plain))
    }

    /// With no gap, one span or both unknown give the largest over every value of them, at a
    /// run length and edges that are known.
    fn unknown_spans(
        tech: &Tech,
        tables: &[RoutingSpacingTable],
        axis: Axis,
        width: [i64; 2],
        classic_at: &dyn Fn(i64) -> i64,
    ) {
        for run in RUNS_TRIED {
            let run = i64::from(run);
            for ea in EDGES_TRIED {
                for eb in EDGES_TRIED {
                    let concrete = |a: i64, b: i64| {
                        let c = Concrete {
                            axis,
                            width,
                            span: [a, b],
                            edge: [ea, eb],
                            run,
                            gap: None,
                        };
                        let mut want = all(tables, &c);
                        want.euclid = want.euclid.max(classic_at(run));
                        want
                    };
                    let larger = |a: Required, b: Required| Required {
                        euclid: a.euclid.max(b.euclid),
                        maxxy: a.maxxy.max(b.maxxy),
                    };
                    let got = |span| {
                        tech.spacing(
                            0,
                            &SpacingPair {
                                span,
                                edge: [ea, eb],
                                run: Some(run),
                                ..SpacingPair::unknown(axis, width[0], width[1])
                            },
                        )
                    };
                    let mut both = Required::default();
                    for a in SPANS_TRIED {
                        let one = SPANS_TRIED
                            .iter()
                            .fold(Required::default(), |m, &b| larger(m, concrete(a, b)));
                        both = larger(both, one);
                        for span in [[Some(a), None], [None, Some(a)]] {
                            // The tables are read the same with the shapes exchanged.
                            assert_eq!(got(span), one, "{tables:?} {axis:?} {span:?}");
                        }
                    }
                    assert_eq!(got([None, None]), both, "{tables:?} {axis:?}");
                }
            }
        }
    }

    #[test]
    fn the_query_reads_the_tables_as_a_naive_reading_does() {
        let mut s = Stream(11);
        let mut checked = 0u32;
        for _ in 0..300 {
            let tables: Vec<_> = (0..=s.below(3)).map(|_| table(&mut s)).collect();
            let plain = s.pick(&[0, 0, 200]);
            let classic = (s.below(3) == 0).then(|| SpacingTable::ParallelRunLength {
                lengths: vec![0, 100],
                widths: vec![0, 100],
                spacing: vec![0, 100, 100, 300],
            });
            let mut rules = vec![LayerRules::default(); 3];
            rules[0].routing_spacing_tables = tables.clone();
            if plain > 0 {
                rules[0].spacing.push(Spacing {
                    min: plain,
                    rule: SpacingRule::Plain,
                });
            }
            rules[0].spacing_tables.extend(classic.clone());
            let (tech, notes) = Tech::new(&crate::common::layers(), &rules, 1000, 0);
            assert_eq!(notes, []);
            let classic_at =
                |width: [i64; 2], run: i64| classic_of(classic.is_some(), plain, width, run);
            // The concrete pairs, with and without a gap; `m1` is horizontal.
            for axis in [Axis::X, Axis::Y] {
                let width = [s.pick(&[50, 101, 201, 301]), s.pick(&[50, 101, 201, 301])];
                let mut most = 0;
                for run in RUNS_TRIED {
                    let run = i64::from(run);
                    for a in SPANS_TRIED {
                        for b in SPANS_TRIED {
                            for ea in EDGES_TRIED {
                                for eb in EDGES_TRIED {
                                    let c = Concrete {
                                        axis,
                                        width,
                                        span: [a, b],
                                        edge: [ea, eb],
                                        run,
                                        gap: s.pick(&[None, Some(1), Some(100), Some(200)]),
                                    };
                                    let mut want = all(&tables, &c);
                                    want.euclid = want.euclid.max(classic_at(width, run));
                                    let got = tech.spacing(
                                        0,
                                        &SpacingPair {
                                            span: [Some(a), Some(b)],
                                            edge: c.edge,
                                            run: Some(run),
                                            gap: c.gap,
                                            ..SpacingPair::unknown(axis, width[0], width[1])
                                        },
                                    );
                                    assert_eq!(
                                        got, want,
                                        "{tables:?} {axis:?} {width:?} {a} {b} {ea:?} {eb:?} \
                                         run {run} gap {:?}",
                                        c.gap
                                    );
                                    assert!(got.largest() <= i64::from(tech.max_spacing(0)));
                                    assert!(got.largest() <= i64::from(tech.halo(0)));
                                    let mut free = all(&tables, &Concrete { gap: None, ..c });
                                    free.euclid = free.euclid.max(classic_at(width, run));
                                    most = most.max(free.largest());
                                    checked += 1;
                                }
                            }
                        }
                    }
                }
                unknown_spans(&tech, &tables, axis, width, &|run| classic_at(width, run));
                // What the caller does not know gives the largest over every value.
                let unknown = tech.spacing(0, &SpacingPair::unknown(axis, width[0], width[1]));
                assert_eq!(unknown.largest(), most, "{tables:?} {axis:?} {width:?}");
                assert!(unknown.largest() <= i64::from(tech.max_spacing(0)));
            }
        }
        assert_eq!(checked, 300 * 2 * 13 * 25 * 9);
    }
}
