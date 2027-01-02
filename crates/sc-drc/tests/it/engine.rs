//! The rule queries, determinism, windows and incremental checks.

use craft_core::geom::{Point, Rect};
use craft_db::library::{CutSpacing, Enclosure, EnclosureSide, Spacing, SpacingRule, SpacingTable};
use sc_drc::rules::{Axis, Side, SpacingPair};
use sc_drc::shape::rect;
use sc_drc::{Engine, Partition, Scope, Shape, Violation};

use crate::common::{tech, wire};

fn full_tech() -> sc_drc::Tech {
    tech(5, |r| {
        r[0].spacing_tables.push(SpacingTable::ParallelRunLength {
            lengths: vec![0, 500],
            widths: vec![0, 300],
            spacing: vec![100, 100, 100, 200],
        });
        r[0].area_um2 = Some(0.03);
        r[1].spacing.push(Spacing {
            min: 150,
            rule: SpacingRule::Cut {
                center_to_center: false,
                same_net: false,
                kind: CutSpacing::Plain,
            },
        });
        r[1].enclosure.push(Enclosure {
            side: Some(EnclosureSide::Above),
            overhang1: 0,
            overhang2: 50,
            width: Some(300),
            except_extra_cut: None,
            length: None,
        });
        r[2].spacing.push(Spacing {
            min: 120,
            rule: SpacingRule::Plain,
        });
    })
}

#[test]
fn the_queries_read_the_rules() {
    let t = full_tech();
    // Row by width greater than the threshold, column by run length greater than it.
    let at = |l, w1, w2, run| {
        let q = SpacingPair {
            run: Some(run),
            ..SpacingPair::unknown(Axis::X, w1, w2)
        };
        t.spacing(l, &q).largest()
    };
    assert_eq!(at(0, 100, 100, 1000), 100);
    assert_eq!(at(0, 301, 100, 501), 200);
    assert_eq!(at(0, 300, 100, 501), 100);
    assert_eq!(at(0, 400, 100, 500), 100);
    assert_eq!(at(2, 100, 100, 0), 120);
    assert_eq!(t.max_spacing(0), 200);
    assert_eq!(t.min_width(0), Some(100));
    assert_eq!(t.layer(0).min_area, Some(30_000));
    assert_eq!(
        t.cut_spacing(1, true).map(|r| r.min).collect::<Vec<_>>(),
        [150]
    );
    let cut = rect(0, 0, 100, 100);
    // The `WIDTH 300` rule applies only to metal at least 300 wide; narrower metal has no rule.
    assert!(t.enclosed(1, Side::Above, cut, rect(0, 0, 100, 100)));
    assert!(!t.enclosed(1, Side::Above, cut, rect(-20, -20, 280, 280)));
    assert!(t.enclosed(1, Side::Above, cut, rect(-100, -50, 200, 250)));
    assert_eq!(t.halo(1), 150);
}

/// A layout with violations of several kinds, from a fixed stream.
fn layout(n: u32) -> Vec<Shape> {
    let mut s = Vec::new();
    let mut x: u64 = 7;
    let mut next = |m: u64| {
        x = x
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        i32::try_from((x >> 33) % m).unwrap()
    };
    for i in 0..n {
        let (x0, y0) = (next(40) * 50, next(40) * 50);
        let net = next(6) as u32;
        match i % 3 {
            0 => s.push(wire(0, net, x0, y0, x0 + 100 + next(8) * 50, y0 + 100)),
            1 => s.push(wire(2, net, x0, y0, x0 + 100, y0 + 100 + next(8) * 50)),
            _ => {
                s.push(wire(1, net, x0, y0, x0 + 100, y0 + 100));
                s.push(wire(2, net, x0, y0 - 50, x0 + 100, y0 + 150));
            }
        }
    }
    s
}

fn full(e: &Engine, how: Partition) -> Vec<Violation> {
    sc_drc::check_full(e, how).unwrap()
}

#[test]
fn the_check_is_the_same_at_any_thread_count_and_window_set() {
    let t = full_tech();
    let shapes = layout(600);
    let v = craft_kernel::determinism_check(|| {
        let (e, _) = Engine::build(t.clone(), shapes.clone(), Scope::Routed).unwrap();
        full(&e, Partition::Adaptive)
    });
    assert!(v.len() > 50, "{}", v.len());
    let (e, _) = Engine::build(t.clone(), shapes.clone(), Scope::Routed).unwrap();
    for n in [1, 3, 17] {
        assert_eq!(full(&e, Partition::Uniform(n)), v, "uniform {n}");
    }
}

#[test]
fn adaptive_windows_tile_the_area_and_split_by_cost() {
    let t = full_tech();
    let (e, _) = Engine::build(t, layout(3000), Scope::Routed).unwrap();
    let w = sc_drc::partition::windows(&e, Partition::Adaptive).unwrap();
    assert!(w.len() > 4, "{}", w.len());
    let total: i64 = w.iter().map(Rect::area).sum();
    let mut bbox = w[0];
    for r in &w {
        bbox = bbox.union(r);
    }
    assert_eq!(total, bbox.area());
}

#[test]
fn an_edit_and_a_region_check_equal_a_new_build() {
    let t = full_tech();
    let shapes = layout(400);
    let (mut e, _) = Engine::build(t.clone(), shapes.clone(), Scope::Routed).unwrap();
    // Remove every tenth shape and add a few that make shorts and spacing violations.
    let remove: Vec<u32> = (0..shapes.len() as u32).step_by(10).collect();
    let add = [
        wire(0, 1, 300, 300, 900, 400),
        wire(0, 2, 300, 450, 900, 550),
        wire(1, 3, 1000, 1000, 1100, 1100),
        wire(2, 4, 1000, 1000, 1100, 1300),
    ];
    let (_, dirty, _) = e.edit(&remove, &add);
    let dirty = dirty.unwrap();
    let mut after: Vec<Shape> = shapes
        .iter()
        .enumerate()
        .filter(|(i, _)| i % 10 != 0)
        .map(|(_, s)| *s)
        .collect();
    after.extend(add);
    let (fresh, _) = Engine::build(t.clone(), after, Scope::Routed).unwrap();
    let h = t.max_halo() + 2;
    let region = Rect {
        lo: Point {
            x: dirty.lo.x - h,
            y: dirty.lo.y - h,
        },
        hi: Point {
            x: dirty.hi.x + h,
            y: dirty.hi.y + h,
        },
    };
    let mut got = e.check_region(region);
    let mut want = fresh.check_region(region);
    // Owners name rows; the shapes keep their nets, so they compare equal.
    got.sort();
    want.sort();
    assert_eq!(got, want);
    assert_ne!(got.len(), 0);
    // The whole layout too, before and after folding the edits in.
    assert_eq!(
        full(&e, Partition::Adaptive),
        full(&fresh, Partition::Adaptive)
    );
    e.compact().unwrap();
    assert_eq!(
        full(&e, Partition::Adaptive),
        full(&fresh, Partition::Adaptive)
    );
}

#[test]
fn a_check_of_chosen_layers_is_that_part_of_the_check_of_the_region() {
    let t = full_tech();
    // Two shorts, one on layer 0 and one on layer 2.
    let shapes = vec![
        wire(0, 1, 0, 0, 500, 100),
        wire(0, 2, 400, 0, 900, 100),
        wire(2, 3, 0, 1000, 500, 1100),
        wire(2, 4, 400, 1000, 900, 1100),
    ];
    let (e, _) = Engine::build(t, shapes, Scope::Routed).unwrap();
    let all = Rect {
        lo: Point { x: -1000, y: -1000 },
        hi: Point { x: 2000, y: 2000 },
    };
    let full = e.check_region(all);
    assert_eq!(e.check_layers(all, |_| true), full);
    let low = e.check_layers(all, |l| l == 0);
    let high = e.check_layers(all, |l| l == 2);
    assert!(low.iter().any(|v| v.layer == 0) && low.iter().all(|v| v.layer == 0));
    assert!(high.iter().any(|v| v.layer == 2) && high.iter().all(|v| v.layer == 2));
    assert_eq!(low.len() + high.len(), full.len(), "{full:?}");
    assert_eq!(e.check_layers(all, |_| false), Vec::<Violation>::new());
}

#[test]
fn a_window_engine_keeps_its_area_over_a_compaction() {
    // A rail across the die and a few shapes in the window: the bins cover the window.
    let win = rect(0, 0, 2000, 2000);
    let mut shapes = vec![wire(1, 1, 0, 0, 1_000_000, 100)];
    for i in 0..40 {
        shapes.push(wire(2, 2, 100 + i * 40, 500, 120 + i * 40, 900));
    }
    let (mut e, _) = Engine::build_in(full_tech(), shapes, Scope::Routed, Some(win)).unwrap();
    assert_eq!(e.area, win);
    e.compact().unwrap();
    assert_eq!(e.area, win, "the die-wide rail stretched the area");
}

#[test]
fn one_edit_of_several_places_equals_the_edits_one_after_the_other() {
    let tech = full_tech();
    let shapes = layout(300);
    let (mut seq, _) = Engine::build(tech.clone(), shapes.clone(), Scope::Routed).unwrap();
    let (mut batch, _) = Engine::build(tech, shapes, Scope::Routed).unwrap();
    let edits: Vec<(Vec<u32>, Vec<Shape>)> = (0..4u32)
        .map(|i| {
            let x = 200 + 450 * i32::try_from(i).unwrap();
            (
                (i * 20..i * 20 + 15).collect(),
                vec![
                    wire(0, i, x, 100, x + 400, 200),
                    wire(2, i, x, 90, x + 100, 700),
                ],
            )
        })
        .collect();
    let mut ids_a = Vec::new();
    let mut dirty_a: Option<Rect> = None;
    for (rm, add) in &edits {
        let (ids, d, _) = seq.edit(rm, add);
        ids_a.extend(ids);
        dirty_a = [dirty_a, d]
            .into_iter()
            .flatten()
            .reduce(|lo, hi| lo.union(&hi));
    }
    let rm: Vec<u32> = edits.iter().flat_map(|e| e.0.iter().copied()).collect();
    let add: Vec<Shape> = edits.iter().flat_map(|e| e.1.iter().copied()).collect();
    let all = Rect {
        lo: Point { x: -1000, y: -1000 },
        hi: Point { x: 4000, y: 4000 },
    };
    let before = batch.check_region(all);
    let (ids_b, rects, _) = batch.edit_rects(&rm, &add);
    assert_eq!(ids_a, ids_b);
    // The rectangles are the changed region of the edits as a list: their hull is the hull
    // of the edits one after the other, and a rectangle is smaller than it (the places are
    // far apart).
    let hull = rects.iter().copied().reduce(|lo, hi| lo.union(&hi));
    assert_eq!(hull, dirty_a);
    assert!(
        rects
            .iter()
            .any(|r| Some(*r) != hull && r.area() < hull.unwrap().area()),
        "{rects:?}"
    );
    // Every violation that the edit made or took away lies in a rectangle grown by the halo.
    let halo = batch.tech.max_halo() + 1;
    let after = batch.check_region(all);
    let changed: Vec<&Violation> = before
        .iter()
        .filter(|v| !after.contains(v))
        .chain(after.iter().filter(|v| !before.contains(v)))
        .collect();
    assert!(changed.len() > 3, "{}", changed.len());
    for v in changed {
        assert!(
            rects.iter().any(|r| {
                let grown = Rect {
                    lo: Point {
                        x: r.lo.x - halo,
                        y: r.lo.y - halo,
                    },
                    hi: Point {
                        x: r.hi.x + halo,
                        y: r.hi.y + halo,
                    },
                };
                grown.contains(v.rect.lo)
            }),
            "{v:?} outside {rects:?}"
        );
    }
    let live = |e: &Engine| -> Vec<_> {
        (0..e.shapes.len())
            .filter(|&i| e.shape_alive[i])
            .map(|i| (i, e.shapes[i].layer, e.shapes[i].rect, e.shapes[i].owner))
            .collect()
    };
    assert_eq!(live(&seq), live(&batch));
    let want = seq.check_region(all);
    assert!(want.len() > 5, "{}", want.len());
    assert_eq!(want, batch.check_region(all));
}
