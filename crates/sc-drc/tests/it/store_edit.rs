//! Edits of a shape store: it must equal a store built from the live shapes.

use craft_core::geom::{Point, Rect};
use craft_kernel::Job;
use sc_drc::shape::rect;
use sc_drc::{Scope, Shape, Store, Violation};

use crate::common::wire;
use crate::store::{layout, pieces, rules, same, tiled, whole};

/// The live shapes of the store, in its numbering.
fn live(s: &Store) -> Vec<Shape> {
    (0..s.shapes().len() as u32)
        .filter(|&i| s.is_live(i))
        .map(|i| s.shapes()[i as usize])
        .collect()
}

/// Three rounds of edits that remove shapes of long polygons, add shapes that join polygons,
/// make shorts and spacing violations and put cuts on equal rectangles.
fn edited(shapes: &[Shape]) -> (Store, Vec<Rect>) {
    let mut s = Store::build(rules(), shapes.to_vec(), Scope::Routed).unwrap();
    let mut dirty = Vec::new();
    for round in 0..3i32 {
        let remove: Vec<u32> = (0..shapes.len() as u32)
            .filter(|i| *i % 7 == round as u32)
            .chain([u32::MAX - 5])
            .collect();
        let y = 1000 + round * 500;
        let add = vec![
            wire(0, round as u32 % 5, 300 * (round + 1), 300, 3000, 400),
            wire(0, (round as u32 + 1) % 5, 300, 450 + 40 * round, 2500, 550),
            wire(1, 2, 1000, y, 1100, y + 100),
            wire(1, 2, 1000, y, 1100, y + 100),
            wire(2, 3, 1000, 1000, 1100, 1300 + round * 400),
        ];
        let (ids, d) = s.edit_rects(&remove, &add);
        assert_eq!(ids.len(), add.len());
        assert_eq!(ids[0] as usize, s.shapes().len() - add.len());
        dirty.extend(d);
    }
    (s, dirty)
}

#[test]
fn an_edited_store_checks_like_an_engine_of_the_live_shapes() {
    let shapes = layout(5000);
    let (s, dirty) = edited(&shapes);
    assert!(dirty.len() > 10, "{}", dirty.len());
    let after = live(&s);
    assert!(after.len() < s.shapes().len());
    assert_eq!(s.live_shapes(), after.len());
    let want = whole(&after);
    assert!(want.len() > 100, "{}", want.len());
    let got = craft_kernel::determinism_check(|| {
        let (s, _) = edited(&shapes);
        let w = s.windows_of(64);
        s.check_windows(&w, &Job::default()).unwrap().violations
    });
    same(&got, &want, "edited store");
}

#[test]
fn the_polygons_of_an_edited_store_are_those_of_a_new_build() {
    let shapes = layout(3000);
    let (s, _) = edited(&shapes);
    let fresh = Store::build(rules(), live(&s), Scope::Routed).unwrap();
    assert_eq!(s.polygons(), fresh.polygons());
    let ids: Vec<u32> = (0..s.shapes().len() as u32)
        .filter(|&i| s.is_live(i))
        .collect();
    for (k, &i) in ids.iter().enumerate() {
        let least = s.polygon_of()[i as usize];
        assert!(s.is_live(least), "{i}");
        // The least shape of the polygon in the numbering of the new build.
        assert_eq!(ids[fresh.polygon_of()[k] as usize], least, "shape {i}");
    }
    let anchors = std::sync::Mutex::new(Vec::new());
    let want = std::sync::Mutex::new(Vec::new());
    s.visit_anchors(|p| anchors.lock().unwrap().push((p.x, p.y)))
        .unwrap();
    fresh
        .visit_anchors(|p| want.lock().unwrap().push((p.x, p.y)))
        .unwrap();
    let mut x = anchors.into_inner().unwrap();
    let mut y = want.into_inner().unwrap();
    x.sort_unstable();
    y.sort_unstable();
    assert_eq!(x, y);
}

#[test]
fn an_edited_store_finds_the_shapes_and_local_engines_of_a_new_build() {
    let shapes = layout(3000);
    let (s, _) = edited(&shapes);
    let fresh = Store::build(rules(), live(&s), Scope::Routed).unwrap();
    let mut seen = 0;
    for k in 0..40 {
        let (x, y) = (k * 270 % 11000, k * 310 % 11000);
        let q = rect(x, y, x + 500 + k * 50, y + 400 + k * 40);
        let mut got = s.shapes_in(q);
        let mut want = fresh.shapes_in(q);
        seen += want.len();
        want.sort_unstable_by_key(|s| (s.layer, s.owner, s.rect));
        got.sort_unstable_by_key(|s| (s.layer, s.owner, s.rect));
        assert_eq!(got, want, "{q:?}");
        assert_eq!(
            pieces(&s.local_engine(q).unwrap(), q),
            pieces(&fresh.local_engine(q).unwrap(), q),
            "{q:?}"
        );
    }
    assert!(seen > 100, "{seen}");
}

#[test]
fn the_rectangles_of_an_edit_cover_every_violation_it_changes() {
    let shapes = layout(3000);
    let before = tiled(&shapes, 16);
    let (s, dirty) = edited(&shapes);
    let after = tiled(&live(&s), 16);
    let halo = rules().max_halo() + 2;
    let near = |v: &Violation| {
        dirty.iter().any(|d| {
            let g = Rect {
                lo: Point {
                    x: d.lo.x - halo,
                    y: d.lo.y - halo,
                },
                hi: Point {
                    x: d.hi.x + halo,
                    y: d.hi.y + halo,
                },
            };
            v.rect.lo.x <= g.hi.x
                && g.lo.x <= v.rect.hi.x
                && v.rect.lo.y <= g.hi.y
                && g.lo.y <= v.rect.hi.y
        })
    };
    let changed: Vec<&Violation> = before
        .iter()
        .filter(|v| !after.contains(v))
        .chain(after.iter().filter(|v| !before.contains(v)))
        .collect();
    assert!(changed.len() > 50, "{}", changed.len());
    assert!(
        changed.iter().all(|v| near(v)),
        "a changed violation is far from the edit"
    );
}

#[test]
fn a_rebuilt_store_numbers_the_live_shapes_in_order_and_keeps_the_check() {
    let shapes = layout(3000);
    let (mut s, _) = edited(&shapes);
    let before = live(&s);
    let n = s.shapes().len();
    assert!(s.live_shapes() < n);
    let map = s.rebuild().unwrap();
    assert_eq!(map.len(), n);
    assert_eq!(live(&s), before);
    assert_eq!(s.live_shapes(), s.shapes().len());
    let mut next = 0;
    for m in map {
        if m != u32::MAX {
            assert_eq!(m, next);
            next += 1;
        }
    }
    let w = s.windows_of(32);
    same(
        &s.check_windows(&w, &Job::default()).unwrap().violations,
        &whole(&before),
        "rebuilt",
    );
}
